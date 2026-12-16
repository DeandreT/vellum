use std::path::PathBuf;

pub mod browser_identity;
pub(crate) mod disposition;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use formats::{CompileOptions, OutputFormat, compile};
use ir::{Record, RevisionPackage, Sha256Digest};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use crate::{
    administration, agent, analysis,
    auth::{Auth, Principal, Scope},
    offline,
    production::{self, Batch, JobRoute, SerialRange},
    release,
    storage::{MAX_CONTENT, Storage},
};

#[cfg(test)]
mod openapi;

#[derive(Clone)]
pub struct App {
    pub db: PgPool,
    pub storage: Storage,
    pub auth: Auth,
    pub claim_epoch: Option<Uuid>,
}

#[derive(Clone, Copy)]
pub enum Surface {
    Local,
    Api,
    Agent,
}

pub fn router(app: App, surface: Surface, studio: Option<PathBuf>) -> Router {
    let mut router = Router::new().route("/healthz", get(|| async { StatusCode::NO_CONTENT }));
    if matches!(surface, Surface::Local | Surface::Api) {
        router = router
            .route("/v1/tenants/{tenant}/revisions", post(publish))
            .route("/v1/tenants/{tenant}/jobs", post(submit))
            .route("/v1/tenants/{tenant}/jobs/{job}", get(job_status))
            .merge(administration::routes())
            .merge(analysis::routes())
            .merge(offline::operator_routes())
            .route(
                "/v1/tenants/{tenant}/jobs/{job}/attempts/{attempt_id}/dispositions",
                post(disposition::record),
            )
            .merge(release::routes())
            .merge(production::routes());
    }
    if matches!(surface, Surface::Local | Surface::Agent) {
        router = router.merge(agent::routes()).merge(offline::agent_routes());
    }
    let router = router
        .layer(DefaultBodyLimit::max(MAX_CONTENT))
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            },
        ))
        .with_state(app);
    match studio {
        Some(directory) => router.fallback_service(tower_http::services::ServeDir::new(directory)),
        None => router,
    }
}

#[derive(Debug)]
pub enum ApiError {
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    StalePublication,
    LookupExpired,
    IdempotencyConflict,
    SignedApprovalRequired,
    InvalidApproval,
    Invalid,
    BadInput,
    TooLarge,
    MediaType,
    ReviewBusy,
    Unavailable,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = match self {
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthenticated"),
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            Self::Conflict => (StatusCode::CONFLICT, "conflict"),
            Self::StalePublication => (StatusCode::CONFLICT, "stale_publication"),
            Self::LookupExpired => (StatusCode::GONE, "lookup_expired"),
            Self::IdempotencyConflict => (StatusCode::CONFLICT, "idempotency_conflict"),
            Self::SignedApprovalRequired => (StatusCode::CONFLICT, "signed_approval_required"),
            Self::InvalidApproval => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_signed_approval"),
            Self::Invalid => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
            Self::BadInput => (StatusCode::BAD_REQUEST, "invalid_request"),
            Self::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "invalid_request"),
            Self::MediaType => (StatusCode::UNSUPPORTED_MEDIA_TYPE, "invalid_request"),
            Self::ReviewBusy => (StatusCode::TOO_MANY_REQUESTS, "review_busy"),
            Self::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
        };
        let mut response = (status, Json(serde_json::json!({ "error": code }))).into_response();
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        } else if status == StatusCode::TOO_MANY_REQUESTS {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        }
        response
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(
            code = error
                .as_database_error()
                .and_then(|error| error.code())
                .as_deref(),
            event = "database_operation_failed"
        );
        Self::Unavailable
    }
}

pub fn unavailable(_: anyhow::Error) -> ApiError {
    tracing::error!(event = "service_dependency_failed");
    ApiError::Unavailable
}

pub fn idempotency(headers: &HeaderMap) -> Result<Uuid, ApiError> {
    headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .filter(|id| {
            id.get_version() == Some(uuid::Version::Random)
                || id.get_version() == Some(uuid::Version::Sha1)
        })
        .ok_or(ApiError::Invalid)
}

pub async fn audit(
    tx: &mut PgConnection,
    tenant: Uuid,
    site: Option<Uuid>,
    subject: Uuid,
    action: &str,
    object_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO audit (tenant_id, site_id, subject, action, object_id) VALUES ($1, $2, $3, $4, $5)")
        .bind(tenant)
        .bind(site)
        .bind(subject)
        .bind(action)
        .bind(object_id)
        .execute(tx)
        .await?;
    Ok(())
}

pub(crate) async fn human(
    app: &App,
    headers: &HeaderMap,
    tenant: Uuid,
    scope: Scope,
) -> Result<Uuid, ApiError> {
    let Some(Principal::Human { subject }) = app
        .auth
        .authenticate(headers, scope, &app.db)
        .await
        .map_err(unavailable)?
    else {
        return Err(ApiError::Unauthorized);
    };
    let role = match scope {
        Scope::Publish => "publish",
        Scope::Operate => "operate",
        Scope::Analyze => "analyze",
        Scope::Agent | Scope::ManageIdentity | Scope::ExportAudit => {
            return Err(ApiError::Forbidden);
        }
    };
    let member: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM memberships WHERE tenant_id = $1 AND subject = $2 AND role = $3)",
    )
    .bind(tenant)
    .bind(subject)
    .bind(role)
    .fetch_one(&app.db)
    .await?;
    if !member {
        return Err(ApiError::Forbidden);
    }
    Ok(subject)
}

#[derive(Serialize)]
struct Published {
    revision_id: Uuid,
    sha256: Sha256Digest,
}

async fn publish(
    State(app): State<App>,
    Path(tenant): Path<Uuid>,
    headers: HeaderMap,
    Json(package): Json<RevisionPackage>,
) -> Result<(StatusCode, Json<Published>), ApiError> {
    let subject = human(&app, &headers, tenant, Scope::Publish).await?;
    let mut tx = app.db.begin().await?;
    if release::controlled(&mut tx, tenant).await? {
        return Err(ApiError::Forbidden);
    }
    let sha256 = pin_revision(&app, tenant, &package).await?;
    let (revision_id, created) = retain_revision(&mut tx, tenant, subject, &sha256).await?;
    let status = if created {
        audit(
            &mut tx,
            tenant,
            None,
            subject,
            "revision_published",
            revision_id,
        )
        .await?;
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    tx.commit().await?;
    tracing::info!(event = "revision_published", %revision_id);
    Ok((
        status,
        Json(Published {
            revision_id,
            sha256,
        }),
    ))
}

pub(crate) async fn pin_revision(
    app: &App,
    tenant: Uuid,
    package: &RevisionPackage,
) -> Result<Sha256Digest, ApiError> {
    verify_portable(package)?;
    let bytes = serde_json::to_vec(package).map_err(|_| ApiError::Invalid)?;
    if bytes.len() > MAX_CONTENT {
        return Err(ApiError::Invalid);
    }
    let sha256 = Sha256Digest::of(&bytes);
    let name = Storage::object_name(tenant, "revision", &sha256);
    app.storage
        .pin(&name, &sha256, bytes.into())
        .await
        .map_err(unavailable)?;
    Ok(sha256)
}

// Local authoring copies may depend on workstation-only resources. Both
// publication and release candidates must be reproducible by the service.
fn verify_portable(package: &RevisionPackage) -> Result<(), ApiError> {
    let template = package.verify().map_err(|_| ApiError::Invalid)?;
    if template
        .fonts
        .values()
        .any(|asset| asset.linked_identity().is_some())
    {
        return Err(ApiError::Invalid);
    }
    Ok(())
}

pub(crate) async fn retain_revision(
    tx: &mut PgConnection,
    tenant: Uuid,
    subject: Uuid,
    sha256: &Sha256Digest,
) -> Result<(Uuid, bool), ApiError> {
    let revision_id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO revisions (tenant_id, id, sha256, published_by) VALUES ($1, $2, $3, $4)
         ON CONFLICT (tenant_id, sha256) DO NOTHING RETURNING id",
    )
    .bind(tenant)
    .bind(Uuid::new_v4())
    .bind(sha256.as_str())
    .bind(subject)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(match revision_id {
        Some(revision_id) => (revision_id, true),
        None => {
            let id =
                sqlx::query_scalar("SELECT id FROM revisions WHERE tenant_id = $1 AND sha256 = $2")
                    .bind(tenant)
                    .bind(sha256.as_str())
                    .fetch_one(&mut *tx)
                    .await?;
            (id, false)
        }
    })
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Submit {
    revision_id: Uuid,
    site_id: Uuid,
    printer_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Record>,
    #[serde(skip_serializing_if = "Option::is_none")]
    production: Option<Batch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lookup_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publication_proof: Option<release::PublicationProof>,
}

#[derive(Serialize)]
pub(crate) struct Submitted {
    pub job_id: Uuid,
}

async fn submit(
    State(app): State<App>,
    Path(tenant): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<Submit>,
) -> Result<(StatusCode, Json<Submitted>), ApiError> {
    let subject = human(&app, &headers, tenant, Scope::Operate).await?;
    let key = idempotency(&headers)?;
    if request.production.is_some()
        && (request.data.is_some()
            || request.lookup_id.is_some()
            || request.publication_proof.is_some())
    {
        return Err(ApiError::Invalid);
    }
    let request_sha =
        Sha256Digest::of(&serde_json::to_vec(&request).map_err(|_| ApiError::Invalid)?);
    let Submit {
        revision_id,
        site_id,
        printer_id,
        data,
        production,
        lookup_id,
        publication_proof,
    } = request;
    let route = JobRoute {
        tenant,
        site: site_id,
        printer: &printer_id,
    };
    let admission = JobAdmission {
        route,
        revision_id,
        actor: subject,
        key,
        request_sha: &request_sha,
    };
    let mut tx = app.db.begin().await?;
    let existing = admission.replay(&mut tx).await.map_err(|error| {
        if lookup_id.is_some() && matches!(error, ApiError::Conflict) {
            ApiError::IdempotencyConflict
        } else {
            error
        }
    })?;
    if let Some(job_id) = existing {
        tx.commit().await?;
        return Ok((StatusCode::OK, Json(Submitted { job_id })));
    }
    check_accepting(&mut tx).await?;
    let governed = release::controlled(&mut tx, tenant).await?;
    // Resolve only after the replay gate: the original lookup may already
    // have expired or its candidate may have been consumed by this very job.
    enum Input {
        Single(Record, Option<String>),
        Production(Batch, Option<(i64, String)>),
    }
    let input = match (governed, production, data, lookup_id, publication_proof) {
        (true, Some(batch), None, None, None) => Input::Production(batch, None),
        (false, None, Some(data), None, None) => Input::Single(data, None),
        (true, None, None, Some(id), Some(proof)) => {
            let request = release::lookup::ScopedLookup {
                tenant,
                site: site_id,
                operator: subject,
                printer: &printer_id,
                id,
                revision: revision_id,
                proof: &proof,
            };
            let snapshot = release::lookup::resolve(&mut tx, request).await?;
            match (snapshot.counter_id, snapshot.candidate_ordinal) {
                (Some(counter), Some(ordinal)) => Input::Production(
                    Batch::from_lookup(counter, proof, id, snapshot.data),
                    Some((ordinal, snapshot.content_sha256)),
                ),
                (None, None) => Input::Single(snapshot.data, Some(snapshot.content_sha256)),
                _ => return Err(ApiError::Unavailable),
            }
        }
        (true, ..) => return Err(ApiError::StalePublication),
        _ => return Err(ApiError::Invalid),
    };
    let job_id = match input {
        Input::Production(batch, candidate) => {
            let serial_count = batch.serial_count()?;
            if candidate.is_none() {
                release::check_current(&mut tx, tenant, revision_id, &batch.publication).await?;
            }
            batch.check_queue(&mut tx, &admission.route).await?;
            let template = load_template(&app, tenant, &batch.publication.package_sha256).await?;
            let range = SerialRange::reserve(
                &mut tx,
                tenant,
                batch.counter_id,
                batch.publication.label_id,
                serial_count,
                &template,
            )
            .await
            .map_err(|error| match error {
                ApiError::Conflict if candidate.is_some() => ApiError::StalePublication,
                other => other,
            })?;
            // The allocator serializes competing claims. A different ordinal is
            // stale even if the two labels happen to compile to identical bytes.
            if candidate
                .as_ref()
                .is_some_and(|(ordinal, _)| *ordinal != range.first_ordinal)
            {
                return Err(ApiError::StalePublication);
            }
            let mut rendered = tokio::task::spawn_blocking(move || batch.render(&template, range))
                .await
                .map_err(|_| ApiError::Unavailable)??;
            let payload = std::mem::take(&mut rendered.payload);
            if candidate.is_some_and(|(_, hash)| hash != Sha256Digest::of(&payload).as_str()) {
                return Err(ApiError::StalePublication);
            }
            let job_id = admission
                .pin(&app, &mut tx, payload, "job_submitted")
                .await?;
            rendered.persist(&mut tx, job_id, &admission.route).await?;
            job_id
        }
        Input::Single(data, expected_hash) => {
            let revision_sha: String =
                sqlx::query_scalar("SELECT sha256 FROM revisions WHERE tenant_id = $1 AND id = $2")
                    .bind(tenant)
                    .bind(revision_id)
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or(ApiError::NotFound)?;
            let revision_sha =
                Sha256Digest::try_from(revision_sha).map_err(|_| ApiError::Unavailable)?;
            let template = carton_template(&app, tenant, &revision_sha).await?;
            let compiled = tokio::task::spawn_blocking(move || {
                compile(
                    &template,
                    &data,
                    OutputFormat::Zpl,
                    CompileOptions::default(),
                )
            })
            .await
            .map_err(|_| ApiError::Unavailable)?
            .map_err(|_| ApiError::Invalid)?;
            if expected_hash
                .as_deref()
                .is_some_and(|hash| hash != compiled.sha256.as_str())
            {
                return Err(ApiError::StalePublication);
            }
            admission
                .pin(&app, &mut tx, compiled.bytes, "job_submitted")
                .await?
        }
    };
    tx.commit().await?;
    tracing::info!(event = "job_submitted", %job_id);
    Ok((StatusCode::CREATED, Json(Submitted { job_id })))
}

pub(crate) async fn authorize_route<'e>(
    db: impl PgExecutor<'e>,
    route: &JobRoute<'_>,
    subject: Uuid,
) -> Result<(), ApiError> {
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM site_operators o JOIN printers p USING (tenant_id, site_id)
            JOIN memberships m ON (m.tenant_id, m.subject, m.role) = (o.tenant_id, o.subject, 'operate')
            WHERE o.tenant_id = $1 AND o.site_id = $2 AND o.subject = $3 AND p.id = $4
         )",
    )
    .bind(route.tenant)
    .bind(route.site)
    .bind(subject)
    .bind(route.printer)
    .fetch_one(db)
    .await?;
    if !allowed {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

pub(crate) struct JobAdmission<'a> {
    pub route: JobRoute<'a>,
    pub actor: Uuid,
    pub key: Uuid,
    pub request_sha: &'a Sha256Digest,
    pub revision_id: Uuid,
}

/// Replays can acknowledge a committed job during a restore. New requests
/// wait on the restore fence before reserving serials or pinning output.
pub(crate) async fn check_accepting(tx: &mut PgConnection) -> Result<(), ApiError> {
    sqlx::query("SELECT pg_advisory_xact_lock_shared(48173905)")
        .execute(&mut *tx)
        .await?;
    let accepting: Option<bool> =
        sqlx::query_scalar("SELECT NOT restoring FROM print_grants WHERE singleton")
            .fetch_optional(tx)
            .await?;
    if accepting != Some(true) {
        return Err(ApiError::Unavailable);
    }
    Ok(())
}

async fn lock_request(
    tx: &mut PgConnection,
    tenant: Uuid,
    actor: Uuid,
    key: Uuid,
) -> Result<(), ApiError> {
    // Serialize concurrent replays before rendering. The unique constraint
    // protects the durable key; a collision only serializes unrelated work.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{tenant}/{actor}/{key}"))
        .execute(&mut *tx)
        .await?;
    // Keep the request lock before the restore and route-assignment fence.
    sqlx::query("SELECT pg_advisory_xact_lock_shared(48173905)")
        .execute(&mut *tx)
        .await?;
    Ok(())
}

impl JobAdmission<'_> {
    pub async fn replay(&self, tx: &mut PgConnection) -> Result<Option<Uuid>, ApiError> {
        lock_request(tx, self.route.tenant, self.actor, self.key).await?;
        authorize_route(&mut *tx, &self.route, self.actor).await?;
        let existing: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT id, request_sha256 FROM jobs WHERE tenant_id = $1 AND requested_by = $2 AND request_key = $3",
        )
        .bind(self.route.tenant)
        .bind(self.actor)
        .bind(self.key)
        .fetch_optional(tx)
        .await?;
        match existing {
            Some((job_id, hash)) if hash == self.request_sha.as_str() => Ok(Some(job_id)),
            Some(_) => Err(ApiError::Conflict),
            None => Ok(None),
        }
    }

    pub async fn pin(
        &self,
        app: &App,
        tx: &mut PgConnection,
        payload: Vec<u8>,
        action: &str,
    ) -> Result<Uuid, ApiError> {
        let job_id = self.pin_without_outbox(app, tx, payload, action).await?;
        sqlx::query("INSERT INTO outbox (job_id) VALUES ($1)")
            .bind(job_id)
            .execute(tx)
            .await?;
        Ok(job_id)
    }

    pub async fn pin_without_outbox(
        &self,
        app: &App,
        tx: &mut PgConnection,
        payload: Vec<u8>,
        action: &str,
    ) -> Result<Uuid, ApiError> {
        let content_length = payload.len() as i64;
        if payload.is_empty() || payload.len() > MAX_CONTENT {
            return Err(ApiError::Invalid);
        }
        let digest = Sha256Digest::of(&payload);
        let name = Storage::object_name(self.route.tenant, "payload", &digest);
        app.storage
            .pin(&name, &digest, payload.into())
            .await
            .map_err(unavailable)?;
        let job_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO jobs (id, tenant_id, site_id, printer_id, revision_id, requested_by, request_key,
                              request_sha256, content_sha256, content_length)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(job_id)
        .bind(self.route.tenant)
        .bind(self.route.site)
        .bind(self.route.printer)
        .bind(self.revision_id)
        .bind(self.actor)
        .bind(self.key)
        .bind(self.request_sha.as_str())
        .bind(digest.as_str())
        .bind(content_length)
        .execute(&mut *tx)
        .await?;
        audit(
            tx,
            self.route.tenant,
            Some(self.route.site),
            self.actor,
            action,
            job_id,
        )
        .await?;
        Ok(job_id)
    }
}

pub(crate) async fn authorized_job_site(
    db: &PgPool,
    tenant: Uuid,
    subject: Uuid,
    job: Uuid,
) -> Result<Uuid, ApiError> {
    sqlx::query_scalar(
        "SELECT j.site_id FROM jobs j JOIN site_operators o USING (tenant_id, site_id)
         WHERE j.id = $1 AND j.tenant_id = $2 AND o.subject = $3",
    )
    .bind(job)
    .bind(tenant)
    .bind(subject)
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)
}

pub(crate) async fn carton_template(
    app: &App,
    tenant: Uuid,
    digest: &Sha256Digest,
) -> Result<ir::Template, ApiError> {
    let name = Storage::object_name(tenant, "revision", digest);
    let package = app.storage.read(&name, digest).await.map_err(unavailable)?;
    let template = serde_json::from_slice::<RevisionPackage>(&package)
        .map_err(|_| ApiError::Unavailable)?
        .verify()
        .map_err(|_| ApiError::Unavailable)?;
    let (width, height) = template.stock.page_size();
    if (width.mm(), height.mm()) != (101.6, 152.4) {
        return Err(ApiError::Invalid);
    }
    Ok(template)
}

pub(crate) use carton_template as load_template;

#[derive(Serialize, sqlx::FromRow)]
struct JobStatus {
    attempt_id: Option<Uuid>,
    agent_outcome: Option<String>,
    #[sqlx(json(nullable))]
    disposition: Option<disposition::Finding>,
    can_record_disposition: bool,
    reprint_eligible: bool,
    can_reprint: bool,
    job_id: Uuid,
    revision_id: Uuid,
    site_id: Uuid,
    printer_id: String,
    content_sha256: String,
    content_length: i64,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    original_job_id: Option<Uuid>,
}

async fn job_status(
    State(app): State<App>,
    Path((tenant, job)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Json<JobStatus>, ApiError> {
    let subject = human(&app, &headers, tenant, Scope::Operate).await?;
    let mut status: JobStatus = sqlx::query_as(
        "SELECT a.id AS attempt_id, r.outcome AS agent_outcome,
             CASE WHEN d.id IS NOT NULL THEN jsonb_build_object(
                 'id', d.id, 'actor_id', d.actor_id, 'recorded_at', d.recorded_at,
                 'finding', d.finding, 'evidence_ref', d.evidence_ref) END AS disposition,
             safe.accepting AND outbox.job_id IS NOT NULL AND h.job_id IS NULL
                 AND r.outcome IS NOT DISTINCT FROM 'uncertain'
                 AND (d.id IS NULL OR d.finding = 'unresolved') AS can_record_disposition,
             safe.accepting AND EXISTS (
                 SELECT FROM retained_publications rp
                 JOIN release_versions v USING (tenant_id,label_id,number)
                 JOIN release_labels l ON (l.tenant_id,l.id) = (v.tenant_id,v.label_id)
                 WHERE v.tenant_id=j.tenant_id AND v.label_id=p.label_id AND v.revision_id=j.revision_id
                   AND l.retain_history AND l.allow_reprint
             ) AS reprint_eligible,
             EXISTS (SELECT FROM release_roles rr WHERE rr.tenant_id=j.tenant_id
                 AND rr.label_id=p.label_id AND rr.subject=$3 AND rr.role='reprint') AS can_reprint,
             j.id AS job_id, j.revision_id, j.site_id, j.printer_id, j.content_sha256, j.content_length,
             h.original_job_id,
            CASE WHEN r.outcome IS NOT NULL THEN r.outcome
                 WHEN a.id IS NOT NULL OR EXISTS
                      (SELECT 1 FROM restore_job_holds WHERE job_id = j.id) THEN 'held'
                 WHEN j.ready_at IS NOT NULL THEN 'ready'
                 WHEN outbox.failed_at IS NOT NULL THEN 'queue_failed'
                 ELSE 'pending' END AS state
          FROM jobs j JOIN site_operators o USING (tenant_id, site_id)
          LEFT JOIN outbox ON outbox.job_id = j.id
         LEFT JOIN attempts a ON a.job_id = j.id LEFT JOIN receipts r ON r.attempt_id = a.id
         LEFT JOIN historical_reprints h ON h.job_id = j.id
         LEFT JOIN production_jobs p ON p.job_id = j.id
         LEFT JOIN current_dispositions d ON d.attempt_id = a.id
         CROSS JOIN LATERAL (SELECT EXISTS (SELECT FROM print_grants WHERE singleton AND NOT restoring)
             AND NOT EXISTS (SELECT FROM restore_job_holds WHERE job_id=j.id) AS accepting) safe
          WHERE j.id = $1 AND j.tenant_id = $2 AND o.subject = $3
            AND (outbox.job_id IS NOT NULL OR EXISTS
                 (SELECT 1 FROM offline_print_grants g WHERE g.job_id = j.id))",
    )
    .bind(job)
    .bind(tenant)
    .bind(subject)
    .fetch_optional(&app.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    status.reprint_eligible &= disposition::eligible_history(
        status.agent_outcome.as_deref(),
        status.disposition.as_ref().map(|d| d.finding.as_str()),
    )
    .is_some();
    status.can_reprint &= status.reprint_eligible;
    Ok(Json(status))
}

#[cfg(test)]
mod tests {
    use super::Submit;

    #[test]
    fn local_face_references_are_not_publishable() {
        let mut template =
            ir::Template::from_json(include_bytes!("../../examples/carton-4x6.vellum")).unwrap();
        let package = ir::RevisionPackage::new(&template).unwrap();
        assert!(super::verify_portable(&package).is_ok());
        let bytes = b"local only".to_vec();
        let id = ir::FontIdentity {
            family: "Local".into(),
            weight: 400,
            italic: false,
            sha256: ir::Sha256Digest::of(&bytes),
        };
        template.schema_version = ir::TYPOGRAPHY_SCHEMA_VERSION;
        template.fonts.insert(
            id.sha256.clone(),
            ir::EmbeddedFont::linked(id, true, bytes).unwrap(),
        );
        let package = ir::RevisionPackage::new(&template).unwrap();
        assert!(super::verify_portable(&package).is_err());
    }

    #[test]
    fn original_carton_request_keeps_its_canonical_idempotency_bytes() {
        let original = r#"{"revision_id":"50000000-0000-4000-8000-000000000001","site_id":"20000000-0000-4000-8000-000000000001","printer_id":"carton-capture","data":{"sscc":{"type":"text","value":"000123456789012343"}}}"#;
        let request = serde_json::from_str::<Submit>(original).unwrap();
        assert_eq!(serde_json::to_string(&request).unwrap(), original);
    }
}
