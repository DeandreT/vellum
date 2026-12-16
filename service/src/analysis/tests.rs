use axum::{body::Body, http::StatusCode};
use sqlx::PgPool;
use tower::ServiceExt;
use tracing::instrument::WithSubscriber;

use super::*;
use crate::{
    api::{Surface, router},
    auth::Auth,
    storage::{Storage, init_http_tls},
};

fn fixture(token: &str) -> App {
    init_http_tls();
    let digest = ir::Sha256Digest::of(token.as_bytes());
    let identities = serde_json::json!({
        (digest.as_str()): {"kind":"human", "subject":Uuid::new_v4()}
    });
    App {
        db: PgPool::connect_lazy("postgres://127.0.0.1:1/unused").unwrap(),
        storage: Storage::new(
            "http://127.0.0.1:1/unused/revisions",
            "http://127.0.0.1:1/unused/jobs",
            None,
        )
        .unwrap(),
        auth: Auth::local(&identities.to_string()).unwrap(),
        claim_epoch: None,
    }
}

#[tokio::test]
async fn listeners_safe_rejections_and_shared_worker_budget() {
    let token = Uuid::new_v4().to_string();
    let app = fixture(&token);
    let tenant = Uuid::new_v4();
    let post = async |surface, suffix: &str, body: &str, media: &str, who: &str| {
        let request = axum::http::Request::post(format!("/v1/tenants/{tenant}{suffix}"))
            .header(header::AUTHORIZATION, format!("Bearer {who}"))
            .header(header::CONTENT_TYPE, media)
            .body(Body::from(body.to_owned()))
            .unwrap();
        router(app.clone(), surface, None)
            .oneshot(request)
            .await
            .unwrap()
    };
    let json = "application/json";
    for path in [
        label_review::INSPECTIONS_PATH,
        label_review::PREVIEWS_PATH,
        label_review::VERIFICATIONS_PATH,
    ] {
        let response = post(Surface::Agent, path, "{}", json, &token).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        for surface in [Surface::Api, Surface::Local] {
            let denied = post(surface, path, "{}", json, "unknown").await;
            assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(denied.headers()[header::WWW_AUTHENTICATE], "Bearer");
            assert_eq!(denied.headers()[header::CACHE_CONTROL], "no-store");
        }
    }
    let path = label_review::PREVIEWS_PATH;
    for (input, media, status) in [
        ("{", json, StatusCode::BAD_REQUEST),
        (r#"{"unknown":0,"#, json, StatusCode::BAD_REQUEST),
        ("{}", "text/plain", StatusCode::UNSUPPORTED_MEDIA_TYPE),
        (
            r#"{"source":{"kind":"private-parser-marker"}}"#,
            json,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let response = post(Surface::Api, path, input, media, &token).await;
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(response.into_body(), 256)
            .await
            .unwrap();
        let error: label_review::ReviewErrorBody = serde_json::from_slice(&body).unwrap();
        assert_eq!(error.error, label_review::ReviewErrorCode::InvalidRequest);
    }
    let bad_tenant = axum::http::Request::post("/v1/tenants/not-a-uuid/label-inspections")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, json)
        .body(Body::from("{}"))
        .unwrap();
    let response = router(app.clone(), Surface::Api, None)
        .oneshot(bad_tenant)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let large = " ".repeat(MAX_REQUEST_BYTES + 1);
    let response = post(Surface::Local, path, &large, json, &token).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let deadline = Instant::now() + Duration::from_secs(30);
    let (permit, cancel) = Permit::acquire(tenant, deadline).unwrap();
    let (release, wait) = tokio::sync::oneshot::channel();
    let worker = spawn_blocking(move || {
        wait.blocking_recv().unwrap();
        permit.checkpoint()
    });
    // Simulate losing the request while the worker still has work to finish.
    drop(cancel);
    let log = tempfile::NamedTempFile::new().unwrap();
    let logger = tracing_subscriber::fmt()
        .json()
        .with_writer(log.reopen().unwrap())
        .finish();
    let busy = post(Surface::Api, path, "private-marker", json, &token)
        .with_subscriber(logger)
        .await;
    let events: Vec<_> = serde_json::Deserializer::from_reader(log.reopen().unwrap())
        .into_iter::<serde_json::Value>()
        .map(|line| line.unwrap()["fields"].clone())
        .filter(|fields| fields["event"] == "label_review")
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0],
        serde_json::json!({
            "event":"label_review", "operation":"previewLabel", "status":429,
            "elapsed_ms":events[0]["elapsed_ms"].as_u64().unwrap(), "report_bytes":0
        })
    );
    assert_eq!(busy.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(busy.headers()[header::RETRY_AFTER], "1");
    assert_eq!(busy.headers()[header::CACHE_CONTROL], "no-store");
    let body = axum::body::to_bytes(busy.into_body(), 256).await.unwrap();
    let error: label_review::ReviewErrorBody = serde_json::from_slice(&body).unwrap();
    assert_eq!(error.error, label_review::ReviewErrorCode::ReviewBusy);
    let _second = Permit::acquire(Uuid::new_v4(), deadline).unwrap();
    assert!(matches!(
        Permit::acquire(Uuid::new_v4(), deadline),
        Err(ApiError::ReviewBusy)
    ));
    release.send(()).unwrap();
    assert!(matches!(worker.await.unwrap(), Err(ApiError::Unavailable)));
    let (expired, _cancel) = Permit::acquire(tenant, Instant::now()).unwrap();
    assert!(matches!(expired.checkpoint(), Err(ApiError::Unavailable)));
}

// Called by the signed HTTP fixture with its exclusive publication lock held.
// Observe the actual PostgreSQL waiter, not a guessed delay or a client-side
// socket close (which may or may not drop the server's handler immediately).
pub(crate) async fn cancelled_snapshot(
    app: &App,
    writer: &mut sqlx::PgConnection,
    tenant: Uuid,
    headers: &axum::http::HeaderMap,
    input: &serde_json::Value,
) {
    let blocked = async |writer: &mut sqlx::PgConnection| {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM pg_locks WHERE locktype = 'advisory' AND NOT granted
             AND mode = 'ShareLock' AND pg_backend_pid() = ANY(pg_blocking_pids(pid)))",
        )
        .fetch_one(writer)
        .await
        .unwrap()
    };
    let request = |body: String| {
        axum::http::Request::post(format!("/v1/tenants/{tenant}/label-inspections"))
            .header(
                header::AUTHORIZATION,
                headers[header::AUTHORIZATION].clone(),
            )
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .unwrap()
    };
    // Simulate a request that has already spent part of its five seconds.
    // Losing the select drops execute (and its cancellation guard) in place.
    let deadline = Instant::now() + Duration::from_secs(2);
    let pending = execute(
        app,
        Ok(Path(tenant)),
        request(input.to_string()),
        |bytes| serde_json::from_slice(bytes).map(Review::Inspect),
        deadline,
    );
    tokio::select! {
        _ = pending => panic!("inspection returned before waiting on the release lock"),
        () = tokio::time::sleep_until(deadline) => panic!("no PostgreSQL review waiter"),
        () = async {
            while !blocked(writer).await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        } => {}
    }
    // An admitted request would reject this empty document with 422 instead.
    let busy = router(app.clone(), Surface::Api, None)
        .oneshot(request("{}".to_owned()))
        .await
        .unwrap();
    assert_eq!(busy.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(busy.headers()[header::RETRY_AFTER], "1");
    assert!(blocked(writer).await);

    // The writer stays open. A fresh five-second database timeout, releasing
    // the slot before the database stops waiting, or leaking the slot all fail.
    wait_for_drain(tenant, deadline).await;
    assert!(!blocked(writer).await);
}

pub(crate) async fn wait_for_drain(tenant: Uuid, deadline: Instant) {
    tokio::time::timeout_at(deadline + Duration::from_secs(2), async {
        while ACTIVE.lock().unwrap().contains(&tenant) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("snapshot did not drain within the remaining budget");
}

#[test]
fn report_errors_do_not_return_internal_details_or_retry_deterministic_failures() {
    for (error, status) in [
        (ReviewError::InvalidRequest("/suite"), 422),
        (ReviewError::LimitExceeded("response_bytes"), 422),
        (ReviewError::VersionMismatch, 409),
        (ReviewError::InvalidSnapshot, 503),
        (ReviewError::Cancelled, 503),
        (ReviewError::Serialization, 503),
        (ReviewError::StoredVersionRequired, 503),
    ] {
        let response = ApiError::from(error).into_response();
        assert_eq!(response.status().as_u16(), status);
    }
}
