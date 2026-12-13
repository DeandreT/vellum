#[cfg(test)]
pub(crate) mod openapi;
mod prepare;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{post, put},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ir::Sha256Digest;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    agent,
    api::{ApiError, App, audit, check_accepting, unavailable},
    auth::Agent,
    release::{self, PublicationProof},
    storage::Storage,
};

pub(super) const MAX_CONTENT: usize = 1024 * 1024;
const MAX_VALIDITY_MS: i64 = 60 * 60 * 1000;

pub(crate) fn operator_routes() -> Router<App> {
    Router::new().route("/v1/tenants/{tenant}/offline/jobs", post(prepare::job))
}

pub(crate) fn agent_routes() -> Router<App> {
    Router::new()
        .route("/v1/agent/offline/{job}/checkout", post(checkout))
        .route("/v1/agent/offline/{job}/receipt", put(receipt))
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Selection {
    job_id: Uuid,
    request_key: Uuid,
    scope: PrintScope,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct PrintScope {
    tenant_id: Uuid,
    site_id: Uuid,
    agent_id: Uuid,
    requested_by: Uuid,
    revision_id: Uuid,
    revision_sha256: Sha256Digest,
    printer_id: String,
    stock_id: String,
}

#[derive(sqlx::FromRow)]
struct Grant {
    job_id: Uuid,
    attempt_id: Uuid,
    tenant_id: Uuid,
    site_id: Uuid,
    agent_id: Uuid,
    printer_id: String,
    requested_by: Uuid,
    request_key: Uuid,
    revision_id: Uuid,
    revision_sha256: String,
    stock_id: String,
    stock_sha256: String,
    content_sha256: String,
    content_length: i64,
    label_id: Uuid,
    revision_number: i64,
    activation: i64,
    issue_epoch: Uuid,
    not_before_unix_ms: i64,
    expires_unix_ms: i64,
    journal_id: Option<Uuid>,
    started_unix_ms: Option<i64>,
    finished_unix_ms: Option<i64>,
}

const GRANT: &str = "SELECT j.id AS job_id, a.id AS attempt_id, j.tenant_id, j.site_id,
    a.agent_id, j.printer_id, j.requested_by, j.request_key, j.revision_id,
    r.sha256 AS revision_sha256, g.stock_id, g.stock_sha256, j.content_sha256, j.content_length,
    p.label_id, p.revision_number, p.activation, g.issue_epoch, g.not_before_unix_ms,
    g.expires_unix_ms, g.journal_id, g.started_unix_ms, g.finished_unix_ms
    FROM offline_print_grants g
    JOIN jobs j ON j.id = g.job_id
    JOIN revisions r ON (r.tenant_id, r.id) = (j.tenant_id, j.revision_id)
    JOIN production_jobs p ON p.job_id = g.job_id
    JOIN attempts a ON a.job_id = g.job_id";

impl Grant {
    async fn enrolled(tx: &mut PgConnection, agent: Agent, job: Uuid) -> Result<Self, ApiError> {
        let sql = format!(
            "{GRANT} WHERE j.id = $1 AND a.tenant_id = $2 AND a.site_id = $3 AND a.agent_id = $4
             FOR UPDATE OF g"
        );
        sqlx::query_as(&sql)
            .bind(job)
            .bind(agent.tenant)
            .bind(agent.site)
            .bind(agent.id)
            .fetch_optional(tx)
            .await?
            .ok_or(ApiError::NotFound)
    }

    fn selection(&self) -> Result<Selection, ApiError> {
        let revision_sha256 = digest(&self.revision_sha256)?;
        Ok(Selection {
            job_id: self.job_id,
            request_key: self.request_key,
            scope: PrintScope {
                tenant_id: self.tenant_id,
                site_id: self.site_id,
                agent_id: self.agent_id,
                requested_by: self.requested_by,
                revision_id: self.revision_id,
                revision_sha256,
                printer_id: self.printer_id.clone(),
                stock_id: self.stock_id.clone(),
            },
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckoutRequest {
    journal_id: Uuid,
    selection: Selection,
}

#[derive(Serialize)]
struct Manifest {
    journal_id: Uuid,
    attempt_id: Uuid,
    selection: Selection,
    not_before_unix_ms: i64,
    expires_unix_ms: i64,
    content_format: &'static str,
    content_sha256: Sha256Digest,
    content_length: i64,
    reservation_job_id: Uuid,
    serial_values: Vec<String>,
}

#[derive(Serialize)]
struct Checkout {
    manifest: Manifest,
    payload: String,
}

async fn checkout(
    State(app): State<App>,
    Path(job): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<CheckoutRequest>,
) -> Result<Json<Checkout>, ApiError> {
    let (agent, _) = agent::enrolled(&app, &headers).await?;
    if request.journal_id.is_nil() || request.selection.job_id != job {
        return Err(ApiError::Invalid);
    }
    let mut tx = app.db.begin().await?;
    let epoch = open_epoch(&mut tx).await?;
    let grant = Grant::enrolled(&mut tx, agent, job).await?;
    let selection = grant.selection()?;
    if selection != request.selection {
        return Err(ApiError::Forbidden);
    }
    if grant.issue_epoch != epoch
        || app.claim_epoch != Some(epoch)
        || grant.journal_id.is_some_and(|id| id != request.journal_id)
        || receipt_outcome(&mut tx, grant.attempt_id).await?.is_some()
    {
        return Err(ApiError::Conflict);
    }
    let proof = PublicationProof {
        label_id: grant.label_id,
        package_sha256: selection.scope.revision_sha256.clone(),
        revision_number: grant
            .revision_number
            .try_into()
            .map_err(|_| ApiError::Unavailable)?,
        activation: grant
            .activation
            .try_into()
            .map_err(|_| ApiError::Unavailable)?,
    };
    release::check_current(&mut tx, agent.tenant, grant.revision_id, &proof).await?;
    prepare::authorize_stock(
        &mut tx,
        agent,
        grant.requested_by,
        &grant.printer_id,
        &grant.stock_id,
        &digest(&grant.stock_sha256)?,
    )
    .await?;
    let content_sha256 = digest(&grant.content_sha256)?;
    let name = Storage::object_name(agent.tenant, "payload", &content_sha256);
    let bytes = app
        .storage
        .read(&name, &content_sha256)
        .await
        .map_err(unavailable)?;
    if bytes.len() > MAX_CONTENT || bytes.len() as i64 != grant.content_length {
        return Err(ApiError::Unavailable);
    }
    let serial_values: Vec<String> = sqlx::query_scalar(
        "SELECT serial FROM production_serials WHERE job_id = $1 ORDER BY ordinal",
    )
    .bind(job)
    .fetch_all(&mut *tx)
    .await?;
    if serial_values.len() != 1 {
        return Err(ApiError::Unavailable);
    }
    let now = unix_ms(&mut tx).await?;
    if now < grant.not_before_unix_ms || now >= grant.expires_unix_ms {
        return Err(ApiError::Conflict);
    }
    if grant.journal_id.is_none() {
        sqlx::query("UPDATE offline_print_grants SET journal_id = $2 WHERE job_id = $1")
            .bind(job)
            .bind(request.journal_id)
            .execute(&mut *tx)
            .await?;
        audit(
            &mut tx,
            agent.tenant,
            Some(agent.site),
            agent.id,
            "offline_grant_checked_out",
            grant.attempt_id,
        )
        .await?;
    }
    tx.commit().await?;
    crate::telemetry::agent_contact(&app.db, agent).await;
    Ok(Json(Checkout {
        manifest: Manifest {
            journal_id: request.journal_id,
            attempt_id: grant.attempt_id,
            selection,
            not_before_unix_ms: grant.not_before_unix_ms,
            expires_unix_ms: grant.expires_unix_ms,
            content_format: "zpl",
            content_sha256,
            content_length: grant.content_length,
            reservation_job_id: job,
            serial_values,
        },
        payload: STANDARD.encode(bytes),
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Captured,
    Accepted,
    Uncertain,
}

impl Outcome {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Captured => "captured",
            Self::Accepted => "accepted",
            Self::Uncertain => "uncertain",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    journal_id: Uuid,
    started_unix_ms: i64,
    finished_unix_ms: i64,
    outcome: Outcome,
}

async fn receipt(
    State(app): State<App>,
    Path(job): Path<Uuid>,
    headers: HeaderMap,
    Json(receipt): Json<Receipt>,
) -> Result<StatusCode, ApiError> {
    let (agent, _) = agent::enrolled(&app, &headers).await?;
    let mut tx = app.db.begin().await?;
    // Receipts intentionally do not require an open or current dispatch epoch.
    let grant = Grant::enrolled(&mut tx, agent, job).await?;
    if grant.journal_id != Some(receipt.journal_id) {
        return Err(ApiError::NotFound);
    }
    if receipt.started_unix_ms < grant.not_before_unix_ms
        || receipt.started_unix_ms >= grant.expires_unix_ms
        || receipt.finished_unix_ms < receipt.started_unix_ms
    {
        return Err(ApiError::Invalid);
    }
    let outcome = receipt.outcome.as_str();
    if let Some(prior) = receipt_outcome(&mut tx, grant.attempt_id).await? {
        if prior != outcome
            || grant.started_unix_ms != Some(receipt.started_unix_ms)
            || grant.finished_unix_ms != Some(receipt.finished_unix_ms)
        {
            return Err(ApiError::Conflict);
        }
        tx.commit().await?;
        crate::telemetry::agent_contact(&app.db, agent).await;
        return Ok(StatusCode::NO_CONTENT);
    }
    sqlx::query("INSERT INTO receipts (attempt_id, outcome) VALUES ($1, $2)")
        .bind(grant.attempt_id)
        .bind(outcome)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE offline_print_grants SET started_unix_ms = $2, finished_unix_ms = $3 WHERE job_id = $1",
    )
    .bind(job)
    .bind(receipt.started_unix_ms)
    .bind(receipt.finished_unix_ms)
    .execute(&mut *tx)
    .await?;
    audit(
        &mut tx,
        agent.tenant,
        Some(agent.site),
        agent.id,
        "offline_receipt_reconciled",
        grant.attempt_id,
    )
    .await?;
    tx.commit().await?;
    crate::telemetry::receipt_committed(true, outcome);
    crate::telemetry::agent_contact(&app.db, agent).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn receipt_outcome(tx: &mut PgConnection, attempt: Uuid) -> Result<Option<String>, ApiError> {
    // Read after acquiring the grant lock so a concurrent relay is visible.
    Ok(
        sqlx::query_scalar("SELECT outcome FROM receipts WHERE attempt_id = $1")
            .bind(attempt)
            .fetch_optional(tx)
            .await?,
    )
}

async fn open_epoch(tx: &mut PgConnection) -> Result<Uuid, ApiError> {
    check_accepting(tx).await?;
    sqlx::query_scalar("SELECT epoch FROM print_grants WHERE singleton AND enabled")
        .fetch_optional(tx)
        .await?
        .ok_or(ApiError::Unavailable)
}

async fn unix_ms(tx: &mut PgConnection) -> Result<i64, ApiError> {
    Ok(
        sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint")
            .fetch_one(tx)
            .await?,
    )
}

fn digest(value: &str) -> Result<Sha256Digest, ApiError> {
    Sha256Digest::try_from(value.to_owned()).map_err(|_| ApiError::Unavailable)
}
