use std::collections::BTreeSet;

use formats::{CompileOptions, OutputFormat, compile};
use ir::{Record, Sha256Digest, Template, Value};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use crate::{api::ApiError, release::PublicationProof, storage::MAX_CONTENT};

use super::SerialRange;
use super::{JobRoute, counter::valid_name};

const MAX_RECORDS: usize = 500;
pub(super) const MAX_INSTANCES: u32 = 2000;

fn one() -> u32 {
    1
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Batch {
    pub counter_id: Uuid,
    pub publication: PublicationProof,
    #[serde(default = "one")]
    copies_per_serial: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue_sequence: Option<i64>,
    records: Vec<InputRecord>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct InputRecord {
    record_id: String,
    #[serde(default = "one")]
    serial_count: u32,
    data: Record,
}

#[derive(Serialize)]
struct RetainedSerial {
    ordinal: i64,
    record_number: i32,
    serial: String,
    payload_offset: i32,
    payload_length: i32,
    payload_sha256: Sha256Digest,
}

pub(crate) struct RenderedBatch {
    request: Batch,
    first_ordinal: i64,
    serials: Vec<RetainedSerial>,
    pub payload: Vec<u8>,
}

impl Batch {
    pub(crate) fn from_lookup(
        counter_id: Uuid,
        publication: PublicationProof,
        lookup_id: Uuid,
        data: Record,
    ) -> Self {
        Self {
            counter_id,
            publication,
            copies_per_serial: 1,
            queue_sequence: None,
            records: vec![InputRecord {
                record_id: lookup_id.to_string(),
                serial_count: 1,
                data,
            }],
        }
    }

    pub(crate) fn check_offline(&self) -> Result<(), ApiError> {
        if self.serial_count()? != 1 || self.copies_per_serial != 1 || self.queue_sequence.is_some()
        {
            return Err(ApiError::Invalid);
        }
        Ok(())
    }

    pub fn serial_count(&self) -> Result<i32, ApiError> {
        if self.records.is_empty()
            || self.records.len() > MAX_RECORDS
            || self.copies_per_serial == 0
            || self.publication.revision_number == 0
            || self.publication.activation == 0
            || self
                .queue_sequence
                .is_some_and(|n| !(1..i64::MAX).contains(&n))
        {
            return Err(ApiError::Invalid);
        }
        let mut ids = BTreeSet::new();
        let mut serials: u32 = 0;
        for record in &self.records {
            if record.serial_count == 0
                || !valid_name(&record.record_id, 200)
                || !ids.insert(record.record_id.as_str())
            {
                return Err(ApiError::Invalid);
            }
            serials = serials
                .checked_add(record.serial_count)
                .ok_or(ApiError::Invalid)?;
        }
        if serials
            .checked_mul(self.copies_per_serial)
            .is_none_or(|n| n > MAX_INSTANCES)
        {
            return Err(ApiError::Invalid);
        }
        Ok(serials as i32)
    }

    pub async fn check_queue(
        &self,
        tx: &mut PgConnection,
        route: &JobRoute<'_>,
    ) -> Result<(), ApiError> {
        let next: Option<i64> = sqlx::query_scalar(
            "SELECT next_sequence FROM production_queues WHERE tenant_id = $1 AND site_id = $2 AND printer_id = $3",
        )
        .bind(route.tenant)
        .bind(route.site)
        .bind(route.printer)
        .fetch_optional(&mut *tx)
        .await?;
        match (next, self.queue_sequence) {
            (None, None) => Ok(()),
            (Some(next), Some(sequence)) if sequence >= next => Ok(()),
            _ => Err(ApiError::Conflict),
        }
    }

    pub fn render(
        self,
        template: &Template,
        range: SerialRange,
    ) -> Result<RenderedBatch, ApiError> {
        let mut payload = Vec::new();
        let mut serials = Vec::new();
        let mut ordinal = range.first_ordinal;
        for (index, record) in self.records.iter().enumerate() {
            if record.data.contains_key(&range.serial_field) {
                return Err(ApiError::Invalid);
            }
            let mut data = record.data.clone();
            for _ in 0..record.serial_count {
                let serial = range.text(ordinal);
                data.insert(range.serial_field.clone(), Value::Text(serial.clone()));
                let compiled = compile(
                    template,
                    &data,
                    OutputFormat::Zpl,
                    CompileOptions::default(),
                )
                .map_err(|_| ApiError::Invalid)?;
                let label_size = compiled.bytes.len();
                let batch_size = payload.len() + label_size * self.copies_per_serial as usize;
                if batch_size > MAX_CONTENT {
                    return Err(ApiError::Invalid);
                }
                serials.push(RetainedSerial {
                    ordinal,
                    record_number: (index + 1) as i32,
                    serial,
                    payload_offset: payload.len() as i32,
                    payload_length: label_size as i32,
                    payload_sha256: compiled.sha256,
                });
                for _ in 0..self.copies_per_serial {
                    payload.extend_from_slice(&compiled.bytes);
                }
                ordinal += 1;
            }
        }
        Ok(RenderedBatch {
            request: self,
            first_ordinal: range.first_ordinal,
            serials,
            payload,
        })
    }
}

impl RenderedBatch {
    pub async fn persist(
        &self,
        tx: &mut PgConnection,
        job: Uuid,
        route: &JobRoute<'_>,
    ) -> Result<(), ApiError> {
        let req = &self.request;
        let inserted = sqlx::query(
            "INSERT INTO production_jobs
                (job_id, tenant_id, site_id, printer_id, counter_id, label_id, revision_number,
                 activation, first_ordinal, serial_count, copies_per_serial, queue_sequence)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
             ON CONFLICT (tenant_id, site_id, printer_id, queue_sequence) DO NOTHING",
        )
        .bind(job)
        .bind(route.tenant)
        .bind(route.site)
        .bind(route.printer)
        .bind(req.counter_id)
        .bind(req.publication.label_id)
        .bind(i64::try_from(req.publication.revision_number).map_err(|_| ApiError::Invalid)?)
        .bind(i64::try_from(req.publication.activation).map_err(|_| ApiError::Invalid)?)
        .bind(self.first_ordinal)
        .bind(self.serials.len() as i32)
        .bind(req.copies_per_serial as i32)
        .bind(req.queue_sequence)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() != 1 {
            return Err(ApiError::Conflict);
        }
        sqlx::query(
            "INSERT INTO production_records (job_id, record_number, record_id, original_data)
             SELECT $1, position::integer, record->>'record_id', record->'data'
             FROM jsonb_array_elements($2) WITH ORDINALITY AS input(record, position)",
        )
        .bind(job)
        .bind(Json(&req.records))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "WITH retained AS (
                INSERT INTO production_serials
                    (job_id, ordinal, record_number, serial, payload_offset, payload_length, payload_sha256)
                SELECT $1, ordinal, record_number, serial, payload_offset, payload_length, payload_sha256
                FROM jsonb_to_recordset($2) AS data(ordinal bigint, record_number integer, serial text,
                    payload_offset integer, payload_length integer, payload_sha256 text)
                RETURNING ordinal
             )
             INSERT INTO production_instances (id, job_id, ordinal, copy_number)
             SELECT gen_random_uuid(), $1, ordinal, copy_number
             FROM retained CROSS JOIN generate_series(1, $3::integer) AS copies(copy_number)",
        )
        .bind(job)
        .bind(Json(&self.serials))
        .bind(req.copies_per_serial as i32)
        .execute(tx)
        .await?;
        Ok(())
    }
}

#[derive(Serialize, sqlx::FromRow)]
pub(super) struct Instance {
    instance_id: Uuid,
    record_id: String,
    serial: String,
    copy_number: i32,
}

#[cfg(test)]
pub(super) fn openapi_instance(instance_id: Uuid) -> Instance {
    Instance {
        instance_id,
        record_id: "J01-0001".into(),
        serial: "0043".into(),
        copy_number: 1,
    }
}

pub(super) async fn instances(db: &sqlx::PgPool, job: Uuid) -> Result<Vec<Instance>, ApiError> {
    Ok(sqlx::query_as(
        "WITH selection AS (
            SELECT id FROM production_instances WHERE job_id = $1
            UNION ALL
            SELECT original_instance_id FROM historical_reprint_instances WHERE job_id = $1
         )
         SELECT i.id AS instance_id, r.record_id, s.serial, i.copy_number
         FROM selection JOIN production_instances i USING (id)
         JOIN production_serials s USING (job_id, ordinal)
         JOIN production_records r USING (job_id, record_number)
         ORDER BY s.ordinal, i.copy_number",
    )
    .bind(job)
    .fetch_all(db)
    .await?)
}
