mod batch;
mod counter;
mod reprint;

pub(crate) use batch::Batch;
pub(crate) use counter::SerialRange;

#[cfg(test)]
pub(crate) fn openapi_samples(samples: &mut serde_json::Value, reprint: Submitted) {
    use serde_json::{from_value, json};
    let seed = json!({
        "label_id": Uuid::from_u128(4),
        "serial_field": "serial", "digits": 4, "first_value": 1, "last_value": 9999,
        "handoff": {"source_name": "F07", "source_sha256": Sha256Digest::of(b"F07"), "verified_next": "0043"}
    });
    let _: CounterSeed = from_value(seed.clone()).unwrap();
    let seeded = Seeded {
        counter_id: Uuid::from_u128(7),
    };
    samples["seedCounter"] = json!({"request": seed, "200": seeded, "201": seeded});
    let id = Uuid::from_u128(8);
    samples["jobInstances"] = json!({"200": [batch::openapi_instance(id)]});
    let mut selection: ReprintRequest =
        from_value(json!({"instance_ids": [id], "reason": " Verified " })).unwrap();
    selection.normalize().unwrap();
    assert_eq!(selection.reason, "Verified");
    samples["reprintJob"] = json!({"request": selection, "200": reprint, "201": reprint});
}

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use ir::Sha256Digest;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    api::{self, ApiError, App, JobAdmission, Submitted},
    auth::Scope,
    release,
};

use self::{
    batch::Instance,
    counter::{CounterSeed, Seeded},
    reprint::ReprintRequest,
};

pub(crate) struct JobRoute<'a> {
    pub tenant: Uuid,
    pub site: Uuid,
    pub printer: &'a str,
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/v1/tenants/{tenant}/counters/{counter}", put(seed_counter))
        .route(
            "/v1/tenants/{tenant}/jobs/{job}/instances",
            get(job_instances),
        )
        .route(
            "/v1/tenants/{tenant}/jobs/{job}/reprints",
            post(reprint_job),
        )
}

async fn seed_counter(
    State(app): State<App>,
    Path((tenant, counter)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(seed): Json<CounterSeed>,
) -> Result<(StatusCode, Json<Seeded>), ApiError> {
    let actor = api::human(&app, &headers, tenant, Scope::Publish).await?;
    let mut tx = app.db.begin().await?;
    release::lock_label(&mut tx, tenant, seed.label_id).await?;
    require_label_role(&mut tx, tenant, seed.label_id, actor, "publisher").await?;
    let created = seed.seed(&mut tx, tenant, counter, actor).await?;
    if created {
        api::audit(
            &mut tx,
            tenant,
            None,
            actor,
            "serial_counter_imported",
            counter,
        )
        .await?;
    }
    tx.commit().await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(Seeded {
            counter_id: counter,
        }),
    ))
}

async fn job_instances(
    State(app): State<App>,
    Path((tenant, job)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Json<Vec<Instance>>, ApiError> {
    let actor = api::human(&app, &headers, tenant, Scope::Operate).await?;
    api::authorized_job_site(&app.db, tenant, actor, job).await?;
    Ok(Json(batch::instances(&app.db, job).await?))
}

async fn reprint_job(
    State(app): State<App>,
    Path((tenant, original_job)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(mut request): Json<ReprintRequest>,
) -> Result<(StatusCode, Json<Submitted>), ApiError> {
    let actor = api::human(&app, &headers, tenant, Scope::Operate).await?;
    let key = api::idempotency(&headers)?;
    request.normalize()?;
    let request_sha = Sha256Digest::of(
        &serde_json::to_vec(&("historical_reprint", original_job, &request))
            .map_err(|_| ApiError::Invalid)?,
    );
    let mut tx = app.db.begin().await?;
    let original = reprint::Original::load(&mut tx, tenant, actor, original_job).await?;
    let route = JobRoute {
        tenant,
        site: original.site_id,
        printer: &original.printer_id,
    };
    let admission = JobAdmission {
        route,
        actor,
        key,
        request_sha: &request_sha,
        revision_id: original.revision_id,
    };
    let replay = admission.replay(&mut tx).await?;
    require_label_role(&mut tx, tenant, original.label_id, actor, "reprint").await?;
    if let Some(job_id) = replay {
        tx.commit().await?;
        return Ok((StatusCode::OK, Json(Submitted { job_id })));
    }
    api::check_accepting(&mut tx).await?;
    let retained =
        release::check_retained(&mut tx, tenant, original.label_id, original.revision_id)
            .await
            .map_err(|error| match error {
                ApiError::NotFound => ApiError::Conflict,
                error => error,
            })?;
    let payload = original
        .render_selection(&app, &mut tx, original_job, actor, &request, &retained)
        .await?;
    let job_id = admission
        .pin(&app, &mut tx, payload, "historical_reprint_submitted")
        .await?;
    reprint::persist(&mut tx, job_id, original_job, &admission.route, request).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(Submitted { job_id })))
}

async fn require_label_role(
    tx: &mut PgConnection,
    tenant: Uuid,
    label: Uuid,
    actor: Uuid,
    role: &str,
) -> Result<(), ApiError> {
    let permitted: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM release_roles
         WHERE tenant_id = $1 AND label_id = $2 AND subject = $3 AND role = $4)",
    )
    .bind(tenant)
    .bind(label)
    .bind(actor)
    .bind(role)
    .fetch_one(tx)
    .await?;
    if !permitted {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

pub(crate) async fn advance_queue(tx: &mut PgConnection, attempt: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE production_queues q SET next_sequence = q.next_sequence + 1
         FROM production_jobs j JOIN attempts a ON a.job_id = j.job_id
         WHERE a.id = $1 AND (q.tenant_id, q.site_id, q.printer_id) = (j.tenant_id, j.site_id, j.printer_id)
           AND q.next_sequence = j.queue_sequence",
    )
    .bind(attempt)
    .execute(tx)
    .await?;
    Ok(())
}
