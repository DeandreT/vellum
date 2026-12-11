use std::{
    env,
    io::Write,
    net::TcpListener,
    process::{Child, Command},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::HeaderMap,
    routing::get,
};
use azure_storage_blob::models::BlobClientDownloadOptions;
use ir::{RevisionPackage, Sha256Digest, Template};
use reqwest::{Client, Method, Response, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;
use vellum_service::{MIGRATIONS, database, storage::Storage, worker};

const CARTON_SHA256: &str = "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2";
const TENANT: &str = "10000000-0000-4000-8000-000000000001";
const OTHER_TENANT: &str = "10000000-0000-4000-8000-000000000002";
const SITE: &str = "20000000-0000-4000-8000-000000000001";
const OTHER_SITE: &str = "20000000-0000-4000-8000-000000000002";
const EPOCH: &str = "90000000-0000-4000-8000-000000000001";
const NEXT_EPOCH: &str = "90000000-0000-4000-8000-000000000002";
const RESTORE_EPOCH: &str = "90000000-0000-4000-8000-000000000003";
const OPERATOR_ID: &str = "30000000-0000-4000-8000-000000000001";

struct Service {
    _process: Process,
    base: String,
    client: Client,
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn ready<T>(mut f: impl AsyncFnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(value) = f().await {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("fixture did not become ready")
}

impl Service {
    async fn start(identities: &Value, database_url: &str, epoch: Option<&str>) -> Self {
        let address = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_vellum-service"));
        command
            .arg("api")
            .env("DATABASE_URL", database_url)
            .env("VELLUM_LISTEN", address.to_string())
            .env("VELLUM_LOCAL_IDENTITIES", identities.to_string());
        match epoch {
            Some(value) => command.env("VELLUM_CLAIM_EPOCH", value),
            None => command.env_remove("VELLUM_CLAIM_EPOCH"),
        };
        let service = Self {
            _process: Process(command.spawn().unwrap()),
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
            base: format!("http://{address}"),
        };
        ready(async || {
            service
                .client
                .get(format!("{}/healthz", service.base))
                .send()
                .await
                .ok()
                .filter(|response| response.status() == StatusCode::NO_CONTENT)
        })
        .await;
        service
    }

    async fn request(
        &self,
        method: Method,
        route: &str,
        token: Uuid,
        key: Option<Uuid>,
        body: Option<&Value>,
    ) -> Response {
        let mut request = self
            .client
            .request(method, format!("{}{route}", self.base))
            .bearer_auth(token);
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key.to_string());
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        request.send().await.unwrap()
    }

    async fn claim(&self, token: Uuid, key: Uuid) -> Response {
        self.request(Method::POST, "/v1/agent/claims", token, Some(key), None)
            .await
    }
}

async fn checked(response: Response, expected: StatusCode) -> Response {
    let status = response.status();
    if status != expected {
        panic!(
            "expected {expected}, got {status}: {}",
            response.text().await.unwrap()
        );
    }
    response
}

async fn json_value(response: Response, expected: StatusCode) -> Value {
    checked(response, expected).await.json().await.unwrap()
}

struct IdentityFixture {
    client_id: Uuid,
    header: Uuid,
    token: String,
    successful_requests: AtomicUsize,
}

async fn token_endpoint(
    State(fixture): State<Arc<IdentityFixture>>,
    Query(query): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    let resource = query
        .get("resource")
        .map(|value| value.trim_end_matches('/'));
    if headers
        .get("x-identity-header")
        .and_then(|value| value.to_str().ok())
        != Some(fixture.header.to_string().as_str())
        || query.get("client_id").map(String::as_str)
            != Some(fixture.client_id.to_string().as_str())
        || resource != Some("https://ossrdbms-aad.database.windows.net")
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error":"wrong scope or identity" })),
        );
    }
    fixture.successful_requests.fetch_add(1, Ordering::Relaxed);
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    (
        StatusCode::OK,
        Json(json!({
            "access_token":fixture.token,"expires_on":expires.to_string(),"token_type":"Bearer",
            "resource":"https://ossrdbms-aad.database.windows.net"
        })),
    )
}

async fn managed_identity_migration() {
    let fixture = Arc::new(IdentityFixture {
        client_id: Uuid::new_v4(),
        header: Uuid::new_v4(),
        token: env::var("VELLUM_TEST_IDENTITY_TOKEN").unwrap(),
        successful_requests: AtomicUsize::new(0),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let identity_url = format!("http://{}/token", listener.local_addr().unwrap());
    let router = Router::new()
        .route("/token", get(token_endpoint))
        .with_state(fixture.clone());
    let endpoint = tokio::spawn(async move { axum::serve(listener, router).await });
    let tls = env::var("VELLUM_TLS_DATABASE_URL").unwrap();
    let run = async |url: &str| {
        let mut process = tokio::process::Command::new(env!("CARGO_BIN_EXE_vellum-service"));
        process
            .arg("migrate")
            .env("VELLUM_MODE", "azure")
            .env("VELLUM_DB_AUTH", "managed-identity")
            .env("AZURE_CLIENT_ID", fixture.client_id.to_string())
            .env("IDENTITY_ENDPOINT", &identity_url)
            .env("IDENTITY_HEADER", fixture.header.to_string())
            .env("DATABASE_URL", url)
            .kill_on_drop(true);
        tokio::time::timeout(Duration::from_secs(20), process.output())
            .await
            .unwrap()
            .unwrap()
    };
    let bad_host = tls.replace("@localhost:", "@127.0.0.1:");
    let bad = run(&bad_host).await;
    assert!(
        !bad.status.success(),
        "the connector accepted a mismatched database certificate"
    );
    let output = run(&tls).await;
    assert!(
        output.status.success(),
        "verified TLS with the identity token failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fixture.successful_requests.load(Ordering::Relaxed), 2);
    endpoint.abort();
}

async fn grants(db: &sqlx::PgPool, expected: &str, next: &str, enabled: bool) {
    let mut tx = db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(48173905)")
        .execute(&mut *tx)
        .await
        .unwrap();
    let update = sqlx::query(
        "UPDATE print_grants SET epoch = $2, enabled = $3 WHERE singleton AND epoch = $1",
    )
    .bind(expected.parse::<Uuid>().unwrap())
    .bind(next.parse::<Uuid>().unwrap())
    .bind(enabled)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(update.rows_affected(), 1);
    tx.commit().await.unwrap();
}

async fn run_postgres_tool(args: &[&str]) {
    let mut command = tokio::process::Command::new("docker");
    command
        .args(["exec", &env::var("VELLUM_TEST_POSTGRES_CONTAINER").unwrap()])
        .args(args)
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(60), command.output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn set_printer_assignment(db: &sqlx::PgPool, enabled: bool) {
    let mut tx = db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(48173905)")
        .execute(&mut *tx)
        .await
        .unwrap();
    let statement = if enabled {
        "INSERT INTO agent_printers (tenant_id, site_id, agent_id, printer_id) VALUES ($1, $2, $3, 'carton-capture')"
    } else {
        "DELETE FROM agent_printers WHERE (tenant_id, site_id, agent_id, printer_id) = ($1, $2, $3, 'carton-capture')"
    };
    let result = sqlx::query(statement)
        .bind(TENANT.parse::<Uuid>().unwrap())
        .bind(SITE.parse::<Uuid>().unwrap())
        .bind(
            "40000000-0000-4000-8000-000000000001"
                .parse::<Uuid>()
                .unwrap(),
        )
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(result.rows_affected(), 1);
    tx.commit().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL and Floci Azure fixtures"]
async fn carton_workflow_survives_restarts_and_redelivery_without_reprinting() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .unwrap();
    let database_url = env::var("DATABASE_URL").unwrap();
    let db = ready(async || database::connect(&database_url, false, None).await.ok()).await;
    managed_identity_migration().await;
    MIGRATIONS.run(&db).await.unwrap();
    sqlx::raw_sql(include_str!("fixture.sql"))
        .execute(&db)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../deploy/postgresql-grants.sql"))
        .execute(&db)
        .await
        .unwrap();
    let api_password = Uuid::new_v4().to_string();
    let worker_password = Uuid::new_v4().to_string();
    sqlx::raw_sql(&format!(
        "CREATE ROLE fixture_api LOGIN PASSWORD '{api_password}'; GRANT vellum_api, vellum_agent TO fixture_api;
         CREATE ROLE fixture_worker LOGIN PASSWORD '{worker_password}'; GRANT vellum_worker TO fixture_worker;",
    ))
    .execute(&db)
    .await
    .unwrap();
    let mut api_url = reqwest::Url::parse(&database_url).unwrap();
    api_url.set_username("fixture_api").unwrap();
    api_url.set_password(Some(&api_password)).unwrap();
    let mut worker_url = api_url.clone();
    worker_url.set_username("fixture_worker").unwrap();
    worker_url.set_password(Some(&worker_password)).unwrap();
    let worker_db = database::connect(worker_url.as_str(), false, None)
        .await
        .unwrap();
    assert!(
        sqlx::query("SELECT * FROM revisions")
            .execute(&worker_db)
            .await
            .is_err()
    );
    let api_db = database::connect(api_url.as_str(), false, None)
        .await
        .unwrap();
    assert!(
        sqlx::query("UPDATE jobs SET ready_at = now()")
            .execute(&api_db)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE print_grants SET enabled = true")
            .execute(&api_db)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM agent_printers")
            .execute(&api_db)
            .await
            .is_err()
    );
    let storage = Storage::new(
        &env::var("VELLUM_BLOB_URL").unwrap(),
        &env::var("VELLUM_QUEUE_URL").unwrap(),
        None,
    )
    .unwrap();
    ready(async || storage.blobs.create(None).await.ok()).await;
    storage.queue.create(None).await.unwrap();

    let operator = Uuid::new_v4();
    let other_operator = Uuid::new_v4();
    let agent = Uuid::new_v4();
    let other_agent = Uuid::new_v4();
    let peer = Uuid::new_v4();
    let digest = |token: Uuid| {
        Sha256Digest::of(token.to_string().as_bytes())
            .as_str()
            .to_owned()
    };
    let identities = json!({
        (digest(operator)): {"kind":"human","subject":"30000000-0000-4000-8000-000000000001"},
        (digest(other_operator)): {"kind":"human","subject":"30000000-0000-4000-8000-000000000002"},
        (digest(agent)): {"kind":"agent","tenant":TENANT,"site":SITE,"id":"40000000-0000-4000-8000-000000000001"},
        (digest(other_agent)): {"kind":"agent","tenant":OTHER_TENANT,"site":OTHER_SITE,"id":"40000000-0000-4000-8000-000000000002"},
        (digest(peer)): {"kind":"agent","tenant":TENANT,"site":SITE,"id":"40000000-0000-4000-8000-000000000003"}
    });
    let app = Service::start(&identities, api_url.as_str(), Some(EPOCH)).await;
    checked(
        app.claim(agent, Uuid::new_v4()).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    grants(&db, &Uuid::nil().to_string(), EPOCH, true).await;
    let template = Template::from_json(include_bytes!("../../examples/carton-4x6.vellum")).unwrap();
    let package = RevisionPackage::new(&template).unwrap();
    let package_digest = Sha256Digest::of(&serde_json::to_vec(&package).unwrap());
    let package = serde_json::to_value(package).unwrap();
    let publish = format!("/v1/tenants/{TENANT}/revisions");
    checked(
        app.request(Method::POST, &publish, other_operator, None, Some(&package))
            .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    let first = json_value(
        app.request(Method::POST, &publish, operator, None, Some(&package))
            .await,
        StatusCode::CREATED,
    )
    .await;
    let replay = json_value(
        app.request(Method::POST, &publish, operator, None, Some(&package))
            .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(first, replay);
    assert_eq!(first["sha256"], package_digest.as_str());
    let revision = Storage::object_name(TENANT.parse().unwrap(), "revision", &package_digest);
    let mut stale = BlobClientDownloadOptions::default();
    stale.if_match = Some("\"wrong-etag\"".into());
    assert_eq!(
        storage
            .blobs
            .blob_client(&revision)
            .download(Some(stale))
            .await
            .err()
            .unwrap()
            .http_status(),
        Some(azure_core::http::StatusCode::PreconditionFailed)
    );

    let submit = format!("/v1/tenants/{TENANT}/jobs");
    let job_key = Uuid::new_v4();
    let data: Value =
        serde_json::from_str(include_str!("../../examples/carton-data.json")).unwrap();
    let request = json!({"revision_id": first["revision_id"], "site_id": SITE, "printer_id": "carton-capture", "data": data});
    let (first_request, second_request) = tokio::join!(
        app.request(
            Method::POST,
            &submit,
            operator,
            Some(job_key),
            Some(&request)
        ),
        app.request(
            Method::POST,
            &submit,
            operator,
            Some(job_key),
            Some(&request)
        ),
    );
    assert_ne!(first_request.status(), second_request.status());
    let (created, replay) = if first_request.status() == StatusCode::CREATED {
        (first_request, second_request)
    } else {
        (second_request, first_request)
    };
    let job = json_value(created, StatusCode::CREATED).await;
    assert_eq!(json_value(replay, StatusCode::OK).await, job);
    let job_id = job["job_id"].as_str().unwrap().parse::<Uuid>().unwrap();
    let job_path = format!("{submit}/{job_id}");
    let foreign_path = format!("/v1/tenants/{OTHER_TENANT}/jobs/{job_id}");
    checked(
        app.request(Method::GET, &foreign_path, other_operator, None, None)
            .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    let mut foreign = request.clone();
    foreign["site_id"] = json!(OTHER_SITE);
    checked(
        app.request(
            Method::POST,
            &format!("/v1/tenants/{OTHER_TENANT}/jobs"),
            other_operator,
            Some(job_key),
            Some(&foreign),
        )
        .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    let mut changed = request.clone();
    changed["data"]["units"]["value"] = json!(25);
    checked(
        app.request(
            Method::POST,
            &submit,
            operator,
            Some(job_key),
            Some(&changed),
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(
        json_value(
            app.request(Method::GET, &job_path, operator, None, None)
                .await,
            StatusCode::OK
        )
        .await["state"],
        "pending"
    );
    let empty_key = Uuid::new_v4();
    checked(app.claim(agent, empty_key).await, StatusCode::NO_CONTENT).await;
    drop(app);

    // Dispatch was not needed at submission. The restarted worker sends one ID.
    assert!(worker::dispatch(&worker_db, &storage).await.unwrap());
    assert!(!worker::dispatch(&worker_db, &storage).await.unwrap());
    let mut delivered = worker::receive(&storage, 1).await.unwrap();
    assert_eq!(delivered.len(), 1);
    let stale_delivery = delivered.pop().unwrap();
    let id = stale_delivery.message_id.as_deref().unwrap();
    let stale_pop = stale_delivery.pop_receipt.as_deref().unwrap();
    assert_eq!(
        stale_delivery.message_text.as_deref(),
        Some(job_id.to_string().as_str())
    );
    assert!(worker::receive(&storage, 1).await.unwrap().is_empty());
    let delivery = ready(async || worker::receive(&storage, 30).await.unwrap().pop()).await;
    assert_eq!(delivery.message_id.as_deref(), Some(id));
    assert_ne!(delivery.pop_receipt.as_deref(), Some(stale_pop));
    assert!(
        storage
            .queue
            .delete_message(id, stale_pop, None)
            .await
            .is_err()
    );
    worker::consume(&worker_db, &storage, delivery)
        .await
        .unwrap();

    let app = Service::start(&identities, api_url.as_str(), Some(EPOCH)).await;
    checked(app.claim(agent, empty_key).await, StatusCode::NO_CONTENT).await;
    checked(
        app.claim(other_agent, Uuid::new_v4()).await,
        StatusCode::NO_CONTENT,
    )
    .await;
    let key = Uuid::new_v4();
    let first_claim = json_value(app.claim(agent, key).await, StatusCode::OK).await;
    let attempt = first_claim["attempt_id"].as_str().unwrap();
    assert_eq!(
        first_claim,
        json!({
            "job_id":job_id, "attempt_id":attempt, "printer_id":"carton-capture",
            "content_format":"zpl", "content_sha256":CARTON_SHA256, "content_length":544
        })
    );
    drop(app);
    let app = Service::start(&identities, api_url.as_str(), None).await;
    checked(
        app.claim(agent, Uuid::new_v4()).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    grants(&db, EPOCH, EPOCH, false).await;
    assert_eq!(
        json_value(app.claim(agent, key).await, StatusCode::OK).await,
        first_claim
    );
    assert_eq!(
        json_value(
            app.request(Method::GET, "/v1/agent/attempts", agent, None, None)
                .await,
            StatusCode::OK
        )
        .await,
        json!([first_claim])
    );
    let payload = format!("/v1/agent/attempts/{attempt}/payload");
    let receipt = format!("/v1/agent/attempts/{attempt}/receipt");
    for denied in [other_agent, peer] {
        checked(
            app.request(Method::GET, &payload, denied, None, None).await,
            StatusCode::NOT_FOUND,
        )
        .await;
        checked(
            app.request(
                Method::PUT,
                &receipt,
                denied,
                None,
                Some(&json!({"outcome":"accepted"})),
            )
            .await,
            StatusCode::NOT_FOUND,
        )
        .await;
    }
    let captured = checked(
        app.request(Method::GET, &payload, agent, None, None).await,
        StatusCode::OK,
    )
    .await
    .bytes()
    .await
    .unwrap();
    let mut capture_file = tempfile::tempfile().unwrap();
    capture_file.write_all(&captured).unwrap();
    capture_file.sync_all().unwrap();
    assert_eq!(captured.len(), 544);
    assert_eq!(Sha256Digest::of(&captured).as_str(), CARTON_SHA256);
    checked(
        app.request(
            Method::PUT,
            &receipt,
            agent,
            None,
            Some(&json!({"outcome":"captured"})),
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
    drop(app);
    let old = Service::start(&identities, api_url.as_str(), Some(EPOCH)).await;
    grants(&db, EPOCH, NEXT_EPOCH, true).await;
    checked(
        old.claim(agent, Uuid::new_v4()).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    drop(old);
    let app = Service::start(&identities, api_url.as_str(), Some(NEXT_EPOCH)).await;
    checked(
        app.request(
            Method::PUT,
            &receipt,
            agent,
            None,
            Some(&json!({"outcome":"captured"})),
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
    checked(
        app.request(
            Method::PUT,
            &receipt,
            agent,
            None,
            Some(&json!({"outcome":"uncertain"})),
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    checked(
        app.request(Method::GET, &payload, agent, None, None).await,
        StatusCode::CONFLICT,
    )
    .await;

    let unknown = json_value(
        app.request(
            Method::POST,
            &submit,
            operator,
            Some(Uuid::new_v4()),
            Some(&changed),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let unknown_job = unknown["job_id"].as_str().unwrap();
    assert!(worker::dispatch(&worker_db, &storage).await.unwrap());
    storage.enqueue(job_id).await.unwrap();
    for message in worker::receive(&storage, 30).await.unwrap() {
        worker::consume(&worker_db, &storage, message)
            .await
            .unwrap();
    }
    let uncertain = json_value(app.claim(agent, Uuid::new_v4()).await, StatusCode::OK).await;
    assert_eq!(uncertain["job_id"], unknown["job_id"]);
    let uncertain_attempt = uncertain["attempt_id"].as_str().unwrap();
    let unknown_path = format!("{submit}/{unknown_job}");
    assert_eq!(
        json_value(
            app.request(Method::GET, &unknown_path, operator, None, None)
                .await,
            StatusCode::OK
        )
        .await["state"],
        "held"
    );
    checked(
        app.claim(peer, Uuid::new_v4()).await,
        StatusCode::NO_CONTENT,
    )
    .await;
    let uncertain_receipt = format!("/v1/agent/attempts/{uncertain_attempt}/receipt");
    checked(
        app.request(
            Method::PUT,
            &uncertain_receipt,
            agent,
            None,
            Some(&json!({"outcome":"uncertain"})),
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
    let missing_job = Uuid::new_v4();
    storage.enqueue(missing_job).await.unwrap();
    let poison = worker::receive(&storage, 30).await.unwrap().pop().unwrap();
    worker::consume(&worker_db, &storage, poison).await.unwrap();
    assert!(worker::receive(&storage, 1).await.unwrap().is_empty());

    drop(app);
    let app = Service::start(&identities, api_url.as_str(), Some(NEXT_EPOCH)).await;
    assert_eq!(
        json_value(
            app.request(Method::GET, &unknown_path, operator, None, None)
                .await,
            StatusCode::OK
        )
        .await["state"],
        "uncertain"
    );
    assert_eq!(
        json_value(
            app.request(Method::GET, &job_path, operator, None, None)
                .await,
            StatusCode::OK
        )
        .await["state"],
        "captured"
    );
    checked(
        app.claim(agent, Uuid::new_v4()).await,
        StatusCode::NO_CONTENT,
    )
    .await;
    checked(
        app.claim(peer, Uuid::new_v4()).await,
        StatusCode::NO_CONTENT,
    )
    .await;

    let events: Vec<String> = sqlx::query_scalar("SELECT action FROM audit ORDER BY id")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(
        events,
        [
            "revision_published",
            "job_submitted",
            "attempt_granted",
            "receipt_recorded",
            "job_submitted",
            "attempt_granted",
            "receipt_recorded"
        ]
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT reason FROM failed_messages")
            .fetch_one(&db)
            .await
            .unwrap(),
        "missing_job"
    );

    let revocation_job = json_value(
        app.request(
            Method::POST,
            &submit,
            operator,
            Some(Uuid::new_v4()),
            Some(&request),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    assert!(worker::dispatch(&worker_db, &storage).await.unwrap());
    let message = worker::receive(&storage, 30).await.unwrap().pop().unwrap();
    worker::consume(&worker_db, &storage, message)
        .await
        .unwrap();

    // The pinned attempt and its receipt survive deletion of a live route
    // assignment, while the revoked agent cannot grant new work on that route.
    set_printer_assignment(&db, false).await;
    checked(
        app.claim(agent, Uuid::new_v4()).await,
        StatusCode::NO_CONTENT,
    )
    .await;
    checked(
        app.request(
            Method::PUT,
            &receipt,
            agent,
            None,
            Some(&json!({"outcome":"captured"})),
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
    let next = json_value(app.claim(peer, Uuid::new_v4()).await, StatusCode::OK).await;
    assert_eq!(next["job_id"], revocation_job["job_id"]);
    let peer_receipt = format!(
        "/v1/agent/attempts/{}/receipt",
        next["attempt_id"].as_str().unwrap()
    );
    checked(
        app.request(
            Method::PUT,
            &peer_receipt,
            peer,
            None,
            Some(&json!({"outcome":"captured"})),
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
    set_printer_assignment(&db, true).await;

    // Snapshot the sent outbox before the worker's readiness commit. Lose the
    // queue message while leaving Floci's blobs intact. No agent has the
    // restore fixture route, so the pending job cannot have left this service.
    let mut restore_request = request.clone();
    restore_request["printer_id"] = json!("carton-restore");
    let pending = json_value(
        app.request(
            Method::POST,
            &submit,
            operator,
            Some(Uuid::new_v4()),
            Some(&restore_request),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let pending = pending["job_id"].as_str().unwrap();
    assert!(worker::dispatch(&worker_db, &storage).await.unwrap());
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
    let message = worker::receive(&storage, 30).await.unwrap().pop().unwrap();
    worker::consume(&worker_db, &storage, message)
        .await
        .unwrap();
    assert!(worker::receive(&storage, 1).await.unwrap().is_empty());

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
    let mut restore_url = reqwest::Url::parse(&database_url).unwrap();
    restore_url.set_path("/vellum_restore_fixture");
    let restored = database::connect(restore_url.as_str(), false, None)
        .await
        .unwrap();
    grants(&restored, NEXT_EPOCH, RESTORE_EPOCH, false).await;
    let state: (bool, bool) = sqlx::query_as(
        "SELECT o.sent_at IS NOT NULL, j.ready_at IS NULL FROM jobs j JOIN outbox o ON o.job_id = j.id WHERE j.id = $1",
    )
    .bind(pending.parse::<Uuid>().unwrap())
    .fetch_one(&restored).await.unwrap();
    assert_eq!(state, (true, true));
    let recovery_password = Uuid::new_v4().to_string();
    sqlx::raw_sql(&format!(
        "CREATE ROLE fixture_recovery LOGIN PASSWORD '{recovery_password}'; GRANT vellum_recovery TO fixture_recovery;",
    ))
    .execute(&restored).await.unwrap();
    restore_url.set_username("fixture_recovery").unwrap();
    restore_url.set_password(Some(&recovery_password)).unwrap();
    let recover = async |job: &str, epoch: &str, hash: &str| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_vellum-service"));
        command
            .args([
                "recover-job",
                job,
                epoch,
                hash,
                OPERATOR_ID,
                "fixture/journals-reconciled",
            ])
            .env("DATABASE_URL", restore_url.as_str())
            .kill_on_drop(true);
        tokio::time::timeout(Duration::from_secs(30), command.output())
            .await
            .unwrap()
            .unwrap()
    };
    for job in [job["job_id"].as_str().unwrap(), unknown_job] {
        assert!(
            !recover(job, RESTORE_EPOCH, CARTON_SHA256)
                .await
                .status
                .success()
        );
    }
    assert!(
        !recover(pending, NEXT_EPOCH, CARTON_SHA256)
            .await
            .status
            .success()
    );
    let wrong_digest = Sha256Digest::of(b"wrong output");
    assert!(
        !recover(pending, RESTORE_EPOCH, wrong_digest.as_str())
            .await
            .status
            .success()
    );
    let recovered = recover(pending, RESTORE_EPOCH, CARTON_SHA256).await;
    assert!(
        recovered.status.success(),
        "{}",
        String::from_utf8_lossy(&recovered.stderr)
    );
    assert!(
        !recover(pending, RESTORE_EPOCH, CARTON_SHA256)
            .await
            .status
            .success()
    );
    let completion: (Uuid, String, bool) = sqlx::query_as(
        "SELECT r.job_id, r.evidence_ref, (j.ready_at IS NOT NULL)
         FROM restore_recoveries r JOIN jobs j ON j.id = r.job_id WHERE r.epoch = $1",
    )
    .bind(RESTORE_EPOCH.parse::<Uuid>().unwrap())
    .fetch_one(&restored)
    .await
    .unwrap();
    assert_eq!(
        completion,
        (
            pending.parse().unwrap(),
            "fixture/journals-reconciled".into(),
            true
        )
    );
    assert!(worker::receive(&storage, 1).await.unwrap().is_empty());

    if let Some(hook) = env::var_os("VELLUM_FIXTURE_HOOK") {
        let _worker = Process(
            Command::new(env!("CARGO_BIN_EXE_vellum-service"))
                .arg("worker")
                .env("DATABASE_URL", worker_url.as_str())
                .spawn()
                .unwrap(),
        );
        let mut hook = tokio::process::Command::new(hook);
        for key in [
            "DATABASE_URL",
            "VELLUM_TLS_DATABASE_URL",
            "VELLUM_TEST_IDENTITY_TOKEN",
            "VELLUM_TEST_POSTGRES_CONTAINER",
        ] {
            hook.env_remove(key);
        }
        hook.env("VELLUM_FIXTURE_API_URL", &app.base)
            .env("VELLUM_FIXTURE_OPERATOR_TOKEN", operator.to_string())
            .env("VELLUM_FIXTURE_AGENT_TOKEN", agent.to_string())
            .env("VELLUM_FIXTURE_PUBLICATION", first.to_string())
            .env("VELLUM_FIXTURE_TENANT_ID", TENANT)
            .env("VELLUM_FIXTURE_SITE_ID", SITE)
            .env("VELLUM_FIXTURE_PRINTER_ID", "carton-capture")
            .kill_on_drop(true);
        assert!(
            tokio::time::timeout(Duration::from_secs(90), hook.status())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}
