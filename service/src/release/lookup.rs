use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, header::CACHE_CONTROL},
    middleware::map_response,
    response::Response,
    routing::{get, post},
};
use formats::{CompileOptions, OutputFormat, compile};
use ir::{Record, Sha256Digest};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json as DbJson};
use time::OffsetDateTime;
use uuid::Uuid;

use super::{PublicationProof, active_publication, check_current, routes::PublicationRef};
use crate::{
    api::{ApiError, App, carton_template, human},
    auth::Scope,
    production::SerialRange,
};

#[cfg(test)]
pub(super) fn openapi_samples(
    samples: &mut serde_json::Value,
    publication: &release_policy::Publication,
) {
    use serde_json::{from_value, json};
    let scan = json!({"order_key": "SO-482613"});
    let _: Scan = from_value(scan.clone()).unwrap();
    let label_id = Uuid::from_u128(4);
    let active = Active {
        label_id,
        publication: publication.into(),
    };
    let mut lookup = Lookup {
        operator_form: None,
        lookup_id: Uuid::from_u128(6),
        label_id,
        publication: publication.into(),
        stock: Stock {
            width_mm: 101.6,
            height_mm: 152.4,
            dpi: 203,
            format: OutputFormat::Zpl,
        },
        printer_ids: vec!["carton-capture".into()],
        max_copies: 1,
        preview: Preview {
            svg: "<svg/>".into(),
            content_sha256: Sha256Digest::of(b"sample"),
            content_length: 6,
        },
    };
    samples["activePublication"] = json!({"200": active});
    samples["lookupOrder"] = json!({"request": scan, "200": lookup});
    assert!(samples["lookupOrder"]["200"].get("data").is_none());
    assert!(samples["lookupOrder"]["200"].get("operator_form").is_none());
    let package: ir::RevisionPackage =
        from_value(samples["publishRevision"]["request:v2"].clone()).unwrap();
    lookup.operator_form = package
        .verify()
        .unwrap()
        .operator_form
        .map(OperatorForm::from);
    let presented = json!(lookup);
    assert_eq!(
        presented["operator_form"],
        json!({
            "title": "Confirm carton", "fields": [{"label": "Order number"}]
        })
    );
    assert!(presented.get("data").is_none());
    samples["lookupOrder"]["200:form"] = presented;
}

#[cfg(test)]
pub(crate) async fn openapi_context() -> serde_json::Value {
    use axum::response::IntoResponse;
    use serde_json::{Value, json};

    let operator_id = Uuid::from_u128(3);
    let mut samples = json!({});
    for (status, response) in [
        (200, Json(OperatorContext { operator_id }).into_response()),
        (401, ApiError::Unauthorized.into_response()),
        (403, ApiError::Forbidden.into_response()),
        (404, ApiError::NotFound.into_response()),
        (503, ApiError::Unavailable.into_response()),
    ] {
        let response = no_store(response).await;
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        if status == 200 {
            assert_eq!(body, json!({"operator_id": operator_id}));
        } else {
            assert!(body.get("operator_id").is_none());
            assert!(body.get("data").is_none());
        }
        samples[status.to_string()] = body;
    }
    samples
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/v1/tenants/{tenant}/sites/{site}/operator/context",
            get(context).layer(map_response(no_store)),
        )
        .route(
            "/v1/tenants/{tenant}/sites/{site}/operator/lookups",
            post(order),
        )
        .route(
            "/v1/tenants/{tenant}/labels/{label}/publication",
            get(publication),
        )
}

async fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Serialize)]
struct OperatorContext {
    operator_id: Uuid,
}

async fn context(
    State(app): State<App>,
    Path((tenant, site)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Json<OperatorContext>, ApiError> {
    let operator_id = human(&app, &headers, tenant, Scope::Operate).await?;
    sqlx::query_scalar::<_, Uuid>(
        "SELECT subject FROM site_operators WHERE tenant_id = $1 AND site_id = $2 AND subject = $3",
    )
    .bind(tenant)
    .bind(site)
    .bind(operator_id)
    .fetch_optional(&app.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    Ok(Json(OperatorContext { operator_id }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scan {
    order_key: String,
}

#[derive(Serialize)]
struct Lookup {
    lookup_id: Uuid,
    label_id: Uuid,
    publication: PublicationRef,
    stock: Stock,
    printer_ids: Vec<String>,
    max_copies: u8,
    preview: Preview,
    #[serde(skip_serializing_if = "Option::is_none")]
    operator_form: Option<OperatorForm>,
}

// Keep the package's variable bindings out of the operator response.
#[derive(Serialize)]
struct OperatorForm {
    title: String,
    fields: Vec<FieldLabel>,
}

#[derive(Serialize)]
struct FieldLabel {
    label: String,
}

impl From<ir::OperatorForm> for OperatorForm {
    fn from(form: ir::OperatorForm) -> Self {
        Self {
            title: form.title,
            fields: form
                .fields
                .into_iter()
                .map(|field| FieldLabel { label: field.label })
                .collect(),
        }
    }
}

#[derive(Serialize)]
struct Stock {
    width_mm: f64,
    height_mm: f64,
    dpi: u16,
    format: OutputFormat,
}

#[derive(Serialize)]
struct Preview {
    svg: String,
    content_sha256: Sha256Digest,
    content_length: usize,
}

async fn order(
    State(app): State<App>,
    Path((tenant, site)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(scan): Json<Scan>,
) -> Result<Json<Lookup>, ApiError> {
    let subject = human(&app, &headers, tenant, Scope::Operate).await?;
    let order_key = scan.order_key.trim();
    if order_key.is_empty() || order_key.len() > 128 || order_key.chars().any(char::is_control) {
        return Err(ApiError::Invalid);
    }
    let mut tx = app.db.begin().await?;
    let (label_id, printer_id, DbJson(mut data), counter): (Uuid, String, DbJson<Record>, Option<Uuid>) = sqlx::query_as(
        "SELECT o.label_id, o.printer_id, o.data, o.counter_id FROM operator_orders o JOIN site_operators so USING (tenant_id, site_id)
         WHERE o.tenant_id = $1 AND o.site_id = $2 AND o.order_key = $3 AND so.subject = $4",
    )
    .bind(tenant).bind(site).bind(order_key).bind(subject).fetch_optional(&mut *tx).await?
    .ok_or(ApiError::NotFound)?;
    let published = active_publication(&mut tx, tenant, label_id).await?;
    let template = carton_template(&app, tenant, &published.revision.package_sha256).await?;
    // Advisory only: no row lock or cursor write while the operator reviews.
    let candidate: Option<SerialRange> =
        if let Some(id) = counter {
            let range: SerialRange = sqlx::query_as(
            "SELECT serial_field, digits, first_value, last_value, next_ordinal AS first_ordinal
             FROM serial_counters WHERE tenant_id=$1 AND id=$2 AND label_id=$3
               AND next_ordinal < (last_value-first_value+1)*(last_cycle+1)",
        )
        .bind(tenant).bind(id).bind(label_id).fetch_optional(&mut *tx).await?
        .ok_or(ApiError::StalePublication)?;
            if data.contains_key(&range.serial_field) {
                return Err(ApiError::Invalid);
            }
            Some(range)
        } else {
            None
        };
    let ordinal = candidate.as_ref().map(|range| range.first_ordinal);
    let (data, stock, preview, operator_form) = tokio::task::spawn_blocking(move || {
        if let Some(range) = &candidate {
            data.insert(
                range.serial_field.clone(),
                ir::Value::Text(range.text(range.first_ordinal)),
            );
        }
        let (stock, preview) = render_preview(&template, &data)?;
        // Never persist an operator-supplied or guessed serial as input data.
        if let Some(range) = candidate {
            data.remove(&range.serial_field);
        }
        Ok::<_, ApiError>((
            data,
            stock,
            preview,
            template.operator_form.map(OperatorForm::from),
        ))
    })
    .await
    .map_err(|_| ApiError::Unavailable)??;
    let proof = PublicationProof {
        label_id,
        package_sha256: published.revision.package_sha256.clone(),
        revision_number: published.revision.number,
        activation: published.activation,
    };
    let lookup_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO operator_lookups
         (id, tenant_id, site_id, operator_id, label_id, revision_id, publication_proof, printer_id, data, content_sha256,
          counter_id, candidate_ordinal)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(lookup_id).bind(tenant).bind(site).bind(subject).bind(label_id).bind(published.revision.id)
    .bind(DbJson(proof)).bind(&printer_id).bind(DbJson(&data)).bind(preview.content_sha256.as_str())
    .bind(counter).bind(ordinal)
    .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(Lookup {
        lookup_id,
        label_id,
        publication: (&published).into(),
        stock,
        printer_ids: vec![printer_id],
        max_copies: 1,
        preview,
        operator_form,
    }))
}

fn render_preview(template: &ir::Template, data: &Record) -> Result<(Stock, Preview), ApiError> {
    let opts = CompileOptions::default();
    let (width, height) = template.stock.page_size();
    let stock = Stock {
        width_mm: width.mm(),
        height_mm: height.mm(),
        dpi: opts.dpi.get(),
        format: OutputFormat::Zpl,
    };
    let svg = compile(template, data, OutputFormat::Svg, opts).map_err(|_| ApiError::Invalid)?;
    let print = compile(template, data, OutputFormat::Zpl, opts).map_err(|_| ApiError::Invalid)?;
    if print.bytes.len() > crate::storage::MAX_CONTENT {
        return Err(ApiError::Invalid);
    }
    Ok((
        stock,
        Preview {
            svg: String::from_utf8(svg.bytes).map_err(|_| ApiError::Unavailable)?,
            content_length: print.bytes.len(),
            content_sha256: print.sha256,
        },
    ))
}

#[test]
fn lookup_exposes_rendered_preview_without_unused_record_fields() {
    let mut template =
        ir::Template::from_json(include_bytes!("../../../examples/carton-4x6.vellum")).unwrap();
    template.variables.insert(
        "internal_supplier_note".into(),
        template.variables["order"].clone(),
    );
    let mut data: Record =
        serde_json::from_str(include_str!("../../../examples/carton-data.json")).unwrap();
    data.insert(
        "internal_supplier_note".into(),
        serde_json::from_str(r#"{"type":"text","value":"UNUSED-SUPPLIER-9B14"}"#).unwrap(),
    );
    let (stock, preview) = render_preview(&template, &data).unwrap();
    let publication = serde_json::from_value(serde_json::json!({
        "revision_id": Uuid::new_v4(), "package_sha256": Sha256Digest::of(b"package"),
        "revision_number": 1, "activation": 1
    }))
    .unwrap();
    let wire = serde_json::to_string(&Lookup {
        lookup_id: Uuid::new_v4(),
        label_id: Uuid::new_v4(),
        publication,
        stock,
        printer_ids: vec!["carton-capture".into()],
        max_copies: 1,
        preview,
        operator_form: template.operator_form.map(OperatorForm::from),
    })
    .unwrap();
    assert!(!wire.contains("internal_supplier_note"));
    assert!(!wire.contains("UNUSED-SUPPLIER-9B14"));
    let value: serde_json::Value = serde_json::from_str(&wire).unwrap();
    assert!(value.get("data").is_none());
    assert!(value.get("operator_form").is_none());
    assert_eq!(value["preview"]["content_length"], 544);
    assert_eq!(
        value["preview"]["content_sha256"],
        "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2"
    );
}

#[test]
fn verified_form_projects_only_ordered_presentation_labels() {
    let mut template =
        ir::Template::from_json(include_bytes!("../../../examples/carton-4x6.vellum")).unwrap();
    template.operator_form = Some(ir::OperatorForm {
        title: "Dispatch".into(),
        fields: vec![
            ir::FormField {
                variable: "units".into(),
                label: "Quantity".into(),
            },
            ir::FormField {
                variable: "destination".into(),
                label: "Ship to".into(),
            },
        ],
    });
    let verified = ir::RevisionPackage::new(&template)
        .unwrap()
        .verify()
        .unwrap();
    let form = verified.operator_form.map(OperatorForm::from);
    assert_eq!(
        serde_json::to_value(form).unwrap(),
        serde_json::json!({
            "title": "Dispatch", "fields": [{"label": "Quantity"}, {"label": "Ship to"}]
        })
    );
}

#[derive(Serialize)]
struct Active {
    label_id: Uuid,
    #[serde(flatten)]
    publication: PublicationRef,
}

async fn publication(
    State(app): State<App>,
    Path((tenant, label)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Json<Active>, ApiError> {
    let subject = human(&app, &headers, tenant, Scope::Operate).await?;
    let mut tx = app.db.begin().await?;
    let bound: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM operator_orders o JOIN site_operators so USING (tenant_id, site_id)
         WHERE o.tenant_id = $1 AND o.label_id = $2 AND so.subject = $3)",
    )
    .bind(tenant).bind(label).bind(subject).fetch_one(&mut *tx).await?;
    if !bound {
        return Err(ApiError::NotFound);
    }
    let active = active_publication(&mut tx, tenant, label).await?;
    tx.commit().await?;
    Ok(Json(Active {
        label_id: label,
        publication: (&active).into(),
    }))
}

pub(crate) struct ScopedLookup<'a> {
    pub tenant: Uuid,
    pub site: Uuid,
    pub operator: Uuid,
    pub printer: &'a str,
    pub id: Uuid,
    pub revision: Uuid,
    pub proof: &'a PublicationProof,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Snapshot {
    #[sqlx(json)]
    pub data: Record,
    #[sqlx(json)]
    publication_proof: PublicationProof,
    expires_at: OffsetDateTime,
    pub content_sha256: String,
    pub counter_id: Option<Uuid>,
    pub candidate_ordinal: Option<i64>,
}

pub(crate) async fn resolve(
    tx: &mut PgConnection,
    request: ScopedLookup<'_>,
) -> Result<Snapshot, ApiError> {
    let snapshot: Snapshot = sqlx::query_as(
        "SELECT data, publication_proof, expires_at, content_sha256, counter_id, candidate_ordinal FROM operator_lookups
         WHERE id = $1 AND tenant_id = $2 AND site_id = $3 AND operator_id = $4 AND printer_id = $5 AND revision_id = $6",
    )
    .bind(request.id).bind(request.tenant).bind(request.site).bind(request.operator).bind(request.printer)
    .bind(request.revision).fetch_optional(&mut *tx).await?.ok_or(ApiError::NotFound)?;
    if &snapshot.publication_proof != request.proof {
        return Err(ApiError::StalePublication);
    }
    check_current(tx, request.tenant, request.revision, request.proof).await?;
    let expired: bool = sqlx::query_scalar("SELECT clock_timestamp() >= $1")
        .bind(snapshot.expires_at)
        .fetch_one(tx)
        .await?;
    if expired {
        return Err(ApiError::LookupExpired);
    }
    Ok(snapshot)
}
