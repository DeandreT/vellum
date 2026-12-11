use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::put,
};
use ir::Sha256Digest;
use vellum_service::storage::Storage;

const PINNED: &[u8] = b"synthetic pinned blob";

async fn put_blob(Path(name): Path<String>, headers: HeaderMap) -> Response {
    assert_eq!(headers.get(header::IF_NONE_MATCH).unwrap(), "*");
    let (status, code) = match name.as_str() {
        "precondition" => (StatusCode::PRECONDITION_FAILED, "ConditionNotMet"),
        "conflict" | "different" => (StatusCode::CONFLICT, "BlobAlreadyExists"),
        _ => (StatusCode::CONFLICT, "BlobImmutableDueToPolicy"),
    };
    (
        status,
        [
            ("x-ms-error-code", code),
            ("content-type", "application/xml"),
        ],
        format!("<?xml version=\"1.0\"?><Error><Code>{code}</Code><Message>Storage response fixture</Message></Error>"),
    )
        .into_response()
}

async fn get_blob(Path(name): Path<String>, State(reads): State<Arc<AtomicUsize>>) -> Response {
    reads.fetch_add(1, Ordering::Relaxed);
    let bytes: &[u8] = if name == "different" {
        b"other bytes"
    } else {
        PINNED
    };
    (
        StatusCode::PARTIAL_CONTENT,
        [
            (
                "content-range",
                format!("bytes 0-{}/{}", bytes.len() - 1, bytes.len()),
            ),
            ("content-length", bytes.len().to_string()),
            ("etag", "\"fixture-object\"".to_owned()),
        ],
        Bytes::from_static(bytes),
    )
        .into_response()
}

#[tokio::test]
async fn pin_verifies_both_existing_blob_responses_and_propagates_other_conflicts() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let router = Router::new()
        .route("/fixture/{name}", put(put_blob).get(get_blob))
        .with_state(reads.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let storage = Storage::new(&format!("{base}/fixture"), &format!("{base}/jobs"), None).unwrap();
    let digest = Sha256Digest::of(PINNED);
    for name in ["precondition", "conflict"] {
        storage
            .pin(name, &digest, Bytes::from_static(PINNED))
            .await
            .unwrap();
    }
    for name in ["different", "unrelated-conflict"] {
        assert!(
            storage
                .pin(name, &digest, Bytes::from_static(PINNED))
                .await
                .is_err()
        );
    }
    assert_eq!(reads.load(Ordering::Relaxed), 3);
    server.abort();
}
