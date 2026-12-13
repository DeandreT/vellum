use ir::Sha256Digest;
use release_policy::{Actor, Denial, HistoricalLabel, OriginalJob, Revision, Role};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    api::{ApiError, App, unavailable},
    storage::{MAX_CONTENT, Storage},
};

use super::{JobRoute, batch::MAX_INSTANCES};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReprintRequest {
    pub instance_ids: Vec<Uuid>,
    pub reason: String,
}

impl ReprintRequest {
    pub fn normalize(&mut self) -> Result<(), ApiError> {
        self.reason = self.reason.trim().to_owned();
        if self.instance_ids.is_empty()
            || self.instance_ids.len() > MAX_INSTANCES as usize
            || self.reason.is_empty()
            || self.reason.chars().count() > 1000
        {
            return Err(ApiError::Invalid);
        }
        // Input order never influences output. Persist canonical historical order.
        self.instance_ids.sort_unstable();
        if self.instance_ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(ApiError::Invalid);
        }
        Ok(())
    }
}

#[derive(sqlx::FromRow)]
pub(super) struct Original {
    tenant_id: Uuid,
    pub site_id: Uuid,
    pub printer_id: String,
    pub revision_id: Uuid,
    pub label_id: Uuid,
    content_sha256: String,
    content_length: i64,
}

impl Original {
    pub async fn load(
        tx: &mut PgConnection,
        tenant: Uuid,
        subject: Uuid,
        job: Uuid,
    ) -> Result<Self, ApiError> {
        sqlx::query_as(
            "SELECT j.tenant_id, j.site_id, j.printer_id, j.revision_id, p.label_id,
                    j.content_sha256, j.content_length
             FROM jobs j JOIN production_jobs p ON p.job_id = j.id
             JOIN site_operators o ON (o.tenant_id, o.site_id) = (j.tenant_id, j.site_id)
             WHERE j.id = $1 AND j.tenant_id = $2 AND o.subject = $3",
        )
        .bind(job)
        .bind(tenant)
        .bind(subject)
        .fetch_optional(tx)
        .await?
        .ok_or(ApiError::NotFound)
    }

    pub async fn render_selection(
        &self,
        app: &App,
        tx: &mut PgConnection,
        original_job: Uuid,
        subject: Uuid,
        request: &ReprintRequest,
        revision: &Revision,
    ) -> Result<Vec<u8>, ApiError> {
        let (receipt, finding): (String, Option<String>) = sqlx::query_as(
            "SELECT r.outcome, d.finding FROM attempts a JOIN receipts r ON r.attempt_id=a.id
             LEFT JOIN current_dispositions d ON d.attempt_id=a.id
             WHERE a.job_id=$1 AND a.tenant_id=$2 AND a.site_id=$3
               AND NOT EXISTS (SELECT FROM restore_job_holds WHERE job_id=a.job_id)",
        )
        .bind(original_job)
        .bind(self.tenant_id)
        .bind(self.site_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::Conflict)?;
        let outcome = crate::api::disposition::eligible_history(Some(&receipt), finding.as_deref())
            .ok_or(ApiError::Conflict)?;
        let selected: Vec<LabelSlice> = sqlx::query_as(
            "SELECT i.id, s.serial, s.payload_sha256,
                    s.payload_offset + (i.copy_number - 1) * s.payload_length AS payload_offset,
                    s.payload_length
             FROM production_instances i JOIN production_serials s USING (job_id, ordinal)
             WHERE i.job_id = $1 AND i.id = ANY($2)
             ORDER BY s.ordinal, i.copy_number",
        )
        .bind(original_job)
        .bind(&request.instance_ids)
        .fetch_all(&mut *tx)
        .await?;
        let labels = selected
            .iter()
            .map(LabelSlice::to_historical)
            .collect::<Result<Vec<_>, _>>()?;
        let decision = release_policy::authorize_reprint(
            OriginalJob {
                job_id: original_job,
                revision,
                outcome,
                reprint_permitted: true,
                labels: &labels,
            },
            Actor {
                id: subject,
                roles: &[Role::Reprint],
            },
            &request.instance_ids,
            &request.reason,
        )
        .map_err(|denial| match denial {
            Denial::ReprintSelection | Denial::Reason => ApiError::Invalid,
            Denial::Role => ApiError::Forbidden,
            _ => ApiError::Conflict,
        })?;
        let digest = read_digest(self.content_sha256.clone())?;
        let name = Storage::object_name(self.tenant_id, "payload", &digest);
        let bytes = app
            .storage
            .read(&name, &digest)
            .await
            .map_err(unavailable)?;
        if bytes.len() as i64 != self.content_length {
            return Err(ApiError::Unavailable);
        }
        let mut payload = Vec::new();
        for (label, slice) in decision.labels.into_iter().zip(selected) {
            let start = slice.payload_offset as usize;
            let end = start
                .checked_add(slice.payload_length as usize)
                .ok_or(ApiError::Unavailable)?;
            let bytes = bytes.get(start..end).ok_or(ApiError::Unavailable)?;
            if Sha256Digest::of(bytes) != label.payload_sha256
                || payload.len() + bytes.len() > MAX_CONTENT
            {
                return Err(ApiError::Unavailable);
            }
            payload.extend_from_slice(bytes);
        }
        Ok(payload)
    }
}

fn read_digest(value: String) -> Result<Sha256Digest, ApiError> {
    Sha256Digest::try_from(value).map_err(|_| ApiError::Unavailable)
}

#[derive(sqlx::FromRow)]
struct LabelSlice {
    id: Uuid,
    serial: String,
    payload_sha256: String,
    payload_offset: i32,
    payload_length: i32,
}

impl LabelSlice {
    fn to_historical(&self) -> Result<HistoricalLabel, ApiError> {
        Ok(HistoricalLabel {
            instance_id: self.id,
            serial: Some(self.serial.clone()),
            payload_sha256: read_digest(self.payload_sha256.clone())?,
        })
    }
}

pub(super) async fn persist(
    tx: &mut PgConnection,
    job_id: Uuid,
    original_job: Uuid,
    route: &JobRoute<'_>,
    request: ReprintRequest,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO historical_reprints (job_id, original_job_id, tenant_id, site_id, printer_id, reason)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(job_id)
    .bind(original_job)
    .bind(route.tenant)
    .bind(route.site)
    .bind(route.printer)
    .bind(request.reason)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO historical_reprint_instances (job_id, original_job_id, original_instance_id)
         SELECT $1, $2, original_instance_id FROM unnest($3::uuid[]) AS chosen(original_instance_id)",
    )
    .bind(job_id)
    .bind(original_job)
    .bind(request.instance_ids)
    .execute(tx)
    .await?;
    Ok(())
}
