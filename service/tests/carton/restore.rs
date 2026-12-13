use super::*;

pub(super) struct Fixture<'a> {
    pub storage: &'a Storage,
    pub worker: &'a sqlx::PgPool,
    pub database_url: &'a str,
    pub api_url: &'a reqwest::Url,
    pub worker_url: &'a reqwest::Url,
    pub identities: &'a Value,
    pub operator: Uuid,
    pub peer: Uuid,
    pub jobs_path: &'a str,
    pub request: &'a Value,
    pub captured: &'a Value,
    pub captured_key: Uuid,
    pub uncertain_job: &'a str,
}

pub(super) async fn verify(app: Service, fixture: Fixture<'_>) {
    let Fixture {
        storage,
        worker: worker_db,
        database_url,
        api_url,
        worker_url,
        identities,
        operator,
        peer,
        jobs_path,
        request,
        captured,
        captured_key,
        uncertain_job,
    } = fixture;
    let mut restore_request = request.clone();
    restore_request["printer_id"] = json!("carton-restore");
    let submit = async || {
        let body = json_value(
            app.request(
                Method::POST,
                jobs_path,
                operator,
                Some(Uuid::new_v4()),
                Some(&restore_request),
            )
            .await,
            StatusCode::CREATED,
        )
        .await;
        body["job_id"].as_str().unwrap().to_owned()
    };
    let handed_off = submit().await;
    assert!(worker::dispatch(worker_db, storage).await.unwrap());
    let message = worker::receive(storage, 30).await.unwrap().pop().unwrap();
    worker::consume(worker_db, storage, message).await.unwrap();
    let clear = submit().await;
    let no_journal = submit().await;
    for _ in 0..2 {
        assert!(worker::dispatch(worker_db, storage).await.unwrap());
    }

    // Use the actual database backup boundary, retaining the Azure queue and
    // blob state and the site's journal independently of PostgreSQL.
    run_postgres_tool(&[
        "pg_dump",
        "-U",
        "postgres",
        "-Fc",
        "-f",
        "/tmp/vellum-fixture.dump",
        "vellum",
    ])
    .await;
    for message in worker::receive(storage, 30).await.unwrap() {
        worker::consume(worker_db, storage, message).await.unwrap();
    }
    assert!(worker::receive(storage, 1).await.unwrap().is_empty());
    let grant = json_value(app.claim(peer, Uuid::new_v4()).await, StatusCode::OK).await;
    assert_eq!(grant["job_id"], handed_off);
    let journal_entry =
        json!({"job_id": handed_off, "attempt_id": grant["attempt_id"], "state":"sending"});
    let mut journal = tempfile::NamedTempFile::new().unwrap();
    serde_json::to_writer(&mut journal, &journal_entry).unwrap();
    journal.as_file().sync_all().unwrap();
    let path = format!(
        "/v1/agent/attempts/{}/payload",
        grant["attempt_id"].as_str().unwrap()
    );
    let bytes = checked(
        app.request(Method::GET, &path, peer, None, None).await,
        StatusCode::OK,
    )
    .await
    .bytes()
    .await
    .unwrap();
    assert_eq!(Sha256Digest::of(&bytes).as_str(), CARTON_SHA256);
    let mut sink = tempfile::tempfile().unwrap();
    sink.write_all(&bytes).unwrap();
    sink.sync_all().unwrap();
    drop(app);

    run_postgres_tool(&["createdb", "-U", "postgres", "vellum_restore_fixture"]).await;
    run_postgres_tool(&[
        "pg_restore",
        "-U",
        "postgres",
        "-d",
        "vellum_restore_fixture",
        "/tmp/vellum-fixture.dump",
    ])
    .await;
    let mut restore_url = reqwest::Url::parse(database_url).unwrap();
    restore_url.set_path("/vellum_restore_fixture");
    let db = database::connect(restore_url.as_str(), false, None)
        .await
        .unwrap();
    fence_restore(&db).await;
    let state: (bool, bool) = sqlx::query_as(
        "SELECT o.sent_at IS NOT NULL, j.ready_at IS NULL FROM jobs j JOIN outbox o ON o.job_id = j.id WHERE j.id = $1",
    )
    .bind(clear.parse::<Uuid>().unwrap()).fetch_one(&db).await.unwrap();
    assert_eq!(state, (true, true));
    let ready_without_attempt: bool = sqlx::query_scalar(
        "SELECT j.ready_at IS NOT NULL AND NOT EXISTS (SELECT 1 FROM attempts WHERE job_id = j.id)
         FROM jobs j WHERE id = $1",
    )
    .bind(handed_off.parse::<Uuid>().unwrap())
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(ready_without_attempt);
    let recovery_password = Uuid::new_v4().to_string();
    sqlx::raw_sql(&format!(
        "CREATE ROLE fixture_recovery LOGIN PASSWORD '{recovery_password}'; GRANT vellum_recovery TO fixture_recovery;",
    )).execute(&db).await.unwrap();
    let mut recovery_url = restore_url;
    recovery_url.set_username("fixture_recovery").unwrap();
    recovery_url.set_password(Some(&recovery_password)).unwrap();
    let recover = async |job: &str, epoch: &str, hash: &str| {
        recovery_command(
            &recovery_url,
            &[
                "recover-job",
                job,
                epoch,
                hash,
                OPERATOR_ID,
                "fixture/journals-reconciled",
            ],
        )
        .await
    };
    let journal_ref = format!(
        "fixture/journal/{}",
        Sha256Digest::of(&std::fs::read(journal.path()).unwrap()).as_str()
    );
    for args in [
        vec![
            "prepare-restore",
            RESTORE_EPOCH,
            OPERATOR_ID,
            "fixture/snapshot",
        ],
        vec![
            "hold-restored-job",
            &handed_off,
            RESTORE_EPOCH,
            OPERATOR_ID,
            &journal_ref,
        ],
    ] {
        assert_success(recovery_command(&recovery_url, &args).await);
    }
    let mut restored_worker_url = worker_url.clone();
    restored_worker_url.set_path("/vellum_restore_fixture");
    let restored_worker = database::connect(restored_worker_url.as_str(), false, None)
        .await
        .unwrap();
    let held = queue_sample(&restored_worker).await.unwrap();
    assert_eq!(held.logical_queue_depth, 0);
    assert!(held.oldest_uncompleted_age_seconds.is_some());
    assert!(held.oldest_pending_outbox_age_seconds.is_none());
    println!("telemetry_case=restore_holds active_depth=0 unfinished_age_present=true");
    for job in [
        captured["job_id"].as_str().unwrap(),
        uncertain_job,
        &handed_off,
    ] {
        assert!(
            !recover(job, RESTORE_EPOCH, CARTON_SHA256)
                .await
                .status
                .success()
        );
    }
    assert!(
        !recover(&clear, NEXT_EPOCH, CARTON_SHA256)
            .await
            .status
            .success()
    );
    let wrong = Sha256Digest::of(b"wrong output");
    assert!(
        !recover(&clear, RESTORE_EPOCH, wrong.as_str())
            .await
            .status
            .success()
    );
    assert_success(recover(&clear, RESTORE_EPOCH, CARTON_SHA256).await);
    assert!(
        !recover(&clear, RESTORE_EPOCH, CARTON_SHA256)
            .await
            .status
            .success()
    );
    assert!(worker::receive(storage, 1).await.unwrap().is_empty());
    let completion: (Uuid, String, bool) = sqlx::query_as(
        "SELECT r.job_id, r.evidence_ref, (j.ready_at IS NOT NULL)
         FROM restore_recoveries r JOIN jobs j ON j.id = r.job_id WHERE r.epoch = $1",
    )
    .bind(RESTORE_EPOCH.parse::<Uuid>().unwrap())
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(
        completion,
        (
            clear.parse().unwrap(),
            "fixture/journals-reconciled".into(),
            true
        )
    );

    let mut restored_api_url = api_url.clone();
    restored_api_url.set_path("/vellum_restore_fixture");
    let app = Service::start(identities, restored_api_url.as_str(), Some(RESTORE_EPOCH)).await;
    checked(
        app.request(
            Method::POST,
            jobs_path,
            operator,
            Some(Uuid::new_v4()),
            Some(request),
        )
        .await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert_eq!(
        json_value(
            app.request(
                Method::POST,
                jobs_path,
                operator,
                Some(captured_key),
                Some(request)
            )
            .await,
            StatusCode::OK
        )
        .await,
        *captured
    );
    checked(
        app.claim(peer, Uuid::new_v4()).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    reopen_restore(&db).await;

    let mut restored_worker_url = worker_url.clone();
    restored_worker_url.set_path("/vellum_restore_fixture");
    let restored_worker = database::connect(restored_worker_url.as_str(), false, None)
        .await
        .unwrap();
    storage.enqueue(no_journal.parse().unwrap()).await.unwrap();
    let message = worker::receive(storage, 30).await.unwrap().pop().unwrap();
    worker::consume(&restored_worker, storage, message)
        .await
        .unwrap();
    let fresh_grant = json_value(app.claim(peer, Uuid::new_v4()).await, StatusCode::OK).await;
    assert_eq!(fresh_grant["job_id"], clear);
    checked(
        app.claim(peer, Uuid::new_v4()).await,
        StatusCode::NO_CONTENT,
    )
    .await;
    for job in [&handed_off, &no_journal] {
        let path = format!("{jobs_path}/{job}");
        assert_eq!(
            json_value(
                app.request(Method::GET, &path, operator, None, None).await,
                StatusCode::OK
            )
            .await["state"],
            "held"
        );
    }
    let witnessed: String =
        sqlx::query_scalar("SELECT journal_ref FROM restore_job_holds WHERE job_id = $1")
            .bind(handed_off.parse::<Uuid>().unwrap())
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(witnessed, journal_ref);
    let held_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM restore_job_holds h JOIN jobs j ON j.id = h.job_id
         WHERE j.ready_at IS NOT NULL AND NOT EXISTS (SELECT 1 FROM attempts WHERE job_id = h.job_id)",
    ).fetch_one(&db).await.unwrap();
    assert_eq!(held_count, 2);
}

async fn recovery_command(url: &reqwest::Url, args: &[&str]) -> std::process::Output {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_vellum-service"));
    command
        .args(args)
        .env("DATABASE_URL", url.as_str())
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .unwrap()
        .unwrap()
}

fn assert_success(result: std::process::Output) {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

async fn fence_restore(db: &sqlx::PgPool) {
    let mut tx = db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(48173905)")
        .execute(&mut *tx)
        .await
        .unwrap();
    let moved = sqlx::query(
        "UPDATE print_grants SET restoring = true, enabled = false, epoch = $1 WHERE singleton AND epoch = $2",
    )
    .bind(RESTORE_EPOCH.parse::<Uuid>().unwrap())
    .bind(NEXT_EPOCH.parse::<Uuid>().unwrap())
    .execute(&mut *tx).await.unwrap();
    assert_eq!(moved.rows_affected(), 1);
    tx.commit().await.unwrap();
}

async fn reopen_restore(db: &sqlx::PgPool) {
    let mut tx = db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(48173905)")
        .execute(&mut *tx)
        .await
        .unwrap();
    let reopened = sqlx::query(
        "UPDATE print_grants SET enabled = true, restoring = false WHERE singleton AND epoch = $1 AND restoring AND NOT enabled
         AND EXISTS (SELECT 1 FROM restore_epochs WHERE epoch = $1)
         AND NOT EXISTS (SELECT 1 FROM jobs j WHERE NOT EXISTS (SELECT 1 FROM attempts WHERE job_id = j.id)
           AND NOT EXISTS (SELECT 1 FROM restore_job_holds WHERE job_id = j.id)
           AND NOT EXISTS (SELECT 1 FROM restore_recoveries WHERE job_id = j.id AND epoch = $1))",
    )
    .bind(RESTORE_EPOCH.parse::<Uuid>().unwrap()).execute(&mut *tx).await.unwrap();
    assert_eq!(reopened.rows_affected(), 1);
    tx.commit().await.unwrap();
}
