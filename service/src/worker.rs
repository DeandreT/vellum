use anyhow::{Context, Result};
use azure_storage_queue::models::{QueueClientReceiveMessagesOptions, ReceivedMessage};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    storage::{STORAGE_TIMEOUT, Storage},
    telemetry,
};

pub async fn dispatch(db: &PgPool, storage: &Storage) -> Result<bool> {
    let mut tx = db.begin().await?;
    let next: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT job_id, failures FROM outbox
         WHERE sent_at IS NULL AND failed_at IS NULL AND due_at <= now()
         ORDER BY due_at, job_id FOR UPDATE SKIP LOCKED LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some((job_id, failures)) = next else {
        return Ok(false);
    };
    let failed = storage.enqueue(job_id).await.is_err();
    if !failed {
        sqlx::query("UPDATE outbox SET sent_at = now() WHERE job_id = $1")
            .bind(job_id)
            .execute(&mut *tx)
            .await?;
    } else {
        let failures = failures + 1;
        let exhausted = failures >= 8;
        sqlx::query(
            "UPDATE outbox SET failures = $2, due_at = now() + make_interval(secs => $3),
             failed_at = CASE WHEN $4 THEN now() END WHERE job_id = $1",
        )
        .bind(job_id)
        .bind(failures)
        .bind(f64::from(2i32.pow(failures as u32)))
        .bind(exhausted)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    if failed {
        tracing::warn!(event = "queue_dispatch_failed");
    }
    Ok(true)
}

pub async fn receive(storage: &Storage, visibility_seconds: i32) -> Result<Vec<ReceivedMessage>> {
    let options = QueueClientReceiveMessagesOptions {
        number_of_messages: Some(8),
        visibility_timeout: Some(visibility_seconds),
        ..Default::default()
    };
    tokio::time::timeout(STORAGE_TIMEOUT, async {
        let response = storage.queue.receive_messages(Some(options)).await?;
        Ok(response.into_model()?.items.unwrap_or_default())
    })
    .await?
}

pub async fn consume(db: &PgPool, storage: &Storage, message: ReceivedMessage) -> Result<()> {
    let message_id = message
        .message_id
        .as_deref()
        .context("missing message ID")?;
    let pop_receipt = message
        .pop_receipt
        .as_deref()
        .context("missing pop receipt")?;
    let job_id = message
        .message_text
        .as_deref()
        .and_then(|text| Uuid::parse_str(text).ok());
    let failed = if let Some(job_id) = job_id {
        let (processed, latency): (bool, Option<f64>) = sqlx::query_as(
            "WITH ready AS (
                UPDATE jobs j SET ready_at = now() WHERE j.id = $1 AND j.ready_at IS NULL
                  AND EXISTS (SELECT 1 FROM outbox o WHERE o.job_id = j.id)
                RETURNING id, greatest(0, extract(epoch FROM ready_at - created_at))::double precision AS latency
             )
             SELECT EXISTS (SELECT 1 FROM ready UNION ALL SELECT 1 FROM outbox WHERE job_id = $1),
                    (SELECT latency FROM ready)",
        )
        .bind(job_id)
        .fetch_one(db)
        .await?;
        // SQLx drains the autocommit statement through completion. Only the
        // row changed by this transaction can supply a latency measurement.
        telemetry::first_ready(latency);
        (!processed).then_some("missing_job")
    } else {
        Some("invalid_job_id")
    };
    if let Some(reason) = failed {
        let recorded = sqlx::query(
            "INSERT INTO failed_messages (message_id, reason) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(message_id)
        .bind(reason)
        .execute(db)
        .await?;
        if recorded.rows_affected() == 1 {
            tracing::warn!(event = "queue_message_quarantined");
        }
    }

    // Only acknowledge after the readiness update / quarantine commits. Old receipts
    // and duplicate IDs cannot undo that transaction.
    tokio::time::timeout(
        STORAGE_TIMEOUT,
        storage.queue.delete_message(message_id, pop_receipt, None),
    )
    .await??;
    Ok(())
}
