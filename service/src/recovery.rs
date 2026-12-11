use anyhow::{Context, Result, ensure};
use ir::Sha256Digest;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{api::audit, storage::Storage};

pub struct VerifiedPending {
    pub job_id: Uuid,
    pub closed_epoch: Uuid,
    pub expected_payload: Sha256Digest,
    pub operator: Uuid,
    pub evidence_ref: String,
}

pub async fn make_ready(db: &PgPool, storage: &Storage, recovery: VerifiedPending) -> Result<()> {
    let VerifiedPending {
        job_id,
        closed_epoch,
        expected_payload,
        operator,
        evidence_ref,
    } = recovery;
    ensure!(
        !closed_epoch.is_nil() && !operator.is_nil(),
        "expected identified epoch and operator"
    );
    let evidence_ref = evidence_ref.trim();
    ensure!(
        !evidence_ref.is_empty() && evidence_ref.chars().count() <= 200,
        "expected journal reconciliation evidence reference"
    );
    let mut tx = db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(48173905)")
        .execute(&mut *tx)
        .await?;
    let fenced: Option<bool> =
        sqlx::query_scalar("SELECT NOT enabled AND epoch = $1 FROM print_grants WHERE singleton")
            .bind(closed_epoch)
            .fetch_optional(&mut *tx)
            .await?;
    ensure!(
        fenced == Some(true),
        "restore requires the expected closed epoch"
    );

    let (tenant, site, payload, length, revision): (Uuid, Uuid, String, i64, String) =
        sqlx::query_as(
            "SELECT j.tenant_id, j.site_id, j.content_sha256, j.content_length, r.sha256
         FROM jobs j JOIN outbox o ON o.job_id = j.id
         JOIN revisions r ON (r.tenant_id, r.id) = (j.tenant_id, j.revision_id)
         WHERE j.id = $1 AND j.ready_at IS NULL AND o.sent_at IS NOT NULL AND o.failed_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM attempts WHERE job_id = j.id)
         FOR UPDATE OF j",
        )
        .bind(job_id)
        .fetch_optional(&mut *tx)
        .await?
        .context("job is not eligible for pending restore recovery")?;
    ensure!(
        payload == expected_payload.as_str(),
        "restore payload differs from reviewed evidence"
    );
    let revision = Sha256Digest::try_from(revision)?;
    let name = Storage::object_name(tenant, "revision", &revision);
    storage.read(&name, &revision).await?;
    let name = Storage::object_name(tenant, "payload", &expected_payload);
    let bytes = storage.read(&name, &expected_payload).await?;
    ensure!(
        bytes.len() as i64 == length,
        "restored payload length differs"
    );

    // Recovery repairs only readiness. It sends no queue message and cannot
    // widen the approved list or create an attempt.
    sqlx::query("UPDATE jobs SET ready_at = now() WHERE id = $1")
        .bind(job_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO restore_recoveries (job_id, epoch, operator_id, evidence_ref)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(job_id)
    .bind(closed_epoch)
    .bind(operator)
    .bind(evidence_ref)
    .execute(&mut *tx)
    .await?;
    audit(
        &mut tx,
        tenant,
        Some(site),
        operator,
        "restored_pending_job",
        job_id,
    )
    .await?;
    tx.commit().await?;
    tracing::info!(event = "restored_pending_job", %job_id, %closed_epoch);
    Ok(())
}
