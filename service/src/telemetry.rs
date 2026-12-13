use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;

use crate::auth::Agent;

#[derive(Debug, Eq, PartialEq, sqlx::FromRow)]
pub struct QueueSample {
    pub logical_queue_depth: i64,
    pub oldest_uncompleted_age_seconds: Option<i64>,
    pub oldest_pending_outbox_age_seconds: Option<i64>,
}

fn emit_queue_sample(value: Option<&QueueSample>) {
    if let Some(value) = value {
        // Tracing omits absent ages. The collector projects them as null.
        tracing::info!(
            event = "queue_sample",
            logical_queue_depth = value.logical_queue_depth,
            oldest_uncompleted_age_seconds = value.oldest_uncompleted_age_seconds,
            oldest_pending_outbox_age_seconds = value.oldest_pending_outbox_age_seconds,
        );
    } else {
        tracing::warn!(event = "queue_sample_failed");
    }
}

pub async fn queue_sample(db: &PgPool) -> Option<QueueSample> {
    let sample = tokio::time::timeout(
        Duration::from_secs(5),
        sqlx::query_as::<_, QueueSample>("SELECT * FROM service_queue_sample").fetch_one(db),
    )
    .await
    .ok()
    .and_then(Result::ok);
    emit_queue_sample(sample.as_ref());
    sample
}

pub(crate) fn first_ready(latency: Option<f64>) {
    if let Some(seconds) = latency {
        tracing::info!(event = "ready_latency", ready_latency_seconds = seconds);
    }
}

pub(crate) fn receipt_committed(recorded: bool, outcome: &'static str) {
    if recorded {
        tracing::info!(event = "receipt_committed", outcome);
    }
}

pub async fn sample_worker(db: &PgPool) {
    let mut every = tokio::time::interval(Duration::from_secs(30));
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        every.tick().await;
        queue_sample(db).await;
    }
}

pub(crate) async fn agent_contact(db: &PgPool, agent: Agent) {
    let update = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO agent_heartbeats (tenant_id, site_id, agent_id, last_emitted)
         SELECT tenant_id, site_id, id, now() FROM agents
         WHERE tenant_id = $1 AND site_id = $2 AND id = $3 AND enabled
         ON CONFLICT (tenant_id, site_id, agent_id) DO UPDATE SET last_emitted = EXCLUDED.last_emitted
         WHERE agent_heartbeats.last_emitted <= EXCLUDED.last_emitted - interval '1 minute'
         RETURNING agent_id",
    )
    .bind(agent.tenant)
    .bind(agent.site)
    .bind(agent.id)
    .fetch_optional(db);
    match tokio::time::timeout(Duration::from_secs(1), update).await {
        Ok(Ok(Some(id))) => emit_heartbeat(id),
        Ok(Ok(None)) => {}
        // Local diagnostic only. The collector's missing-contact condition
        // covers absent measurements; a failure is not a heartbeat.
        _ => tracing::warn!(event = "agent_heartbeat_failed"),
    }
}

fn emit_heartbeat(id: Uuid) {
    tracing::info!(event = "agent_heartbeat", agent_id = %id);
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn normalized_json_has_only_contract_fields_and_omits_absent_ages() {
        let output = tempfile::NamedTempFile::new().unwrap();
        let logger = tracing_subscriber::fmt()
            .json()
            .with_writer(output.reopen().unwrap())
            .finish();
        let agent = Uuid::from_u128(1);
        // Use a scoped dispatch so the assertion exercises actual tracing JSON.
        tracing::subscriber::with_default(logger, || {
            emit_queue_sample(Some(&QueueSample {
                logical_queue_depth: 1,
                oldest_uncompleted_age_seconds: Some(12),
                oldest_pending_outbox_age_seconds: Some(7),
            }));
            emit_queue_sample(Some(&QueueSample {
                logical_queue_depth: 0,
                oldest_uncompleted_age_seconds: Some(24),
                oldest_pending_outbox_age_seconds: None,
            }));
            emit_queue_sample(Some(&QueueSample {
                logical_queue_depth: 0,
                oldest_uncompleted_age_seconds: None,
                oldest_pending_outbox_age_seconds: None,
            }));
            emit_queue_sample(None);
            first_ready(Some(2.5));
            first_ready(None);
            emit_heartbeat(agent);
            receipt_committed(true, "uncertain");
            receipt_committed(false, "uncertain");
        });
        let fields = serde_json::Deserializer::from_reader(output.reopen().unwrap())
            .into_iter::<Value>()
            .map(|line| line.unwrap()["fields"].clone())
            .collect::<Vec<_>>();
        assert_eq!(
            fields,
            [
                json!({"event":"queue_sample","logical_queue_depth":1,
                   "oldest_uncompleted_age_seconds":12,"oldest_pending_outbox_age_seconds":7}),
                json!({"event":"queue_sample","logical_queue_depth":0,"oldest_uncompleted_age_seconds":24}),
                json!({"event":"queue_sample","logical_queue_depth":0}),
                json!({"event":"queue_sample_failed"}),
                json!({"event":"ready_latency","ready_latency_seconds":2.5}),
                json!({"event":"agent_heartbeat","agent_id":agent}),
                json!({"event":"receipt_committed","outcome":"uncertain"}),
            ]
        );
    }
}
