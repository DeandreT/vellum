use azure_storage_queue::models::QueueMessage;

use super::*;

pub(super) async fn verify(
    app: &Service,
    storage: &Storage,
    worker_db: &sqlx::PgPool,
    worker_url: &reqwest::Url,
    operator: Uuid,
    jobs_path: &str,
    request: &Value,
) {
    let mut request = request.clone();
    // This route is isolated from the carton-capture agent used by the hook.
    request["printer_id"] = json!("carton-restore");
    let submit = async || {
        let response = app
            .request(
                Method::POST,
                jobs_path,
                operator,
                Some(Uuid::new_v4()),
                Some(&request),
            )
            .await;
        let job = json_value(response, StatusCode::CREATED).await;
        job["job_id"].as_str().unwrap().parse::<Uuid>().unwrap()
    };
    let state = async |job| {
        let path = format!("{jobs_path}/{job}");
        let status = json_value(
            app.request(Method::GET, &path, operator, None, None).await,
            StatusCode::OK,
        )
        .await;
        status["state"].as_str().unwrap().to_owned()
    };

    // Deliver the second job before the first. The queue envelope is only its
    // job UUID, and each commit can enable only that UUID.
    let first = submit().await;
    let second = submit().await;
    for _ in 0..2 {
        assert!(worker::dispatch(worker_db, storage).await.unwrap());
    }
    let messages = worker::receive(storage, 30).await.unwrap();
    assert_eq!(messages.len(), 2);
    let mut messages: std::collections::BTreeMap<_, _> = messages
        .into_iter()
        .map(|message| {
            (
                message
                    .message_text
                    .as_deref()
                    .unwrap()
                    .parse::<Uuid>()
                    .unwrap(),
                message,
            )
        })
        .collect();
    worker::consume(worker_db, storage, messages.remove(&second).unwrap())
        .await
        .unwrap();
    assert_eq!(state(first).await, "pending");
    assert_eq!(state(second).await, "ready");
    worker::consume(worker_db, storage, messages.remove(&first).unwrap())
        .await
        .unwrap();
    assert_eq!(state(first).await, "ready");

    // Exercise the SDK error from a nonexistent queue through the real
    // dispatcher, then verify a subsequent worker can send the same job.
    let retry = submit().await;
    let unavailable = Storage::new(
        &env::var("VELLUM_BLOB_URL").unwrap(),
        &format!("{}-unprovisioned", env::var("VELLUM_QUEUE_URL").unwrap()),
        None,
    )
    .unwrap();
    assert!(worker::dispatch(worker_db, &unavailable).await.unwrap());
    let retry_state: (i32, bool, bool) = sqlx::query_as(
        "SELECT failures, sent_at IS NULL, failed_at IS NULL FROM outbox WHERE job_id = $1",
    )
    .bind(retry)
    .fetch_one(worker_db)
    .await
    .unwrap();
    assert_eq!(retry_state, (1, true, true));
    assert_eq!(state(retry).await, "pending");
    // The real retry interval is two seconds; advance the disposable fixture's
    // next-send timestamp instead of relying on host scheduling.
    sqlx::query("UPDATE outbox SET due_at = now() WHERE job_id = $1")
        .bind(retry)
        .execute(worker_db)
        .await
        .unwrap();
    assert!(worker::dispatch(worker_db, storage).await.unwrap());
    let delivered = worker::receive(storage, 30).await.unwrap().pop().unwrap();
    assert_eq!(
        delivered.message_text.as_deref(),
        Some(retry.to_string().as_str())
    );
    worker::consume(worker_db, storage, delivered)
        .await
        .unwrap();

    // Commit a queue send, then drop the still-open database dispatch
    // transaction. The next worker sends another envelope for the same job.
    let interrupted = submit().await;
    let mut interrupted_dispatch = worker_db.begin().await.unwrap();
    sqlx::query("UPDATE outbox SET sent_at = now() WHERE job_id = $1")
        .bind(interrupted)
        .execute(&mut *interrupted_dispatch)
        .await
        .unwrap();
    storage.enqueue(interrupted).await.unwrap();
    interrupted_dispatch.rollback().await.unwrap();
    assert!(worker::dispatch(worker_db, storage).await.unwrap());
    let duplicates = worker::receive(storage, 30).await.unwrap();
    assert_eq!(duplicates.len(), 2);
    for envelope in duplicates {
        assert_eq!(
            envelope.message_text.as_deref(),
            Some(interrupted.to_string().as_str())
        );
        worker::consume(worker_db, storage, envelope).await.unwrap();
    }
    assert_eq!(state(interrupted).await, "ready");
    assert!(worker::receive(storage, 1).await.unwrap().is_empty());

    let malformed = invalid_message();
    storage
        .queue
        .send_message(malformed.try_into().unwrap(), None)
        .await
        .unwrap();
    let bad = worker::receive(storage, 30).await.unwrap().pop().unwrap();
    let message_id = bad.message_id.clone().unwrap();
    worker::consume(worker_db, storage, bad).await.unwrap();
    assert!(worker::receive(storage, 1).await.unwrap().is_empty());
    // The worker can quarantine but cannot read arbitrary failed records.
    let admin = database::connect(&env::var("DATABASE_URL").unwrap(), false, None)
        .await
        .unwrap();
    let reason: String =
        sqlx::query_scalar("SELECT reason FROM failed_messages WHERE message_id = $1")
            .bind(&message_id)
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(reason, "invalid_job_id");

    let _idle_worker = Process(
        Command::new(env!("CARGO_BIN_EXE_vellum-service"))
            .arg("worker")
            .env("DATABASE_URL", worker_url.as_str())
            .spawn()
            .unwrap(),
    );
    tokio::time::sleep(Duration::from_millis(1250)).await;
    let later = submit().await;
    ready(async || (state(later).await == "ready").then_some(())).await;
}

#[allow(
    clippy::field_reassign_with_default,
    reason = "QueueMessage is non-exhaustive"
)]
fn invalid_message() -> QueueMessage {
    let mut message = QueueMessage::default();
    message.message_text = Some("invalid fixture job ID".to_owned());
    message
}
