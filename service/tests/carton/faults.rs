use azure_storage_queue::models::QueueMessage;

use super::*;

pub(super) struct Fixture<'a> {
    pub app: &'a Service,
    pub db: &'a sqlx::PgPool,
    pub storage: &'a Storage,
    pub worker_db: &'a sqlx::PgPool,
    pub worker_url: &'a reqwest::Url,
    pub operator: Uuid,
    pub other_agent: Uuid,
    pub jobs_path: &'a str,
    pub request: &'a Value,
}

pub(super) async fn verify(fixture: Fixture<'_>) {
    verify_denials(&fixture).await;
    let Fixture {
        app,
        db,
        storage,
        worker_db,
        worker_url,
        operator,
        jobs_path,
        request,
        ..
    } = fixture;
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
    println!("fault_case=reorder first={first} second={second} outcome=ready_in_delivery_order");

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
    assert_eq!(state(retry).await, "ready");
    println!("fault_case=dispatch_retry job={retry} failures=1 outcome=ready");
    verify_dispatch_ceiling(&fixture, &request, &unavailable).await;

    // Fail the real dispatch transaction at commit, after its Queue send.
    // The next dispatch replays the send for the same job.
    let interrupted = submit().await;
    sqlx::raw_sql(&format!(
        "CREATE FUNCTION reject_fault_fixture_write() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN RAISE EXCEPTION 'fixture write rejected' USING ERRCODE = '23514'; END;
         $$;
         CREATE CONSTRAINT TRIGGER reject_fault_dispatch AFTER UPDATE ON outbox
           DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
           WHEN (NEW.job_id = '{interrupted}'::uuid AND NEW.sent_at IS NOT NULL)
           EXECUTE FUNCTION reject_fault_fixture_write();"
    ))
    .execute(db)
    .await
    .unwrap();
    check_rejected_write(worker::dispatch(worker_db, storage).await.unwrap_err());
    let pending: bool = sqlx::query_scalar("SELECT sent_at IS NULL FROM outbox WHERE job_id = $1")
        .bind(interrupted)
        .fetch_one(db)
        .await
        .unwrap();
    assert!(pending);
    assert_eq!(state(interrupted).await, "pending");
    sqlx::query("DROP TRIGGER reject_fault_dispatch ON outbox")
        .execute(db)
        .await
        .unwrap();
    assert!(worker::dispatch(worker_db, storage).await.unwrap());
    let [initial, duplicate]: [_; 2] = worker::receive(storage, 30)
        .await
        .unwrap()
        .try_into()
        .expect("the rollback and retry should each leave one Queue envelope");
    for envelope in [&initial, &duplicate] {
        assert_eq!(
            envelope.message_text.as_deref(),
            Some(interrupted.to_string().as_str())
        );
    }
    worker::consume(worker_db, storage, initial).await.unwrap();
    let original_ready = ready_at(db, interrupted).await.unwrap();
    worker::consume(worker_db, storage, duplicate)
        .await
        .unwrap();
    assert_eq!(ready_at(db, interrupted).await, Some(original_ready));
    assert_eq!(state(interrupted).await, "ready");
    assert!(worker::receive(storage, 1).await.unwrap().is_empty());
    println!(
        "fault_case=dispatch_commit_rollback job={interrupted} deliveries=2 ready_transition=1"
    );

    let recovered = submit().await;
    assert!(worker::dispatch(worker_db, storage).await.unwrap());
    sqlx::raw_sql(&format!(
        "CREATE TRIGGER reject_fault_ready BEFORE UPDATE OF ready_at ON jobs FOR EACH ROW
           WHEN (NEW.id = '{recovered}'::uuid)
           EXECUTE FUNCTION reject_fault_fixture_write();"
    ))
    .execute(db)
    .await
    .unwrap();
    let first = worker::receive(storage, 1).await.unwrap().pop().unwrap();
    let id = first.message_id.clone().unwrap();
    let old_receipt = first.pop_receipt.clone().unwrap();
    check_rejected_write(
        worker::consume(worker_db, storage, first.clone())
            .await
            .unwrap_err(),
    );
    assert_eq!(state(recovered).await, "pending");
    assert_eq!(ready_at(db, recovered).await, None);
    sqlx::raw_sql(
        "DROP TRIGGER reject_fault_ready ON jobs;
         DROP FUNCTION reject_fault_fixture_write();",
    )
    .execute(db)
    .await
    .unwrap();
    let fresh = ready(async || worker::receive(storage, 30).await.unwrap().pop()).await;
    assert_eq!(fresh.message_id.as_deref(), Some(id.as_str()));
    assert_ne!(fresh.pop_receipt.as_deref(), Some(old_receipt.as_str()));
    assert_eq!(
        fresh.message_text.as_deref(),
        Some(recovered.to_string().as_str())
    );
    let stale = worker::consume(worker_db, storage, first)
        .await
        .unwrap_err();
    let status = stale
        .downcast_ref::<azure_core::Error>()
        .and_then(azure_core::Error::http_status);
    assert!(
        matches!(
            status,
            Some(azure_core::http::StatusCode::BadRequest | azure_core::http::StatusCode::NotFound)
        ),
        "expected a rejected stale Queue receipt: {stale}"
    );
    let durable = ready_at(db, recovered).await.unwrap();
    worker::consume(worker_db, storage, fresh).await.unwrap();
    assert_eq!(ready_at(db, recovered).await, Some(durable));
    assert!(worker::receive(storage, 1).await.unwrap().is_empty());
    println!(
        "fault_case=ready_rollback_visibility_stale_ack job={recovered} message={id} outcome=ready_once"
    );

    let missing = Uuid::new_v4().to_string();
    for (text, reason) in [
        ("invalid fixture job ID", "invalid_job_id"),
        (&missing, "missing_job"),
    ] {
        let message = queue_message(text);
        storage
            .queue
            .send_message(message.try_into().unwrap(), None)
            .await
            .unwrap();
        let bad = worker::receive(storage, 30).await.unwrap().pop().unwrap();
        let id = bad.message_id.clone().unwrap();
        assert_eq!(bad.message_text.as_deref(), Some(text));
        worker::consume(worker_db, storage, bad).await.unwrap();
        let quarantine: Vec<String> =
            sqlx::query_scalar("SELECT reason FROM failed_messages WHERE message_id = $1")
                .bind(&id)
                .fetch_all(db)
                .await
                .unwrap();
        assert_eq!(quarantine, [reason]);
        println!("fault_case=poison message={id} reason={reason} outcome=quarantined_and_acked");
    }
    assert!(worker::receive(storage, 1).await.unwrap().is_empty());

    // Wait for the actual worker to drain a known envelope before submitting
    // any additional outbox work. A startup sleep alone would not prove that.
    let sentinel = queue_message("idle fixture sentinel");
    let delivery = storage
        .queue
        .send_message(sentinel.try_into().unwrap(), None)
        .await
        .unwrap()
        .into_model()
        .unwrap()
        .items
        .unwrap()
        .pop()
        .unwrap();
    let sentinel = delivery.message_id.unwrap();
    let _idle_worker = Process(
        Command::new(env!("CARGO_BIN_EXE_vellum-service"))
            .arg("worker")
            .env("DATABASE_URL", worker_url.as_str())
            .spawn()
            .unwrap(),
    );
    ready(async || {
        let quarantined: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM failed_messages WHERE message_id = $1)",
        )
        .bind(&sentinel)
        .fetch_one(db)
        .await
        .unwrap();
        quarantined.then_some(())
    })
    .await;
    let later = submit().await;
    ready(async || (state(later).await == "ready").then_some(())).await;
    println!("fault_case=idle_wake sentinel={sentinel} job={later} outcome=ready");
}

async fn verify_dispatch_ceiling(f: &Fixture<'_>, request: &Value, unavailable: &Storage) {
    let key = Uuid::new_v4();
    let submit = async |expected| {
        let response = f
            .app
            .request(
                Method::POST,
                f.jobs_path,
                f.operator,
                Some(key),
                Some(request),
            )
            .await;
        let body = json_value(response, expected).await;
        serde_json::from_value::<Uuid>(body["job_id"].clone()).unwrap()
    };
    let job = submit(StatusCode::CREATED).await;
    let path = format!("{}/{job}", f.jobs_path);
    let check = async |failures: i32| {
        let exhausted = failures == 8;
        let actual: (i32, bool, bool) = sqlx::query_as(
            "SELECT failures, sent_at IS NULL, failed_at IS NOT NULL FROM outbox WHERE job_id=$1",
        )
        .bind(job)
        .fetch_one(f.worker_db)
        .await
        .unwrap();
        assert_eq!(actual, (failures, true, exhausted));
        let status = json_value(
            f.app
                .request(Method::GET, &path, f.operator, None, None)
                .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(status["job_id"], json!(job));
        assert_eq!(
            status["state"],
            if exhausted { "queue_failed" } else { "pending" }
        );
    };

    // Advance only this job's clock, including after failure eight: the terminal
    // fence, not the backoff, must prevent a send to the restored queue.
    for failures in 0..=8 {
        check(failures).await;
        sqlx::query("UPDATE outbox SET due_at = now() WHERE job_id = $1")
            .bind(job)
            .execute(f.worker_db)
            .await
            .unwrap();
        if failures < 8 {
            assert!(worker::dispatch(f.worker_db, unavailable).await.unwrap());
        }
    }
    assert_eq!(submit(StatusCode::OK).await, job);
    assert!(!worker::dispatch(f.worker_db, f.storage).await.unwrap());
    assert!(worker::receive(f.storage, 1).await.unwrap().is_empty());
    check(8).await;
    let retained: Vec<(Uuid, bool, i64, i64)> = sqlx::query_as(
        "SELECT id, ready_at IS NULL,
            (SELECT count(*) FROM attempts WHERE job_id=j.id),
            (SELECT count(*) FROM audit WHERE object_id=j.id AND action='job_submitted')
         FROM jobs j WHERE request_key=$1",
    )
    .bind(key)
    .fetch_all(f.db)
    .await
    .unwrap();
    assert_eq!(retained, [(job, true, 0, 1)]);
    println!(
        "fault_case=dispatch_ceiling job={job} failures=8 outcome=queue_failed replay=same_job attempts=0"
    );
}

fn check_rejected_write(error: anyhow::Error) {
    let code = error
        .downcast_ref::<sqlx::Error>()
        .and_then(sqlx::Error::as_database_error)
        .and_then(|error| error.code());
    assert_eq!(
        code.as_deref(),
        Some("23514"),
        "unexpected database failure: {error}"
    );
}

async fn ready_at(db: &sqlx::PgPool, job: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT ready_at::text FROM jobs WHERE id = $1")
        .bind(job)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn verify_denials(fixture: &Fixture<'_>) {
    let Fixture {
        app,
        db,
        operator,
        other_agent,
        jobs_path,
        request,
        ..
    } = fixture;
    checked(
        app.claim(Uuid::new_v4(), Uuid::new_v4()).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    checked(
        app.claim(*operator, Uuid::new_v4()).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    sqlx::query("UPDATE agents SET enabled = false WHERE tenant_id = $1 AND site_id = $2")
        .bind(OTHER_TENANT.parse::<Uuid>().unwrap())
        .bind(OTHER_SITE.parse::<Uuid>().unwrap())
        .execute(*db)
        .await
        .unwrap();
    checked(
        app.claim(*other_agent, Uuid::new_v4()).await,
        StatusCode::FORBIDDEN,
    )
    .await;
    sqlx::query("UPDATE agents SET enabled = true WHERE tenant_id = $1 AND site_id = $2")
        .bind(OTHER_TENANT.parse::<Uuid>().unwrap())
        .bind(OTHER_SITE.parse::<Uuid>().unwrap())
        .execute(*db)
        .await
        .unwrap();

    let tenant = TENANT.parse::<Uuid>().unwrap();
    let site = Uuid::new_v4();
    sqlx::query("INSERT INTO sites (tenant_id, id) VALUES ($1, $2)")
        .bind(tenant)
        .bind(site)
        .execute(*db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO printers (tenant_id, site_id, id) VALUES ($1, $2, 'carton-capture')")
        .bind(tenant)
        .bind(site)
        .execute(*db)
        .await
        .unwrap();
    let mut denied = (*request).clone();
    denied["site_id"] = json!(site);
    checked(
        app.request(
            Method::POST,
            jobs_path,
            *operator,
            Some(Uuid::new_v4()),
            Some(&denied),
        )
        .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    let writes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM jobs WHERE tenant_id = $1 AND site_id = $2")
            .bind(tenant)
            .bind(site)
            .fetch_one(*db)
            .await
            .unwrap();
    assert_eq!(writes, 0);
    println!(
        "fault_case=scope status=401_invalid_or_wrong_actor,403_disabled_or_unassigned_site jobs=0"
    );
}

#[allow(
    clippy::field_reassign_with_default,
    reason = "QueueMessage is non-exhaustive"
)]
fn queue_message(text: &str) -> QueueMessage {
    let mut message = QueueMessage::default();
    message.message_text = Some(text.to_owned());
    message
}
