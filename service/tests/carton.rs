use std::{
    env,
    io::Write,
    net::{SocketAddr, TcpListener},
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
use tracing::instrument::WithSubscriber;
use uuid::Uuid;
use vellum_service::{
    MIGRATIONS, database,
    storage::{Storage, init_http_tls},
    telemetry::{QueueSample, queue_sample},
    worker,
};

#[path = "carton/analysis.rs"]
mod analysis;
#[path = "carton/faults.rs"]
mod faults;
#[path = "carton/offline.rs"]
mod offline;
#[path = "carton/production.rs"]
mod production;
#[path = "carton/release.rs"]
mod release;
#[path = "carton/release_browser.rs"]
mod release_browser;
#[path = "carton/restore.rs"]
mod restore;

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
        Self::start_logged(identities, database_url, epoch, None).await
    }

    async fn start_logged(
        identities: &Value,
        database_url: &str,
        epoch: Option<&str>,
        log: Option<&tempfile::NamedTempFile>,
    ) -> Self {
        let address = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        Self::start_at(identities, database_url, epoch, address, log).await
    }

    async fn start_at(
        identities: &Value,
        database_url: &str,
        epoch: Option<&str>,
        address: SocketAddr,
        log: Option<&tempfile::NamedTempFile>,
    ) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_vellum-service"));
        command
            .arg("api")
            .env("DATABASE_URL", database_url)
            .env("VELLUM_LISTEN", address.to_string())
            .env("VELLUM_LOCAL_IDENTITIES", identities.to_string());
        if let Some(log) = log {
            command.stdout(log.reopen().unwrap());
        }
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

fn events(log: &tempfile::NamedTempFile, event: &str) -> Vec<Value> {
    serde_json::Deserializer::from_reader(log.reopen().unwrap())
        .into_iter::<Value>()
        .map(|line| line.unwrap()["fields"].clone())
        .filter(|fields| fields["event"] == event)
        .collect()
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
    let handoff = env::var_os("VELLUM_HANDOFF_AGENT_BIN");
    #[cfg(not(target_os = "linux"))]
    assert!(handoff.is_none(), "handoff requires Linux");
    if let Some(binary) = &handoff {
        assert!(
            std::path::Path::new(binary).is_file(),
            "missing handoff CLI"
        );
        for other in [
            "VELLUM_OFFLINE_AGENT_BIN",
            "VELLUM_ROUTE_FIXTURE",
            "VELLUM_PRODUCTION_FIXTURE",
            "VELLUM_COUNTER_HANDOFF_BIN",
            "VELLUM_BATCH_INTAKE_BIN",
            "VELLUM_FIXTURE_HOOK",
            "VELLUM_RELEASE_FIXTURE_HOOK",
            "VELLUM_TEST_ADMIN_DATABASE_URL",
        ] {
            assert!(
                env::var_os(other).is_none(),
                "handoff conflicts with {other}"
            );
        }
    }
    let production_enabled = env::var_os("VELLUM_PRODUCTION_FIXTURE").is_some();
    if production_enabled && env::var_os("VELLUM_OFFLINE_AGENT_BIN").is_some() {
        #[cfg(not(target_os = "linux"))]
        panic!("the joined offline fixture requires Linux");
        for binary in ["VELLUM_COUNTER_HANDOFF_BIN", "VELLUM_BATCH_INTAKE_BIN"] {
            assert!(std::path::Path::new(&env::var_os(binary).expect(binary)).is_file());
        }
        for excluded in [
            "VELLUM_FIXTURE_HOOK",
            "VELLUM_RELEASE_FIXTURE_HOOK",
            "VELLUM_ROUTE_FIXTURE",
            "VELLUM_HANDOFF_AGENT_BIN",
        ] {
            assert!(env::var_os(excluded).is_none(), "unexpected {excluded}");
        }
    }
    init_http_tls();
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
    assert_eq!(
        queue_sample(&worker_db).await.unwrap(),
        QueueSample {
            logical_queue_depth: 0,
            oldest_uncompleted_age_seconds: None,
            oldest_pending_outbox_age_seconds: None,
        }
    );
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
    let capture_assignments = async || {
        sqlx::query_as::<_, (Uuid, bool)>(
            "SELECT p.agent_id, a.enabled FROM agent_printers p JOIN agents a
             ON (a.tenant_id, a.site_id, a.id) = (p.tenant_id, p.site_id, p.agent_id)
             WHERE p.tenant_id=$1 AND p.site_id=$2 AND p.printer_id='carton-capture'
             ORDER BY p.agent_id",
        )
        .bind(TENANT.parse::<Uuid>().unwrap())
        .bind(SITE.parse::<Uuid>().unwrap())
        .fetch_all(&api_db)
        .await
        .unwrap()
    };
    let expected_assignments = [
        (
            "40000000-0000-4000-8000-000000000001"
                .parse::<Uuid>()
                .unwrap(),
            true,
        ),
        (
            "40000000-0000-4000-8000-000000000003"
                .parse::<Uuid>()
                .unwrap(),
            true,
        ),
    ];
    assert_eq!(capture_assignments().await, expected_assignments);
    // The local fixture login inherits both roles. Only the API administers routes.
    let delete_privileges: (bool, bool) = sqlx::query_as(
        "SELECT has_table_privilege('vellum_api', 'public.agent_printers', 'DELETE'),
                has_table_privilege('vellum_agent', 'public.agent_printers', 'DELETE')",
    )
    .fetch_one(&api_db)
    .await
    .unwrap();
    assert_eq!(delete_privileges, (true, false));
    assert_eq!(capture_assignments().await, expected_assignments);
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
    let authors = release::Actors {
        unassigned: Uuid::new_v4(),
        author: Uuid::new_v4(),
        reviewer: Uuid::new_v4(),
        publisher: Uuid::new_v4(),
    };
    let digest = |token: Uuid| {
        Sha256Digest::of(token.to_string().as_bytes())
            .as_str()
            .to_owned()
    };
    let mut identities = json!({
        (digest(operator)): {"kind":"human","subject":"30000000-0000-4000-8000-000000000001"},
        (digest(other_operator)): {"kind":"human","subject":"30000000-0000-4000-8000-000000000002"},
        (digest(agent)): {"kind":"agent","tenant":TENANT,"site":SITE,"id":"40000000-0000-4000-8000-000000000001"},
        (digest(authors.author)): {"kind":"human","subject":release::AUTHOR_ID},
        (digest(authors.unassigned)): {"kind":"human","subject":release::UNASSIGNED_ID},
        (digest(authors.reviewer)): {"kind":"human","subject":release::REVIEWER_ID},
        (digest(authors.publisher)): {"kind":"human","subject":release::PUBLISHER_ID},
        (digest(other_agent)): {"kind":"agent","tenant":OTHER_TENANT,"site":OTHER_SITE,"id":"40000000-0000-4000-8000-000000000002"},
        (digest(peer)): {"kind":"agent","tenant":TENANT,"site":SITE,"id":"40000000-0000-4000-8000-000000000003"}
    });
    let initial_log = tempfile::NamedTempFile::new().unwrap();
    let app = Service::start_logged(
        &identities,
        api_url.as_str(),
        Some(EPOCH),
        Some(&initial_log),
    )
    .await;
    checked(
        app.claim(Uuid::new_v4(), Uuid::new_v4()).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    checked(
        app.request(Method::GET, "/v1/agent/attempts", peer, None, None)
            .await,
        StatusCode::OK,
    )
    .await;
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
    let stale = BlobClientDownloadOptions {
        if_match: Some("\"wrong-etag\"".into()),
        ..Default::default()
    };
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
    assert_eq!(
        events(&initial_log, "agent_heartbeat"),
        [json!({"event":"agent_heartbeat","agent_id":"40000000-0000-4000-8000-000000000001"})]
    );
    let pending = queue_sample(&worker_db).await.unwrap();
    assert_eq!(pending.logical_queue_depth, 1);
    assert!(pending.oldest_uncompleted_age_seconds.is_some());
    assert!(pending.oldest_pending_outbox_age_seconds.is_some());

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
    let worker_log = tempfile::NamedTempFile::new().unwrap();
    let logger = tracing::Dispatch::new(
        tracing_subscriber::fmt()
            .json()
            .with_writer(worker_log.reopen().unwrap())
            .finish(),
    );
    async {
        worker::consume(&worker_db, &storage, delivery)
            .await
            .unwrap();
        storage.enqueue(job_id).await.unwrap();
        let duplicate = worker::receive(&storage, 30).await.unwrap().pop().unwrap();
        worker::consume(&worker_db, &storage, duplicate)
            .await
            .unwrap();
    }
    .with_subscriber(logger)
    .await;
    let measurements = events(&worker_log, "ready_latency");
    assert_eq!(measurements.len(), 1);
    assert!(measurements[0]["ready_latency_seconds"].as_f64().unwrap() >= 0.0);
    assert_eq!(measurements[0].as_object().unwrap().len(), 2);
    assert_eq!(
        queue_sample(&worker_db)
            .await
            .unwrap()
            .oldest_pending_outbox_age_seconds,
        None
    );
    println!("telemetry_case=worker_readiness deliveries=2 events=1");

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
    let committed_log = tempfile::NamedTempFile::new().unwrap();
    let app =
        Service::start_logged(&identities, api_url.as_str(), None, Some(&committed_log)).await;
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
    assert_eq!(
        events(&committed_log, "receipt_committed"),
        [json!({"event":"receipt_committed","outcome":"captured"})]
    );
    let old = Service::start(&identities, api_url.as_str(), Some(EPOCH)).await;
    grants(&db, EPOCH, NEXT_EPOCH, true).await;
    checked(
        old.claim(agent, Uuid::new_v4()).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    drop(old);
    let replay_log = tempfile::NamedTempFile::new().unwrap();
    let app = Service::start_logged(
        &identities,
        api_url.as_str(),
        Some(NEXT_EPOCH),
        Some(&replay_log),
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
    assert!(events(&replay_log, "receipt_committed").is_empty());
    println!("telemetry_case=receipt_replay first_commit_events=1 replay_and_conflict_events=0");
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

    // Dedicated run: the restore scenario below adds other work for this peer.
    #[cfg(target_os = "linux")]
    if env::var_os("VELLUM_ROUTE_FIXTURE").is_some() {
        for phase in [
            "VELLUM_PRODUCTION_FIXTURE",
            "VELLUM_OFFLINE_AGENT_BIN",
            "VELLUM_FIXTURE_HOOK",
        ] {
            assert!(
                env::var_os(phase).is_none(),
                "route fixture requires its own run"
            );
        }
        assert_eq!(capture_assignments().await, expected_assignments);
        offline::routing::verify(
            &app,
            &db,
            &worker_db,
            &storage,
            &authors,
            operator,
            [agent, peer, other_agent],
        )
        .await;
        return;
    }

    restore::verify(
        app,
        restore::Fixture {
            storage: &storage,
            worker: &worker_db,
            database_url: &database_url,
            api_url: &api_url,
            worker_url: &worker_url,
            identities: &identities,
            operator,
            peer,
            jobs_path: &submit,
            request: &request,
            captured: &job,
            captured_key: job_key,
            uncertain_job: unknown_job,
        },
    )
    .await;
    let browser = release_browser::Hook::configure(&mut identities);
    let app = Service::start(&identities, api_url.as_str(), Some(NEXT_EPOCH)).await;
    faults::verify(faults::Fixture {
        app: &app,
        db: &db,
        storage: &storage,
        worker_db: &worker_db,
        worker_url: &worker_url,
        operator,
        other_agent,
        jobs_path: &submit,
        request: &request,
    })
    .await;
    release::verify(
        &app,
        &db,
        &api_url,
        &worker_url,
        other_operator,
        &authors,
        &template,
    )
    .await;
    analysis::verify(&app, &db, &storage, &authors, operator, agent).await;
    if let Some(browser) = browser {
        browser.verify(&app, &db, &package).await;
    }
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
    drop(app);
    let batch = if production_enabled {
        Some(
            production::verify(&production::Fixture {
                db: &db,
                worker_db: &worker_db,
                storage: &storage,
                api_url: api_url.as_str(),
                identities: &identities,
                operator,
                agent,
                other_operator,
            })
            .await,
        )
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let _ = batch;
    #[cfg(target_os = "linux")]
    if let Some(binary) = handoff
        .as_ref()
        .or(env::var_os("VELLUM_OFFLINE_AGENT_BIN").as_ref())
    {
        offline::verify(&offline::Fixture {
            handoff: handoff.is_some(),
            binary: std::path::Path::new(binary),
            db: &db,
            api_url: api_url.as_str(),
            identities: &identities,
            actors: &authors,
            operator: other_operator,
            agent: other_agent,
            other_site: agent,
        })
        .await;
        if let Some(batch) = batch {
            batch.reconcile(&db).await;
        }
    }
}
