use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use ir::{Dpi, Sha256Digest};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    api::{self, ApiError, App, JobAdmission},
    auth::{Agent, Scope},
    production::{Batch, JobRoute, SerialRange},
    release,
};

use super::{GRANT, Grant, MAX_CONTENT, MAX_VALIDITY_MS, Selection, open_epoch, unix_ms};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Prepare {
    site_id: Uuid,
    agent_id: Uuid,
    printer_id: String,
    stock_id: String,
    revision_id: Uuid,
    expires_unix_ms: i64,
    production: Batch,
}

pub(super) async fn job(
    State(app): State<App>,
    Path(tenant): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<Prepare>,
) -> Result<(StatusCode, Json<Selection>), ApiError> {
    let actor = api::human(&app, &headers, tenant, Scope::Operate).await?;
    let key = api::idempotency(&headers)?;
    let request_sha = Sha256Digest::of(
        &serde_json::to_vec(&("offline_prepare", &request)).map_err(|_| ApiError::Invalid)?,
    );
    let route = JobRoute {
        tenant,
        site: request.site_id,
        printer: &request.printer_id,
    };
    let admission = JobAdmission {
        route,
        revision_id: request.revision_id,
        actor,
        key,
        request_sha: &request_sha,
    };
    let mut tx = app.db.begin().await?;
    if let Some(job) = admission.replay(&mut tx).await? {
        let selection = selection(&mut tx, job).await?;
        tx.commit().await?;
        return Ok((StatusCode::OK, Json(selection)));
    }
    let now = unix_ms(&mut tx).await?;
    if !(now + 1..=now + MAX_VALIDITY_MS).contains(&request.expires_unix_ms) {
        return Err(ApiError::Invalid);
    }
    let epoch = open_epoch(&mut tx).await?;
    let batch = request.production;
    batch.check_offline()?;
    let release =
        release::check_current(&mut tx, tenant, request.revision_id, &batch.publication).await?;
    batch.check_queue(&mut tx, &admission.route).await?;
    let template = api::load_template(&app, tenant, &release.revision.package_sha256).await?;
    let stock =
        Sha256Digest::of(&serde_json::to_vec(&template.stock).map_err(|_| ApiError::Invalid)?);
    let agent = Agent {
        tenant,
        site: request.site_id,
        id: request.agent_id,
    };
    authorize_stock(
        &mut tx,
        agent,
        actor,
        &request.printer_id,
        &request.stock_id,
        &stock,
    )
    .await?;
    let range = SerialRange::reserve(
        &mut tx,
        tenant,
        batch.counter_id,
        batch.publication.label_id,
        1,
        &template,
    )
    .await?;
    let mut rendered = tokio::task::spawn_blocking(move || batch.render(&template, range))
        .await
        .map_err(|_| ApiError::Unavailable)??;
    let payload = std::mem::take(&mut rendered.payload);
    if payload.len() > MAX_CONTENT {
        return Err(ApiError::Invalid);
    }
    let job = admission
        .pin_without_outbox(&app, &mut tx, payload, "offline_grant_prepared")
        .await?;
    rendered.persist(&mut tx, job, &admission.route).await?;
    sqlx::query(
        "INSERT INTO attempts (id, tenant_id, site_id, agent_id, printer_id, job_id)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(Uuid::new_v4())
    .bind(tenant)
    .bind(agent.site)
    .bind(agent.id)
    .bind(&request.printer_id)
    .bind(job)
    .execute(&mut *tx)
    .await?;
    let not_before = unix_ms(&mut tx).await?;
    if not_before >= request.expires_unix_ms {
        return Err(ApiError::Conflict);
    }
    sqlx::query(
        "INSERT INTO offline_print_grants
            (job_id, issue_epoch, stock_id, stock_sha256, not_before_unix_ms, expires_unix_ms)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(job)
    .bind(epoch)
    .bind(&request.stock_id)
    .bind(stock.as_str())
    .bind(not_before)
    .bind(request.expires_unix_ms)
    .execute(&mut *tx)
    .await?;
    let selection = selection(&mut tx, job).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(selection)))
}

async fn selection(tx: &mut PgConnection, job: Uuid) -> Result<Selection, ApiError> {
    let grant: Grant = sqlx::query_as(&format!("{GRANT} WHERE j.id = $1"))
        .bind(job)
        .fetch_one(tx)
        .await?;
    grant.selection()
}

pub(super) async fn authorize_stock(
    tx: &mut PgConnection,
    agent: Agent,
    subject: Uuid,
    printer: &str,
    stock: &str,
    digest: &Sha256Digest,
) -> Result<(), ApiError> {
    // Grant authorization is evaluated under the shared print-control lock.
    let allowed: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM agents a
         JOIN agent_printers p ON (p.tenant_id, p.site_id, p.agent_id) = (a.tenant_id, a.site_id, a.id)
         JOIN printer_stock_profiles s ON (s.tenant_id, s.site_id, s.printer_id) = (p.tenant_id, p.site_id, p.printer_id)
         JOIN site_operators o ON (o.tenant_id, o.site_id) = (a.tenant_id, a.site_id)
         JOIN memberships m ON (m.tenant_id, m.subject) = (o.tenant_id, o.subject)
         WHERE a.tenant_id = $1 AND a.site_id = $2 AND a.id = $3 AND a.enabled
           AND o.subject = $4 AND m.role = 'operate'
           AND p.printer_id = $5 AND s.stock_id = $6 AND s.stock_sha256 = $7
           AND s.content_format = 'zpl' AND s.dpi = $8",
    )
    .bind(agent.tenant)
    .bind(agent.site)
    .bind(agent.id)
    .bind(subject)
    .bind(printer)
    .bind(stock)
    .bind(digest.as_str())
    .bind(i32::from(Dpi::THERMAL.get()))
    .fetch_optional(tx)
    .await?;
    allowed.map(|_| ()).ok_or(ApiError::Forbidden)
}
