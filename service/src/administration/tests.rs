use std::{env, process::Command, str::FromStr};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use reqwest::{Client, Method, Response, StatusCode, Url};
use sqlx::{PgPool, postgres::PgConnectOptions};
use time::format_description::well_known::Rfc3339;
use tokio::{net::TcpListener, task::JoinHandle};

use super::*;
mod analysis;
mod fleet;
use crate::{
    MIGRATIONS,
    api::{Surface, router},
    auth::{Auth, Entra},
    storage::{Storage, init_http_tls},
};

const TENANT: &str = "10000000-0000-4000-8000-000000000001";
const OTHER_TENANT: &str = "10000000-0000-4000-8000-000000000002";
const SITE: &str = "20000000-0000-4000-8000-000000000001";
const OTHER_SITE: &str = "20000000-0000-4000-8000-000000000002";
const SIBLING_SITE: &str = "20000000-0000-4000-8000-000000000003";
const JOB: &str = "50000000-0000-4000-8000-000000000001";
const SIBLING_JOB: &str = "50000000-0000-4000-8000-000000000002";
const OTHER_JOB: &str = "50000000-0000-4000-8000-000000000003";

struct Issuer {
    tenant: Uuid,
    audience: Uuid,
    key: EncodingKey,
}

impl Issuer {
    fn fixture() -> (Self, Auth) {
        let tenant = Uuid::new_v4();
        let audience = Uuid::new_v4();
        let directory = tempfile::tempdir().unwrap();
        let key_path = directory.path().join("fixture-key.pem");
        let generation = Command::new("openssl")
            .args(["genpkey", "-algorithm", "RSA", "-out"])
            .arg(&key_path)
            .output()
            .unwrap();
        assert!(
            generation.status.success(),
            "could not generate synthetic signing key"
        );
        let rsa = |arguments: &[&str]| {
            let output = Command::new("openssl")
                .args(["rsa", "-in"])
                .arg(&key_path)
                .args(arguments)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "could not read synthetic signing key"
            );
            output.stdout
        };
        let modulus = String::from_utf8(rsa(&["-noout", "-modulus"])).unwrap();
        let modulus = modulus.trim().strip_prefix("Modulus=").unwrap();
        let modulus: Vec<_> = (0..modulus.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&modulus[index..index + 2], 16).unwrap())
            .collect();
        let keys = serde_json::from_value(json!({"keys":[{
            "kty":"RSA", "alg":"RS256", "kid":"fixture",
            "n":URL_SAFE_NO_PAD.encode(modulus), "e":"AQAB"
        }]}))
        .unwrap();
        let key = EncodingKey::from_rsa_der(&rsa(&["-traditional", "-outform", "DER"]));
        (
            Self {
                tenant,
                audience,
                key,
            },
            Entra::test_authority(tenant, audience, keys),
        )
    }

    fn token(&self, subject: Uuid, claim: Value) -> String {
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some("fixture".into());
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let mut payload = json!({
            "iss":format!("https://login.microsoftonline.com/{}/v2.0", self.tenant),
            "aud":self.audience, "tid":self.tenant, "oid":subject,
            "nbf":now - 10, "exp":now + 600
        });
        payload
            .as_object_mut()
            .unwrap()
            .extend(claim.as_object().unwrap().clone());
        encode(&header, &payload, &self.key).unwrap()
    }
}

struct Service {
    app: App,
    url: Url,
    client: Client,
    server: JoinHandle<()>,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Service {
    async fn start(db: PgPool, auth: Auth, surface: Surface, epoch: Uuid) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let storage = Storage::new(
            "http://127.0.0.1:1/unused/revisions",
            "http://127.0.0.1:1/unused/jobs",
            None,
        )
        .unwrap();
        let app = App {
            db,
            storage,
            auth,
            claim_epoch: Some(epoch),
        };
        let routes = router(app.clone(), surface, None);
        let server = tokio::spawn(async move {
            axum::serve(listener, routes).await.unwrap();
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap();
        Self {
            app,
            url,
            client,
            server,
        }
    }

    fn path(&self, path: &str) -> Url {
        self.url.join(path).unwrap()
    }

    async fn change(&self, token: &str, tenant: &str, change: Value) -> Response {
        self.client
            .post(self.path(&format!("/v1/tenants/{tenant}/admin/identities")))
            .bearer_auth(token)
            .json(&change)
            .send()
            .await
            .unwrap()
    }

    async fn job(&self, token: &str, tenant: &str, job: &str) -> StatusCode {
        self.client
            .get(self.path(&format!("/v1/tenants/{tenant}/jobs/{job}")))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status()
    }

    async fn agent(&self, token: &str, pin: &Sha256Digest, method: Method, path: &str) -> Response {
        self.client
            .request(method, self.path(path))
            .bearer_auth(token)
            .header("X-Forwarded-Client-Cert", format!("Hash={}", pin.as_str()))
            .header("Idempotency-Key", Uuid::new_v4().to_string())
            .send()
            .await
            .unwrap()
    }

    async fn export(
        &self,
        token: &str,
        scope: &str,
        from: OffsetDateTime,
        to: OffsetDateTime,
        after: Option<(&str, &str)>,
    ) -> Response {
        let mut url = self.path(&format!("/v1/tenants/{scope}/audit"));
        url.query_pairs_mut()
            .append_pair("from", &from.format(&Rfc3339).unwrap())
            .append_pair("to", &to.format(&Rfc3339).unwrap());
        if let Some((time, event)) = after {
            url.query_pairs_mut()
                .append_pair("after_time", time)
                .append_pair("after_event", event);
        }
        self.client
            .get(url)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
    }
}

async fn expect_status(response: Response, status: StatusCode) -> Response {
    let actual = response.status();
    if actual != status {
        let path = response.url().path().to_owned();
        let _ = response.bytes().await;
        panic!("on {path}: expected {status}, got {actual}");
    }
    response
}

async fn success(response: Response, expected_change: bool) {
    let body: Value = expect_status(response, StatusCode::OK)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(body, json!({"changed":expected_change}));
}

// A warm test binary can start before the disposable container accepts TCP.
// Probe the actual mapped port and login. Never retry bad credentials, a wrong
// database, a nonempty fixture, migration failures or test assertions.
async fn ready_database(options: &PgConnectOptions) -> PgPool {
    use std::{io::ErrorKind, time::Duration};

    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match PgPool::connect_with(options.clone()).await {
                Ok(db) => return db,
                Err(sqlx::Error::Io(error))
                    if matches!(
                        error.kind(),
                        ErrorKind::ConnectionRefused
                            | ErrorKind::ConnectionReset
                            | ErrorKind::ConnectionAborted
                            | ErrorKind::UnexpectedEof
                            | ErrorKind::BrokenPipe
                    ) => {}
                Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("57P03") => {}
                Err(error) => panic!("disposable PostgreSQL connection failed: {error}"),
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("disposable PostgreSQL did not accept connections within 30 seconds")
}

async fn setup() -> (PgPool, PgPool, PgPool, Uuid) {
    init_http_tls();
    let url =
        env::var("VELLUM_TEST_ADMIN_DATABASE_URL").expect("a disposable F09 database is required");
    let parsed = Url::parse(&url).unwrap();
    assert_eq!(parsed.host_str(), Some("127.0.0.1"));
    assert_eq!(parsed.path(), "/vellum_admin_fixture");
    let options = PgConnectOptions::from_str(&url).unwrap();
    let db = ready_database(&options).await;
    let empty: bool =
        sqlx::query_scalar("SELECT NOT EXISTS (SELECT FROM pg_tables WHERE schemaname = 'public')")
            .fetch_one(&db)
            .await
            .unwrap();
    assert!(
        empty,
        "this test requires an empty disposable fixture database"
    );
    // Exercise a real upgrade with existing work roles, not just an empty
    // schema. The separate carton fixture exercises a fresh installation.
    {
        use sqlx::migrate::Migrate;
        let mut connection = db.acquire().await.unwrap();
        connection.ensure_migrations_table().await.unwrap();
        for migration in MIGRATIONS.iter().take_while(|m| m.version < 11) {
            connection.apply(migration).await.unwrap();
        }
    }
    sqlx::raw_sql(include_str!("../../tests/fixture.sql"))
        .execute(&db)
        .await
        .unwrap();
    let grants = async || {
        sqlx::query_as::<_, (Uuid, Uuid, String)>(
            "SELECT tenant_id, subject, role FROM memberships ORDER BY tenant_id, subject, role",
        )
        .fetch_all(&db)
        .await
        .unwrap()
    };
    let before = grants().await;
    assert!(!before.is_empty());
    MIGRATIONS.run(&db).await.unwrap();
    assert_eq!(grants().await, before);
    sqlx::raw_sql(include_str!("../../deploy/postgresql-grants.sql"))
        .execute(&db)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("admin_fixture.sql"))
        .execute(&db)
        .await
        .unwrap();
    let connect = async |role: &str| {
        let password = Uuid::new_v4();
        let login = format!("{role}_admin_fixture_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE ROLE {login} LOGIN PASSWORD '{password}'"))
            .execute(&db)
            .await
            .expect("create synthetic fixture login");
        sqlx::query(&format!("GRANT {role} TO {login}"))
            .execute(&db)
            .await
            .unwrap();
        let pool = PgPool::connect_with(
            options
                .clone()
                .username(&login)
                .password(&password.to_string()),
        )
        .await
        .expect("connect as synthetic runtime role");
        let login_check: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(login_check, login);
        pool
    };
    let api = connect("vellum_api").await;
    let agent = connect("vellum_agent").await;
    let epoch = Uuid::new_v4();
    sqlx::query("UPDATE print_grants SET epoch = $1, enabled = true WHERE singleton")
        .bind(epoch)
        .execute(&db)
        .await
        .unwrap();
    (db, api, agent, epoch)
}

#[tokio::test]
#[ignore = "requires the bounded F09 disposable PostgreSQL slot"]
async fn enterprise_administration_over_http() {
    let (db, api_pool, agent_pool, epoch) = setup().await;
    let (issuer, auth) = Issuer::fixture();
    let api = Service::start(api_pool, auth.clone(), Surface::Api, epoch).await;
    let agents = Service::start(agent_pool, auth, Surface::Agent, epoch).await;
    let tenant = TENANT.parse::<Uuid>().unwrap();
    let admin = Uuid::new_v4();
    let auditor = Uuid::new_v4();
    let tenant_auditor = Uuid::new_v4();
    let operator = Uuid::new_v4();
    for (subject, role) in [
        (admin, "identity_admin"),
        (auditor, "audit_site"),
        (tenant_auditor, "audit_tenant"),
    ] {
        sqlx::query("INSERT INTO memberships (tenant_id, subject, role) VALUES ($1, $2, $3)")
            .bind(tenant)
            .bind(subject)
            .bind(role)
            .execute(&db)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO site_auditors (tenant_id, site_id, subject) VALUES ($1, $2, $3)")
        .bind(tenant)
        .bind(SITE.parse::<Uuid>().unwrap())
        .bind(auditor)
        .execute(&db)
        .await
        .unwrap();
    let admin_token = issuer.token(admin, json!({"scp":"Administration.Manage Audit.Export"}));
    let admin_wrong_scope = issuer.token(admin, json!({"scp":"Jobs.Operate"}));
    let auditor_token = issuer.token(
        auditor,
        json!({"scp":"Audit.Export Administration.Manage Jobs.Operate"}),
    );
    let tenant_auditor_token = issuer.token(tenant_auditor, json!({"scp":"Audit.Export"}));
    let operator_token = issuer.token(operator, json!({"scp":"Jobs.Operate Revisions.Publish"}));
    let operator_role =
        json!({"operation":"role","subject":operator,"role":"operate","assigned":true});
    let site_assignment =
        json!({"operation":"operator_site","subject":operator,"site":SITE,"assigned":true});
    expect_status(
        api.change(&admin_wrong_scope, TENANT, operator_role.clone())
            .await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    expect_status(
        api.change(&auditor_token, TENANT, operator_role.clone())
            .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    expect_status(
        api.change(&admin_token, OTHER_TENANT, operator_role.clone())
            .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    expect_status(
        api.change(
            &admin_token,
            TENANT,
            json!({
                "operation":"role","subject":admin,"role":"operate","assigned":true
            }),
        )
        .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    let wrong_directory = issuer.token(
        admin,
        json!({
            "scp":"Administration.Manage", "tid":Uuid::new_v4()
        }),
    );
    expect_status(
        api.change(&wrong_directory, TENANT, operator_role.clone())
            .await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    expect_status(
        api.change(
            &admin_token,
            TENANT,
            json!({
                "operation":"role","subject":operator,"role":"identity_admin","assigned":true
            }),
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    expect_status(
        api.change(&admin_token, TENANT, site_assignment.clone())
            .await,
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(
        api.job(&operator_token, TENANT, JOB).await,
        StatusCode::FORBIDDEN
    );
    success(
        api.change(&admin_token, TENANT, operator_role.clone())
            .await,
        true,
    )
    .await;
    success(api.change(&admin_token, TENANT, operator_role).await, false).await;
    assert_eq!(
        api.job(&operator_token, TENANT, JOB).await,
        StatusCode::NOT_FOUND
    );
    success(
        api.change(&admin_token, TENANT, site_assignment.clone())
            .await,
        true,
    )
    .await;
    expect_status(
        api.change(
            &admin_token,
            TENANT,
            json!({
                "operation":"operator_site","subject":operator,"site":OTHER_SITE,"assigned":true
            }),
        )
        .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(api.job(&operator_token, TENANT, JOB).await, StatusCode::OK);
    assert_eq!(
        api.job(&operator_token, TENANT, SIBLING_JOB).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        api.job(&operator_token, OTHER_TENANT, OTHER_JOB).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        api.job(&auditor_token, TENANT, JOB).await,
        StatusCode::FORBIDDEN
    );
    success(
        api.change(
            &admin_token,
            TENANT,
            json!({"operation":"revoke_human","subject":operator}),
        )
        .await,
        true,
    )
    .await;
    assert_eq!(
        api.job(&operator_token, TENANT, JOB).await,
        StatusCode::FORBIDDEN
    );
    // Giving back the role alone must not revive a revoked site's assignment.
    success(
        api.change(
            &admin_token,
            TENANT,
            json!({
                "operation":"role","subject":operator,"role":"operate","assigned":true
            }),
        )
        .await,
        true,
    )
    .await;
    assert_eq!(
        api.job(&operator_token, TENANT, JOB).await,
        StatusCode::NOT_FOUND
    );

    let agent = Uuid::new_v4();
    let principal = Uuid::new_v4();
    let agent_token = issuer.token(principal, json!({"idtyp":"app","roles":["Jobs.Agent"]}));
    let wrong_agent = issuer.token(
        Uuid::new_v4(),
        json!({"idtyp":"app","roles":["Jobs.Agent"]}),
    );
    let first_pin = Sha256Digest::of(b"first synthetic leaf");
    let second_pin = Sha256Digest::of(b"second synthetic leaf");
    let until = (OffsetDateTime::now_utc() + Duration::days(1))
        .format(&Rfc3339)
        .unwrap();
    let enrollment = |pin: &Sha256Digest| {
        json!({
            "operation":"enroll_certificate","site":SITE,"agent":agent,
            "principal":principal,"certificate_sha256":pin,"not_after":until
        })
    };
    let switch = |enabled| json!({"operation":"agent","agent":agent,"site":SITE,"enabled":enabled});
    expect_status(
        api.change(&admin_token, TENANT, enrollment(&first_pin))
            .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    success(api.change(&admin_token, TENANT, switch(true)).await, true).await;
    success(api.change(&admin_token, TENANT, json!({
        "operation":"agent_printer","agent":agent,"site":SITE,"printer":"carton-capture","assigned":true
    })).await, true).await;
    let list = "/v1/agent/attempts";
    expect_status(
        agents
            .agent(&agent_token, &first_pin, Method::GET, list)
            .await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    success(
        api.change(&admin_token, TENANT, enrollment(&first_pin))
            .await,
        true,
    )
    .await;
    success(
        api.change(&admin_token, TENANT, enrollment(&first_pin))
            .await,
        false,
    )
    .await;
    expect_status(
        agents
            .agent(&wrong_agent, &first_pin, Method::GET, list)
            .await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    expect_status(
        agents
            .agent(&agent_token, &first_pin, Method::GET, list)
            .await,
        StatusCode::OK,
    )
    .await;
    let claim = agents
        .agent(&agent_token, &first_pin, Method::POST, "/v1/agent/claims")
        .await;
    let claim: Value = expect_status(claim, StatusCode::OK)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(claim["job_id"], JOB);
    success(
        api.change(&admin_token, TENANT, enrollment(&second_pin))
            .await,
        true,
    )
    .await;
    success(api.change(&admin_token, TENANT, json!({
        "operation":"revoke_certificate","site":SITE,"agent":agent,"certificate_sha256":first_pin
    })).await, true).await;
    expect_status(
        agents
            .agent(&agent_token, &first_pin, Method::GET, list)
            .await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    expect_status(
        agents
            .agent(&agent_token, &second_pin, Method::GET, list)
            .await,
        StatusCode::OK,
    )
    .await;
    success(api.change(&admin_token, TENANT, switch(false)).await, true).await;
    expect_status(
        agents
            .agent(&agent_token, &second_pin, Method::GET, list)
            .await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    success(api.change(&admin_token, TENANT, switch(true)).await, true).await;
    expect_status(
        agents
            .agent(&agent_token, &second_pin, Method::GET, list)
            .await,
        StatusCode::UNAUTHORIZED,
    )
    .await;

    let site_scope = format!("{TENANT}/sites/{SITE}");
    let sibling_scope = format!("{TENANT}/sites/{SIBLING_SITE}");
    let wrong_site_scope = format!("{TENANT}/sites/{OTHER_SITE}");
    let other_scope = format!("{OTHER_TENANT}/sites/{OTHER_SITE}");
    let end = OffsetDateTime::now_utc();
    let start = end - Duration::hours(1);
    for (token, scope) in [
        (&auditor_token, sibling_scope.as_str()),
        (&auditor_token, wrong_site_scope.as_str()),
        (&auditor_token, other_scope.as_str()),
        (&auditor_token, TENANT),
        (&admin_token, site_scope.as_str()),
        (&tenant_auditor_token, site_scope.as_str()),
    ] {
        expect_status(
            api.export(token, scope, start, end, None).await,
            StatusCode::FORBIDDEN,
        )
        .await;
    }
    expect_status(
        api.export(&operator_token, &site_scope, start, end, None)
            .await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    expect_status(
        api.export(
            &auditor_token,
            &site_scope,
            end - Duration::days(32),
            end,
            None,
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let response = expect_status(
        api.export(&auditor_token, &site_scope, start, end, None)
            .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename=\"vellum-audit.json\""
    );
    let response: Value = response.json().await.unwrap();
    let events = response["events"].as_array().unwrap();
    assert_eq!(response["site"], SITE);
    assert!(
        events
            .iter()
            .any(|event| event["action"] == "certificate_revoked")
    );
    assert!(
        events
            .iter()
            .any(|event| event["action"] == "attempt_granted")
    );
    assert!(
        events
            .iter()
            .all(|event| event["action"] != "work_access_revoked")
    );
    assert!(
        events
            .iter()
            .all(|event| event["action"] != "outside_scope")
    );
    assert!(!response.to_string().contains(&agent_token));
    let response: Value = expect_status(
        api.export(&tenant_auditor_token, TENANT, start, end, None)
            .await,
        StatusCode::OK,
    )
    .await
    .json()
    .await
    .unwrap();
    assert!(response["site"].is_null());
    let events = response["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["action"] == "work_access_revoked")
    );
    assert!(
        events
            .iter()
            .all(|event| event["action"] != "certificate_revoked")
    );

    let capped_start = end - Duration::days(2);
    let capped_end = end - Duration::days(1);
    let response: Value = expect_status(
        api.export(&auditor_token, &site_scope, capped_start, capped_end, None)
            .await,
        StatusCode::OK,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(response["events"].as_array().unwrap().len(), MAX_AUDIT_ROWS);
    let cursor = &response["next"];
    let after_time = cursor["recorded_at"].as_str().unwrap();
    let after_event = cursor["event_id"].as_str().unwrap();
    assert_eq!(
        response["events"][MAX_AUDIT_ROWS - 1]["event_id"],
        after_event
    );
    let tail: Value = expect_status(
        api.export(
            &auditor_token,
            &site_scope,
            capped_start,
            capped_end,
            Some((after_time, after_event)),
        )
        .await,
        StatusCode::OK,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(tail["events"].as_array().unwrap().len(), 1);
    assert!(tail["events"][0]["event_id"].as_str().unwrap() > after_event);
    assert!(tail["next"].is_null());

    sqlx::query(
        "DELETE FROM memberships WHERE tenant_id = $1 AND subject = $2 AND role = 'audit_site'",
    )
    .bind(tenant)
    .bind(auditor)
    .execute(&db)
    .await
    .unwrap();
    expect_status(
        api.export(&auditor_token, &site_scope, start, end, None)
            .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    let exports: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit WHERE action = 'audit_exported'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(exports, 4);

    analysis::verify(&db, &api, &agents, &issuer, admin, &admin_token).await;

    sqlx::query(
        "DELETE FROM memberships WHERE tenant_id = $1 AND subject = $2 AND role = 'identity_admin'",
    )
    .bind(tenant)
    .bind(admin)
    .execute(&db)
    .await
    .unwrap();
    expect_status(
        api.change(&admin_token, TENANT, switch(false)).await,
        StatusCode::FORBIDDEN,
    )
    .await;
}
