use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use ir::Sha256Digest;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    api::{ApiError, App, audit, idempotency, unavailable},
    auth::{Agent, CertificatePin, Principal, Scope},
    production,
    storage::Storage,
};

#[cfg(test)]
pub(crate) fn openapi_claim(receipt: serde_json::Value) -> serde_json::Value {
    let receipt: Receipt = serde_json::from_value(receipt).unwrap();
    assert!(matches!(receipt.outcome, Outcome::Uncertain));
    serde_json::to_value(Claim {
        job_id: Uuid::from_u128(1),
        attempt_id: Uuid::from_u128(2),
        printer_id: "carton-capture".into(),
        content_format: "zpl".into(),
        content_sha256: Sha256Digest::of(b"sample").as_str().into(),
        content_length: 6,
    })
    .unwrap()
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/v1/agent/claims", post(claim))
        .route("/v1/agent/attempts", get(unresolved))
        .route("/v1/agent/attempts/{attempt}/payload", get(payload))
        .route("/v1/agent/attempts/{attempt}/receipt", put(receipt))
}

pub(crate) async fn enrolled(
    app: &App,
    headers: &HeaderMap,
) -> Result<(Agent, Option<CertificatePin>), ApiError> {
    let (agent, pin) = match app
        .auth
        .authenticate(headers, Scope::Agent, &app.db)
        .await
        .map_err(unavailable)?
    {
        Some(Principal::Agent(agent)) => (agent, None),
        Some(Principal::CertificateAgent { agent, pin }) => (agent, Some(pin)),
        _ => return Err(ApiError::Unauthorized),
    };
    let enabled: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM agents WHERE tenant_id = $1 AND site_id = $2 AND id = $3 AND enabled)",
    )
    .bind(agent.tenant)
    .bind(agent.site)
    .bind(agent.id)
    .fetch_one(&app.db)
    .await?;
    if enabled {
        Ok((agent, pin))
    } else {
        Err(ApiError::Forbidden)
    }
}

#[derive(Serialize, sqlx::FromRow)]
struct Claim {
    job_id: Uuid,
    attempt_id: Uuid,
    printer_id: String,
    content_format: String,
    content_sha256: String,
    content_length: i64,
}

const ATTEMPTS: &str = "
    SELECT a.job_id, a.id AS attempt_id, a.printer_id, 'zpl' AS content_format,
           j.content_sha256, j.content_length
    FROM attempts a JOIN jobs j ON j.id = a.job_id
    WHERE a.tenant_id = $1 AND a.site_id = $2 AND a.agent_id = $3";

async fn claim(State(app): State<App>, headers: HeaderMap) -> Result<Response, ApiError> {
    let (agent, pin) = enrolled(&app, &headers).await?;
    let key = idempotency(&headers)?;
    crate::telemetry::agent_contact(&app.db, agent).await;
    let mut tx = app.db.begin().await?;
    // Replay is linearized per agent independently of the deployed epoch.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!(
            "agent/{}/{}/{}",
            agent.tenant, agent.site, agent.id
        ))
        .execute(&mut *tx)
        .await?;
    let previous: Option<Option<Uuid>> = sqlx::query_scalar(
        "SELECT attempt_id FROM claim_requests WHERE tenant_id = $1 AND site_id = $2 AND agent_id = $3 AND request_key = $4",
    )
    .bind(agent.tenant)
    .bind(agent.site)
    .bind(agent.id)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?;
    let attempt_id = match previous {
        Some(value) => value,
        None => {
            let epoch = app.claim_epoch.ok_or(ApiError::Unavailable)?;
            // Ordered against the admin's exclusive lock for drain, rotation
            // and printer assignment revocation. Already-pinned attempts stay valid.
            sqlx::query("SELECT pg_advisory_xact_lock_shared(48173905)")
                .execute(&mut *tx)
                .await?;
            if let Some(pin) = pin
                && pin.enrollment(&mut *tx).await? != Some(agent)
            {
                return Err(ApiError::Unauthorized);
            }
            let grant = sqlx::query_scalar::<_, bool>(
                "SELECT enabled AND NOT restoring AND epoch = $1 FROM print_grants WHERE singleton",
            )
            .bind(epoch)
            .fetch_optional(&mut *tx)
            .await?;
            if grant != Some(true) {
                return Err(ApiError::Unavailable);
            }
            let job: Option<(Uuid, String)> = sqlx::query_as(
                "SELECT j.id, j.printer_id FROM jobs j
                 JOIN agent_printers p USING (tenant_id, site_id, printer_id)
                 JOIN agents g ON (g.tenant_id, g.site_id, g.id) = (p.tenant_id, p.site_id, p.agent_id)
                 LEFT JOIN production_jobs b ON b.job_id = j.id
                 LEFT JOIN production_queues q ON (q.tenant_id, q.site_id, q.printer_id) =
                     (b.tenant_id, b.site_id, b.printer_id)
                 WHERE j.tenant_id = $1 AND j.site_id = $2 AND p.agent_id = $3 AND j.ready_at IS NOT NULL
                   AND g.enabled
                   AND (b.queue_sequence IS NULL OR b.queue_sequence = q.next_sequence)
                   AND NOT EXISTS (SELECT 1 FROM attempts WHERE job_id = j.id)
                   AND NOT EXISTS (SELECT 1 FROM restore_job_holds WHERE job_id = j.id)
                 ORDER BY j.created_at, j.id LIMIT 1",
            )
            .bind(agent.tenant)
            .bind(agent.site)
            .bind(agent.id)
            .fetch_optional(&mut *tx)
            .await?;
            let attempt_id = if let Some((job, printer)) = job {
                let attempt_id = Uuid::new_v4();
                let inserted: Option<Uuid> = sqlx::query_scalar(
                    "INSERT INTO attempts (id, tenant_id, site_id, agent_id, printer_id, job_id)
                     VALUES ($1, $2, $3, $4, $5, $6)
                     ON CONFLICT (job_id) DO NOTHING RETURNING id",
                )
                .bind(attempt_id)
                .bind(agent.tenant)
                .bind(agent.site)
                .bind(agent.id)
                .bind(printer)
                .bind(job)
                .fetch_optional(&mut *tx)
                .await?;
                if let Some(id) = inserted {
                    audit(
                        &mut tx,
                        agent.tenant,
                        Some(agent.site),
                        agent.id,
                        "attempt_granted",
                        id,
                    )
                    .await?;
                    tracing::info!(event = "attempt_granted", job_id = %job, attempt_id = %id);
                }
                inserted
            } else {
                None
            };
            sqlx::query(
                "INSERT INTO claim_requests (tenant_id, site_id, agent_id, request_key, attempt_id)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(agent.tenant)
            .bind(agent.site)
            .bind(agent.id)
            .bind(key)
            .bind(attempt_id)
            .execute(&mut *tx)
            .await?;
            attempt_id
        }
    };
    let response = if let Some(attempt_id) = attempt_id {
        let query = format!("{ATTEMPTS} AND a.id = $4");
        let claim: Claim = sqlx::query_as(&query)
            .bind(agent.tenant)
            .bind(agent.site)
            .bind(agent.id)
            .bind(attempt_id)
            .fetch_one(&mut *tx)
            .await?;
        Json(claim).into_response()
    } else {
        StatusCode::NO_CONTENT.into_response()
    };
    tx.commit().await?;
    Ok(response)
}

async fn unresolved(
    State(app): State<App>,
    headers: HeaderMap,
) -> Result<Json<Vec<Claim>>, ApiError> {
    let (agent, _) = enrolled(&app, &headers).await?;
    let query = format!(
        "{ATTEMPTS}
        AND NOT EXISTS (SELECT 1 FROM receipts WHERE attempt_id = a.id)
        AND NOT EXISTS (SELECT 1 FROM offline_print_grants g WHERE g.job_id = a.job_id AND g.journal_id IS NULL)
        ORDER BY a.claimed_at, a.id"
    );
    let rows = sqlx::query_as(&query)
        .bind(agent.tenant)
        .bind(agent.site)
        .bind(agent.id)
        .fetch_all(&app.db)
        .await?;
    Ok(Json(rows))
}

async fn payload(
    State(app): State<App>,
    Path(attempt): Path<Uuid>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let (agent, _) = enrolled(&app, &headers).await?;
    let content: Option<(String, i64, bool)> = sqlx::query_as(
        "SELECT j.content_sha256, j.content_length, (r.attempt_id IS NOT NULL)
         FROM attempts a JOIN jobs j ON j.id = a.job_id LEFT JOIN receipts r ON r.attempt_id = a.id
          WHERE a.tenant_id = $1 AND a.site_id = $2 AND a.agent_id = $3 AND a.id = $4
            AND NOT EXISTS (SELECT 1 FROM offline_print_grants g WHERE g.job_id = a.job_id)",
    )
    .bind(agent.tenant)
    .bind(agent.site)
    .bind(agent.id)
    .bind(attempt)
    .fetch_optional(&app.db)
    .await?;
    let (digest, length, terminal) = content.ok_or(ApiError::NotFound)?;
    if terminal {
        return Err(ApiError::Conflict);
    }
    let digest = Sha256Digest::try_from(digest).map_err(|_| ApiError::Unavailable)?;
    let name = Storage::object_name(agent.tenant, "payload", &digest);
    let bytes = app
        .storage
        .read(&name, &digest)
        .await
        .map_err(unavailable)?;
    if bytes.len() as i64 != length {
        return Err(ApiError::Unavailable);
    }
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Captured,
    Accepted,
    Uncertain,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    outcome: Outcome,
}

async fn receipt(
    State(app): State<App>,
    Path(attempt): Path<Uuid>,
    headers: HeaderMap,
    Json(receipt): Json<Receipt>,
) -> Result<StatusCode, ApiError> {
    let (agent, _) = enrolled(&app, &headers).await?;
    let outcome = match receipt.outcome {
        Outcome::Captured => "captured",
        Outcome::Accepted => "accepted",
        Outcome::Uncertain => "uncertain",
    };
    crate::telemetry::agent_contact(&app.db, agent).await;
    let mut tx = app.db.begin().await?;
    sqlx::query_scalar::<_, Uuid>(
         "SELECT id FROM attempts a WHERE tenant_id = $1 AND site_id = $2 AND agent_id = $3 AND id = $4
          AND NOT EXISTS (SELECT 1 FROM offline_print_grants g WHERE g.job_id = a.job_id)",
    )
    .bind(agent.tenant)
    .bind(agent.site)
    .bind(agent.id)
    .bind(attempt)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let inserted = sqlx::query(
        "INSERT INTO receipts (attempt_id, outcome) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(attempt)
    .bind(outcome)
    .execute(&mut *tx)
    .await?;
    let recorded = inserted.rows_affected() == 1;
    if recorded {
        if outcome != "uncertain" {
            production::advance_queue(&mut tx, attempt).await?;
        }
        audit(
            &mut tx,
            agent.tenant,
            Some(agent.site),
            agent.id,
            "receipt_recorded",
            attempt,
        )
        .await?;
    } else {
        let prior: String =
            sqlx::query_scalar("SELECT outcome FROM receipts WHERE attempt_id = $1")
                .bind(attempt)
                .fetch_one(&mut *tx)
                .await?;
        if prior != outcome {
            return Err(ApiError::Conflict);
        }
    }
    tx.commit().await?;
    crate::telemetry::receipt_committed(recorded, outcome);
    Ok(StatusCode::NO_CONTENT)
}
