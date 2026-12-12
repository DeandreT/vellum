use std::path::PathBuf;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use formats::{CompileOptions, OutputFormat, compile};
use ir::{Record, RevisionPackage, Sha256Digest};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    agent,
    auth::{Auth, Principal, Scope},
    release,
    storage::{MAX_CONTENT, Storage},
};

#[cfg(test)]
mod openapi;

#[derive(Clone)]
pub struct App {
    pub db: PgPool,
    pub storage: Storage,
    pub auth: Auth,
    pub claim_epoch: Option<Uuid>,
}

#[derive(Clone, Copy)]
pub enum Surface {
    Local,
    Api,
    Agent,
}

pub fn router(app: App, surface: Surface, studio: Option<PathBuf>) -> Router {
    let mut router = Router::new().route("/healthz", get(|| async { StatusCode::NO_CONTENT }));
    if matches!(surface, Surface::Local | Surface::Api) {
        router = router
            .route("/v1/tenants/{tenant}/revisions", post(publish))
            .route("/v1/tenants/{tenant}/jobs", post(submit))
            .route("/v1/tenants/{tenant}/jobs/{job}", get(job_status))
            .merge(release::routes());
    }
    if matches!(surface, Surface::Local | Surface::Agent) {
        router = router.merge(agent::routes());
    }
    let router = router
        .layer(DefaultBodyLimit::max(MAX_CONTENT))
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            },
        ))
        .with_state(app);
    match studio {
        Some(directory) => router.fallback_service(tower_http::services::ServeDir::new(directory)),
        None => router,
    }
}

#[derive(Debug)]
pub enum ApiError {
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    StalePublication,
    LookupExpired,
    IdempotencyConflict,
    Invalid,
    Unavailable,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = match self {
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthenticated"),
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            Self::Conflict => (StatusCode::CONFLICT, "conflict"),
            Self::StalePublication => (StatusCode::CONFLICT, "stale_publication"),
            Self::LookupExpired => (StatusCode::GONE, "lookup_expired"),
            Self::IdempotencyConflict => (StatusCode::CONFLICT, "idempotency_conflict"),
            Self::Invalid => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
            Self::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
        };
        let mut response = (status, Json(serde_json::json!({ "error": code }))).into_response();
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(
            code = error
                .as_database_error()
                .and_then(|error| error.code())
                .as_deref(),
            event = "database_operation_failed"
        );
        Self::Unavailable
    }
}

pub fn unavailable(_: anyhow::Error) -> ApiError {
    tracing::error!(event = "service_dependency_failed");
    ApiError::Unavailable
}

pub fn idempotency(headers: &HeaderMap) -> Result<Uuid, ApiError> {
    headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .filter(|id| {
            id.get_version() == Some(uuid::Version::Random)
                || id.get_version() == Some(uuid::Version::Sha1)
        })
        .ok_or(ApiError::Invalid)
}

pub async fn audit(
    tx: &mut PgConnection,
    tenant: Uuid,
    site: Option<Uuid>,
    subject: Uuid,
    action: &str,
    object_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO audit (tenant_id, site_id, subject, action, object_id) VALUES ($1, $2, $3, $4, $5)")
        .bind(tenant)
        .bind(site)
        .bind(subject)
        .bind(action)
        .bind(object_id)
        .execute(tx)
        .await?;
    Ok(())
}

pub(crate) async fn human(
    app: &App,
    headers: &HeaderMap,
    tenant: Uuid,
    scope: Scope,
) -> Result<Uuid, ApiError> {
    let Some(Principal::Human { subject }) = app
        .auth
        .authenticate(headers, scope, &app.db)
        .await
        .map_err(unavailable)?
    else {
        return Err(ApiError::Unauthorized);
    };
    let role = match scope {
        Scope::Publish => "publish",
        Scope::Operate => "operate",
        Scope::Agent => return Err(ApiError::Forbidden),
    };
    let member: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM memberships WHERE tenant_id = $1 AND subject = $2 AND role = $3)",
    )
    .bind(tenant)
    .bind(subject)
    .bind(role)
    .fetch_one(&app.db)
    .await?;
    if !member {
        return Err(ApiError::Forbidden);
    }
    Ok(subject)
}

#[derive(Serialize)]
struct Published {
    revision_id: Uuid,
    sha256: Sha256Digest,
}

async fn publish(
    State(app): State<App>,
    Path(tenant): Path<Uuid>,
    headers: HeaderMap,
    Json(package): Json<RevisionPackage>,
) -> Result<(StatusCode, Json<Published>), ApiError> {
    let subject = human(&app, &headers, tenant, Scope::Publish).await?;
    let mut tx = app.db.begin().await?;
    if release::controlled(&mut tx, tenant).await? {
        return Err(ApiError::Forbidden);
    }
    let sha256 = pin_revision(&app, tenant, &package).await?;
    let (revision_id, created) = retain_revision(&mut tx, tenant, subject, &sha256).await?;
    let status = if created {
        audit(
            &mut tx,
            tenant,
            None,
            subject,
            "revision_published",
            revision_id,
        )
        .await?;
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    tx.commit().await?;
    tracing::info!(event = "revision_published", %revision_id);
    Ok((
        status,
        Json(Published {
            revision_id,
            sha256,
        }),
    ))
}

pub(crate) async fn pin_revision(
    app: &App,
    tenant: Uuid,
    package: &RevisionPackage,
) -> Result<Sha256Digest, ApiError> {
    package.verify().map_err(|_| ApiError::Invalid)?;
    let bytes = serde_json::to_vec(package).map_err(|_| ApiError::Invalid)?;
    if bytes.len() > MAX_CONTENT {
        return Err(ApiError::Invalid);
    }
    let sha256 = Sha256Digest::of(&bytes);
    let name = Storage::object_name(tenant, "revision", &sha256);
    app.storage
        .pin(&name, &sha256, bytes.into())
        .await
        .map_err(unavailable)?;
    Ok(sha256)
}

pub(crate) async fn retain_revision(
    tx: &mut PgConnection,
    tenant: Uuid,
    subject: Uuid,
    sha256: &Sha256Digest,
) -> Result<(Uuid, bool), ApiError> {
    let revision_id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO revisions (tenant_id, id, sha256, published_by) VALUES ($1, $2, $3, $4)
         ON CONFLICT (tenant_id, sha256) DO NOTHING RETURNING id",
    )
    .bind(tenant)
    .bind(Uuid::new_v4())
    .bind(sha256.as_str())
    .bind(subject)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(match revision_id {
        Some(revision_id) => (revision_id, true),
        None => {
            let id =
                sqlx::query_scalar("SELECT id FROM revisions WHERE tenant_id = $1 AND sha256 = $2")
                    .bind(tenant)
                    .bind(sha256.as_str())
                    .fetch_one(&mut *tx)
                    .await?;
            (id, false)
        }
    })
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Submit {
    revision_id: Uuid,
    site_id: Uuid,
    printer_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Record>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lookup_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publication_proof: Option<release::PublicationProof>,
}

#[derive(Serialize)]
struct Submitted {
    job_id: Uuid,
}

async fn submit(
    State(app): State<App>,
    Path(tenant): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<Submit>,
) -> Result<(StatusCode, Json<Submitted>), ApiError> {
    let subject = human(&app, &headers, tenant, Scope::Operate).await?;
    let key = idempotency(&headers)?;
    let request_sha =
        Sha256Digest::of(&serde_json::to_vec(&request).map_err(|_| ApiError::Invalid)?);
    let Submit {
        revision_id,
        site_id,
        printer_id,
        data,
        lookup_id,
        publication_proof,
    } = request;
    let mut tx = app.db.begin().await?;
    // Keep the request lock before the shared print fence in every entrypoint.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{tenant}/{subject}/{key}"))
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared(48173905)")
        .execute(&mut *tx)
        .await?;
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM site_operators o JOIN printers p USING (tenant_id, site_id)
            JOIN memberships m ON (m.tenant_id, m.subject, m.role) = (o.tenant_id, o.subject, 'operate')
            WHERE o.tenant_id = $1 AND o.site_id = $2 AND o.subject = $3 AND p.id = $4
         )",
    )
    .bind(tenant)
    .bind(site_id)
    .bind(subject)
    .bind(&printer_id)
    .fetch_one(&mut *tx)
    .await?;
    if !allowed {
        return Err(ApiError::Forbidden);
    }
    let existing: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id, request_sha256 FROM jobs WHERE tenant_id = $1 AND requested_by = $2 AND request_key = $3",
    )
    .bind(tenant)
    .bind(subject)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((job_id, hash)) = existing {
        tx.commit().await?;
        return if hash == request_sha.as_str() {
            Ok((StatusCode::OK, Json(Submitted { job_id })))
        } else if lookup_id.is_some() {
            Err(ApiError::IdempotencyConflict)
        } else {
            Err(ApiError::Conflict)
        };
    }
    let accepting: Option<bool> =
        sqlx::query_scalar("SELECT NOT restoring FROM print_grants WHERE singleton")
            .fetch_optional(&mut *tx)
            .await?;
    if accepting != Some(true) {
        return Err(ApiError::Unavailable);
    }
    let governed = release::controlled(&mut tx, tenant).await?;
    let (data, expected_hash) = match (governed, data, lookup_id, publication_proof) {
        (false, Some(data), None, None) => (data, None),
        (true, None, Some(id), Some(proof)) => {
            let request = release::lookup::ScopedLookup {
                tenant,
                site: site_id,
                operator: subject,
                printer: &printer_id,
                id,
                revision: revision_id,
                proof: &proof,
            };
            let (data, hash) = release::lookup::resolve(&mut tx, request).await?;
            (data, Some(hash))
        }
        (true, ..) => return Err(ApiError::StalePublication),
        _ => return Err(ApiError::Invalid),
    };
    let revision_sha: String =
        sqlx::query_scalar("SELECT sha256 FROM revisions WHERE tenant_id = $1 AND id = $2")
            .bind(tenant)
            .bind(revision_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ApiError::NotFound)?;
    let revision_sha = Sha256Digest::try_from(revision_sha).map_err(|_| ApiError::Unavailable)?;
    let template = carton_template(&app, tenant, &revision_sha).await?;
    let compiled = tokio::task::spawn_blocking(move || {
        compile(
            &template,
            &data,
            OutputFormat::Zpl,
            CompileOptions::default(),
        )
    })
    .await
    .map_err(|_| ApiError::Unavailable)?
    .map_err(|_| ApiError::Invalid)?;
    let content_length = compiled.bytes.len() as i64;
    if compiled.bytes.len() > MAX_CONTENT {
        return Err(ApiError::Invalid);
    }
    if expected_hash
        .as_deref()
        .is_some_and(|hash| hash != compiled.sha256.as_str())
    {
        return Err(ApiError::StalePublication);
    }
    let name = Storage::object_name(tenant, "payload", &compiled.sha256);
    app.storage
        .pin(&name, &compiled.sha256, compiled.bytes.into())
        .await
        .map_err(unavailable)?;
    let job_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO jobs (id, tenant_id, site_id, printer_id, revision_id, requested_by, request_key,
                 request_sha256, content_sha256, content_length)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(job_id)
    .bind(tenant)
    .bind(site_id)
    .bind(printer_id)
    .bind(revision_id)
    .bind(subject)
    .bind(key)
    .bind(request_sha.as_str())
    .bind(compiled.sha256.as_str())
    .bind(content_length)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO outbox (job_id) VALUES ($1)")
        .bind(job_id)
        .execute(&mut *tx)
        .await?;
    audit(
        &mut tx,
        tenant,
        Some(site_id),
        subject,
        "job_submitted",
        job_id,
    )
    .await?;
    tx.commit().await?;
    tracing::info!(event = "job_submitted", %job_id);
    Ok((StatusCode::CREATED, Json(Submitted { job_id })))
}

pub(crate) async fn carton_template(
    app: &App,
    tenant: Uuid,
    digest: &Sha256Digest,
) -> Result<ir::Template, ApiError> {
    let name = Storage::object_name(tenant, "revision", digest);
    let package = app.storage.read(&name, digest).await.map_err(unavailable)?;
    let template = serde_json::from_slice::<RevisionPackage>(&package)
        .map_err(|_| ApiError::Unavailable)?
        .verify()
        .map_err(|_| ApiError::Unavailable)?;
    let (width, height) = template.stock.page_size();
    if (width.mm(), height.mm()) != (101.6, 152.4) {
        return Err(ApiError::Invalid);
    }
    Ok(template)
}

#[derive(Serialize, sqlx::FromRow)]
struct JobStatus {
    job_id: Uuid,
    revision_id: Uuid,
    site_id: Uuid,
    printer_id: String,
    content_sha256: String,
    content_length: i64,
    state: String,
}

async fn job_status(
    State(app): State<App>,
    Path((tenant, job)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Json<JobStatus>, ApiError> {
    let subject = human(&app, &headers, tenant, Scope::Operate).await?;
    let status = sqlx::query_as(
        "SELECT j.id AS job_id, j.revision_id, j.site_id, j.printer_id, j.content_sha256, j.content_length,
            CASE WHEN r.outcome IS NOT NULL THEN r.outcome
                 WHEN a.id IS NOT NULL OR EXISTS
                      (SELECT 1 FROM restore_job_holds WHERE job_id = j.id) THEN 'held'
                 WHEN j.ready_at IS NOT NULL THEN 'ready'
                 WHEN outbox.failed_at IS NOT NULL THEN 'queue_failed'
                 ELSE 'pending' END AS state
         FROM jobs j JOIN site_operators o USING (tenant_id, site_id) JOIN outbox ON outbox.job_id = j.id
         LEFT JOIN attempts a ON a.job_id = j.id LEFT JOIN receipts r ON r.attempt_id = a.id
         WHERE j.id = $1 AND j.tenant_id = $2 AND o.subject = $3",
    )
    .bind(job)
    .bind(tenant)
    .bind(subject)
    .fetch_optional(&app.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    Ok(Json(status))
}
