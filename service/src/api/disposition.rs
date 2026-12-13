use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use release_policy::Outcome;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{ApiError, App, Scope, audit, check_accepting, human, idempotency, lock_request};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    site_id: Uuid,
    finding: String,
    evidence_ref: String,
    previous_disposition_id: Option<Uuid>,
}

#[derive(Deserialize, Serialize, sqlx::FromRow)]
pub(super) struct Finding {
    id: Uuid,
    actor_id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    recorded_at: OffsetDateTime,
    pub(super) finding: String,
    evidence_ref: String,
}

pub(crate) fn eligible_history(outcome: Option<&str>, finding: Option<&str>) -> Option<Outcome> {
    match (outcome, finding) {
        (Some("captured"), None) => Some(Outcome::Captured),
        (Some("uncertain"), Some("confirmed_output")) => Some(Outcome::PhysicalConfirmed),
        _ => None,
    }
}

#[derive(sqlx::FromRow)]
struct Attempt {
    outcome: Option<String>,
    held: bool,
    previous_id: Option<Uuid>,
    previous_finding: Option<String>,
}

async fn scoped_attempt(
    tx: &mut PgConnection,
    tenant: Uuid,
    site: Uuid,
    job: Uuid,
    attempt: Uuid,
    actor: Uuid,
) -> Result<Attempt, ApiError> {
    sqlx::query_as(
        "SELECT r.outcome, EXISTS (SELECT FROM restore_job_holds WHERE job_id=a.job_id) AS held,
                d.id AS previous_id, d.finding AS previous_finding
         FROM attempts a JOIN site_operators o USING (tenant_id,site_id)
         JOIN outbox b ON b.job_id=a.job_id
         JOIN memberships m ON (m.tenant_id,m.subject,m.role)=(a.tenant_id,o.subject,'operate')
         LEFT JOIN receipts r ON r.attempt_id=a.id
         LEFT JOIN current_dispositions d ON d.attempt_id=a.id
         WHERE (a.tenant_id,a.site_id,a.job_id,a.id,o.subject)=($1,$2,$3,$4,$5)
           AND NOT EXISTS (SELECT FROM historical_reprints WHERE job_id=a.job_id)",
    )
    .bind(tenant)
    .bind(site)
    .bind(job)
    .bind(attempt)
    .bind(actor)
    .fetch_optional(tx)
    .await?
    .ok_or(ApiError::NotFound)
}

pub(super) async fn record(
    State(app): State<App>,
    Path((tenant, job, attempt)): Path<(Uuid, Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<Request>,
) -> Result<(StatusCode, Json<Finding>), ApiError> {
    let actor = human(&app, &headers, tenant, Scope::Operate).await?;
    let key = idempotency(&headers)?;
    if !matches!(
        request.finding.as_str(),
        "confirmed_output" | "confirmed_no_output" | "unresolved"
    ) || request.evidence_ref.trim().is_empty()
        || request.evidence_ref.chars().count() > 500
        || request.evidence_ref.chars().any(char::is_control)
    {
        return Err(ApiError::Invalid);
    }
    let mut tx = app.db.begin().await?;
    lock_request(&mut tx, tenant, actor, key).await?;
    let site = request.site_id;
    scoped_attempt(&mut tx, tenant, site, job, attempt, actor).await?;
    let prior: Option<Replay> = sqlx::query_as(
        "SELECT * FROM attempt_dispositions WHERE tenant_id=$1 AND actor_id=$2 AND request_key=$3",
    )
    .bind(tenant)
    .bind(actor)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(Replay {
        attempt_id,
        previous_disposition_id,
        result,
    }) = prior
    {
        if attempt_id != attempt
            || previous_disposition_id != request.previous_disposition_id
            || result.finding != request.finding
            || result.evidence_ref != request.evidence_ref
        {
            return Err(ApiError::Conflict);
        }
        tx.commit().await?;
        return Ok((StatusCode::OK, Json(result)));
    }
    check_accepting(&mut tx).await?;
    // Serialize competing operators without giving the API UPDATE rights on attempts.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 1))")
        .bind(attempt.to_string())
        .execute(&mut *tx)
        .await?;
    let current = scoped_attempt(&mut tx, tenant, site, job, attempt, actor).await?;
    if current.held
        || current.outcome.as_deref() != Some("uncertain")
        || current.previous_id != request.previous_disposition_id
        || !matches!(
            current.previous_finding.as_deref(),
            None | Some("unresolved")
        )
    {
        return Err(ApiError::Conflict);
    }
    let result: Finding = sqlx::query_as(
        "INSERT INTO attempt_dispositions
         (id,tenant_id,site_id,job_id,attempt_id,actor_id,request_key,finding,evidence_ref,previous_disposition_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING *"
    ).bind(Uuid::new_v4()).bind(tenant).bind(site).bind(job).bind(attempt).bind(actor)
    .bind(key).bind(request.finding).bind(request.evidence_ref).bind(current.previous_id)
    .fetch_one(&mut *tx).await?;
    audit(
        &mut tx,
        tenant,
        Some(site),
        actor,
        "attempt_disposition_recorded",
        result.id,
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(result)))
}

#[derive(sqlx::FromRow)]
struct Replay {
    attempt_id: Uuid,
    previous_disposition_id: Option<Uuid>,
    #[sqlx(flatten)]
    result: Finding,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn findings_never_promote_acknowledgements_or_missing_receipts() {
        for receipt in [None, Some("accepted"), Some("uncertain")] {
            for finding in [
                None,
                Some("unresolved"),
                Some("confirmed_no_output"),
                Some("confirmed_output"),
            ] {
                assert_eq!(
                    eligible_history(receipt, finding).is_some(),
                    receipt == Some("uncertain") && finding == Some("confirmed_output")
                );
            }
        }
        assert_eq!(
            eligible_history(Some("captured"), None),
            Some(Outcome::Captured)
        );
    }
}
