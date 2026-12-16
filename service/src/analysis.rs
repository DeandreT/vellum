//! Synchronous private reviews. No jobs, operator lookups or storage writes.
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::Bytes,
    extract::{FromRequest, Path, Request, State, rejection::PathRejection},
    http::header,
    response::{IntoResponse, Response},
    routing::post,
};
use label_review::{
    InspectRequest, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, PreviewRequest, REVIEW_DEADLINE_SECS,
    ReviewContext, ReviewError, Source, VerifyRequest, inspect_label_with, preview_label_with,
    verify_label_with,
};
use tokio::{task::spawn_blocking, time::Instant};
use uuid::Uuid;

use crate::{
    api::{ApiError, App, human, unavailable},
    auth::{Principal, Scope},
    release::review::{Package, Snapshot},
    storage::MAX_CONTENT,
};

#[cfg(test)]
pub(crate) mod tests;

// The router's DefaultBodyLimit also applies to streamed bodies without a length.
const _: () = assert!(MAX_CONTENT == MAX_REQUEST_BYTES);

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/v1/tenants/{tenant}/label-inspections",
            post(inspect_label),
        )
        .route("/v1/tenants/{tenant}/label-previews", post(preview_label))
        .route(
            "/v1/tenants/{tenant}/label-verifications",
            post(verify_label),
        )
}

type Tenant = Result<Path<Uuid>, PathRejection>;

async fn inspect_label(State(app): State<App>, tenant: Tenant, request: Request) -> Response {
    serve(app, tenant, request, "inspectLabel", |bytes| {
        serde_json::from_slice(bytes).map(Review::Inspect)
    })
    .await
}

async fn preview_label(State(app): State<App>, tenant: Tenant, request: Request) -> Response {
    serve(app, tenant, request, "previewLabel", |bytes| {
        serde_json::from_slice(bytes).map(Review::Preview)
    })
    .await
}

async fn verify_label(State(app): State<App>, tenant: Tenant, request: Request) -> Response {
    serve(app, tenant, request, "verifyLabel", |bytes| {
        serde_json::from_slice(bytes).map(Review::Verify)
    })
    .await
}

enum Review {
    Inspect(InspectRequest),
    Preview(PreviewRequest),
    Verify(VerifyRequest),
}

type Decode = fn(&[u8]) -> serde_json::Result<Review>;

impl Review {
    fn source(&self) -> &Source {
        match self {
            Self::Inspect(request) => &request.source,
            Self::Preview(request) => &request.source,
            Self::Verify(request) => &request.source,
        }
    }

    // Fail an invalid suite or target before resolving any remote reference.
    // Inline requests are validated by the same host entry points below.
    fn validate_reference(&self) -> Result<(), ReviewError> {
        if self.source().stored_version().is_some() {
            match self {
                Self::Inspect(request) => request.validate()?,
                Self::Preview(request) => request.validate()?,
                Self::Verify(request) => request.validate()?,
            }
        }
        Ok(())
    }

    fn run(self, package: Option<Package>, permit: Permit) -> Result<Vec<u8>, ApiError> {
        permit.checkpoint()?;
        let snapshot = package.map(Package::reopen).transpose()?;
        let cancelled = || permit.cancelled();
        let context = ReviewContext::new(snapshot.as_ref(), &cancelled);
        // Each engine entry checks the encoded report size before we buffer it.
        let bytes = match self {
            Self::Inspect(request) => serde_json::to_vec(&inspect_label_with(&request, &context)?),
            Self::Preview(request) => serde_json::to_vec(&preview_label_with(&request, &context)?),
            Self::Verify(request) => serde_json::to_vec(&verify_label_with(&request, &context)?),
        }
        .map_err(|_| ApiError::Unavailable)?;
        permit.checkpoint()?;
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(ApiError::Invalid);
        }
        Ok(bytes)
    }
}

impl From<ReviewError> for ApiError {
    fn from(error: ReviewError) -> Self {
        match error {
            ReviewError::InvalidRequest(_) | ReviewError::LimitExceeded(_) => Self::Invalid,
            ReviewError::VersionMismatch => Self::Conflict,
            ReviewError::InvalidSnapshot
            | ReviewError::StoredVersionRequired
            | ReviewError::Cancelled
            | ReviewError::Serialization => Self::Unavailable,
        }
    }
}

async fn serve(
    app: App,
    tenant: Tenant,
    request: Request,
    operation: &'static str,
    decode: Decode,
) -> Response {
    let start = Instant::now();
    let deadline = start + Duration::from_secs(REVIEW_DEADLINE_SECS);
    let review = execute(&app, tenant, request, decode, deadline);
    let result = tokio::time::timeout_at(deadline, review)
        .await
        .unwrap_or(Err(ApiError::Unavailable));
    let size = result.as_ref().map_or(0, Vec::len);
    let response = match result {
        Ok(bytes) => ([(header::CONTENT_TYPE, "application/json")], bytes).into_response(),
        Err(error) => error.into_response(),
    };
    tracing::info!(
        event = "label_review",
        operation,
        status = response.status().as_u16(),
        elapsed_ms = start.elapsed().as_millis() as u64,
        report_bytes = size,
    );
    response
}

async fn execute(
    app: &App,
    tenant: Tenant,
    request: Request,
    decode: Decode,
    deadline: Instant,
) -> Result<Vec<u8>, ApiError> {
    let Path(tenant) = tenant.map_err(|_| ApiError::BadInput)?;
    let headers = request.headers().clone();
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"));
    if !json {
        return Err(ApiError::MediaType);
    }
    // Reject anonymous and machine callers before they can occupy a worker.
    // This is not authorization: check the selected source's scope AND grant below.
    let inline = app
        .auth
        .authenticate(&headers, Scope::Analyze, &app.db)
        .await
        .map_err(unavailable)?;
    if !matches!(inline, Some(Principal::Human { .. }))
        && app.auth.release_identity(&headers).await.is_none()
    {
        return Err(ApiError::Unauthorized);
    }
    // Bound the number of buffered request bodies as well as blocking work.
    let (permit, _cancel_on_drop) = Permit::acquire(tenant, deadline)?;
    let bytes = Bytes::from_request(request, app).await.map_err(|error| {
        if error.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::TooLarge
        } else {
            ApiError::BadInput
        }
    })?;
    // Parse the original bytes, not a JSON Value. In particular, invalid or
    // duplicate fields in a verification record must fail only that case.
    let (review, permit) = spawn_blocking(move || {
        permit.checkpoint()?;
        let review = decode(&bytes).map_err(|error| {
            // A type error may precede a syntax error later in the document.
            if error.is_data() && serde_json::from_slice::<serde::de::IgnoredAny>(&bytes).is_ok() {
                ApiError::Invalid
            } else {
                ApiError::BadInput
            }
        })?;
        review.validate_reference()?;
        permit.checkpoint()?;
        Ok::<_, ApiError>((review, permit))
    })
    .await
    .map_err(|_| ApiError::Unavailable)??;
    // A dropped SQLx future does not stop a PostgreSQL lock wait. Only the
    // bounded snapshot transaction needs an independent owner: keep the
    // cancellation guard here, but move its permit into the task until drained.
    let stored = review.source().stored_version().is_some();
    let state = app.clone();
    let authorize = async move {
        let app = &state;
        permit.checkpoint()?;
        let snapshot = if let Some(pin) = review.source().stored_version() {
            let snapshot = Snapshot::pinned(
                app,
                &headers,
                tenant,
                pin.label_id,
                pin.revision_number,
                &pin.package_sha256,
                deadline,
            )
            .await?;
            Some(snapshot)
        } else {
            human(app, &headers, tenant, Scope::Analyze).await?;
            None
        };
        permit.checkpoint()?;
        Ok::<_, ApiError>((review, snapshot, permit))
    };
    let (review, snapshot, permit) = if stored {
        tokio::spawn(authorize)
            .await
            .map_err(|_| ApiError::Unavailable)?
    } else {
        authorize.await
    }?;
    // A disconnected caller cannot start a blob read or a rendering worker.
    let package = match snapshot {
        Some(snapshot) => Some(snapshot.read(&app.storage).await?),
        None => None,
    };
    spawn_blocking(move || review.run(package, permit))
        .await
        .map_err(|_| ApiError::Unavailable)?
}

// A single atomic decision across operations, connections and router clones.
// Only active tenants are retained. Never hold the mutex over an await.
static ACTIVE: Mutex<Vec<Uuid>> = Mutex::new(Vec::new());

struct Permit {
    tenant: Uuid,
    deadline: Instant,
    stopped: Arc<AtomicBool>,
}

impl Permit {
    fn acquire(tenant: Uuid, deadline: Instant) -> Result<(Self, CancelOnDrop), ApiError> {
        let mut active = ACTIVE.lock().map_err(|_| ApiError::Unavailable)?;
        if active.len() >= 2 || active.contains(&tenant) {
            return Err(ApiError::ReviewBusy);
        }
        active.push(tenant);
        let stopped = Arc::new(AtomicBool::new(false));
        Ok((
            Self {
                tenant,
                deadline,
                stopped: stopped.clone(),
            },
            CancelOnDrop(stopped),
        ))
    }

    fn cancelled(&self) -> bool {
        self.stopped.load(Ordering::Relaxed) || Instant::now() >= self.deadline
    }

    fn checkpoint(&self) -> Result<(), ApiError> {
        if self.cancelled() {
            return Err(ApiError::Unavailable);
        }
        Ok(())
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE.lock() {
            active.retain(|tenant| tenant != &self.tenant);
        }
    }
}

// Dropping the request (including timeout or disconnect) signals cancellation.
// The permit belongs to the worker until it *actually* returns, even if detached.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}
