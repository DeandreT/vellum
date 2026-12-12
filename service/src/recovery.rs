use anyhow::{Context, Result, ensure};
use ir::Sha256Digest;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{api::audit, storage::Storage};

pub struct VerifiedPending {
    pub job_id: Uuid,
    pub closed_epoch: Uuid,
    pub expected_payload: Sha256Digest,
    pub operator: Uuid,
    pub evidence_ref: String,
}

fn evidence(closed_epoch: Uuid, operator: Uuid, evidence_ref: &str) -> Result<&str> {
    ensure!(
        !closed_epoch.is_nil() && !operator.is_nil(),
        "expected identified epoch and operator"
    );
    let evidence_ref = evidence_ref.trim();
    ensure!(
        !evidence_ref.is_empty() && evidence_ref.chars().count() <= 200,
        "expected journal reconciliation evidence reference"
    );
    Ok(evidence_ref)
}

async fn closed_restore(db: &PgPool, closed_epoch: Uuid) -> Result<Transaction<'static, Postgres>> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(48173905)")
        .execute(&mut *tx)
        .await?;
    let fenced: Option<bool> = sqlx::query_scalar(
        "SELECT restoring AND NOT enabled AND epoch = $1 FROM print_grants WHERE singleton",
    )
    .bind(closed_epoch)
    .fetch_optional(&mut *tx)
    .await?;
    ensure!(
        fenced == Some(true),
        "restore requires the expected closed restore epoch"
    );
    Ok(tx)
}

pub async fn prepare(
    db: &PgPool,
    closed_epoch: Uuid,
    operator: Uuid,
    evidence_ref: &str,
) -> Result<()> {
    let evidence_ref = evidence(closed_epoch, operator, evidence_ref)?;
    let mut tx = closed_restore(db, closed_epoch).await?;
    let inserted = sqlx::query(
        "INSERT INTO restore_epochs (epoch, operator_id, evidence_ref) VALUES ($1, $2, $3)
         ON CONFLICT DO NOTHING",
    )
    .bind(closed_epoch)
    .bind(operator)
    .bind(evidence_ref)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        let prior: (Uuid, String) =
            sqlx::query_as("SELECT operator_id, evidence_ref FROM restore_epochs WHERE epoch = $1")
                .bind(closed_epoch)
                .fetch_one(&mut *tx)
                .await?;
        ensure!(
            prior == (operator, evidence_ref.to_owned()),
            "restore epoch was already prepared"
        );
    } else {
        // A restored no-attempt row says nothing about handoffs after the
        // snapshot. Fence every such job, including ready and unsent ones.
        sqlx::query(
            "INSERT INTO restore_job_holds (job_id, epoch)
             SELECT j.id, $1 FROM jobs j WHERE NOT EXISTS (SELECT 1 FROM attempts WHERE job_id = j.id)
             ON CONFLICT (job_id) DO UPDATE SET epoch = EXCLUDED.epoch
             WHERE restore_job_holds.journal_ref IS NULL",
        )
        .bind(closed_epoch)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn record_handoff(
    db: &PgPool,
    job_id: Uuid,
    closed_epoch: Uuid,
    operator: Uuid,
    journal_ref: &str,
) -> Result<()> {
    let journal_ref = evidence(closed_epoch, operator, journal_ref)?;
    let mut tx = closed_restore(db, closed_epoch).await?;
    let changed = sqlx::query(
        "UPDATE restore_job_holds SET journal_ref = $3, journal_operator_id = $4, journal_recorded_at = now()
         WHERE job_id = $1 AND epoch = $2 AND journal_ref IS NULL",
    )
    .bind(job_id)
    .bind(closed_epoch)
    .bind(journal_ref)
    .bind(operator)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() == 0 {
        let prior: Option<(Option<Uuid>, Option<String>)> = sqlx::query_as(
            "SELECT journal_operator_id, journal_ref FROM restore_job_holds WHERE job_id = $1 AND epoch = $2",
        )
        .bind(job_id)
        .bind(closed_epoch)
        .fetch_optional(&mut *tx)
        .await?;
        ensure!(
            prior == Some((Some(operator), Some(journal_ref.into()))),
            "no matching unverified hold for this epoch"
        );
    }
    tx.commit().await?;
    Ok(())
}

pub async fn make_ready(db: &PgPool, storage: &Storage, recovery: VerifiedPending) -> Result<()> {
    let VerifiedPending {
        job_id,
        closed_epoch,
        expected_payload,
        operator,
        evidence_ref,
    } = recovery;
    let evidence_ref = evidence(closed_epoch, operator, &evidence_ref)?;
    let mut tx = closed_restore(db, closed_epoch).await?;

    let (tenant, site, payload, length, revision, sent): (Uuid, Uuid, String, i64, String, bool) =
        sqlx::query_as(
            "SELECT j.tenant_id, j.site_id, j.content_sha256, j.content_length, r.sha256, o.sent_at IS NOT NULL
          FROM jobs j JOIN outbox o ON o.job_id = j.id
          JOIN revisions r ON (r.tenant_id, r.id) = (j.tenant_id, j.revision_id)
          JOIN restore_job_holds h ON h.job_id = j.id
          WHERE j.id = $1 AND h.epoch = $2 AND h.journal_ref IS NULL AND o.failed_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM attempts WHERE job_id = j.id)
         FOR UPDATE OF j",
        )
        .bind(job_id)
        .bind(closed_epoch)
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

    // The original outbox still dispatches any job that was never sent.
    // Recovery sends no queue message and cannot create an attempt.
    if sent {
        sqlx::query("UPDATE jobs SET ready_at = COALESCE(ready_at, now()) WHERE id = $1")
            .bind(job_id)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM restore_job_holds WHERE job_id = $1")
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
