use super::*;

const OLD: &str = "40000000-0000-4000-8000-000000000001";
const CLAIMS: &str = "/v1/agent/claims";

async fn read(
    api: &Service,
    token: &str,
    tenant: &str,
    site: &str,
    after: Option<&str>,
) -> Response {
    let mut url = api.path(&format!("/v1/tenants/{tenant}/sites/{site}/admin/fleet"));
    if let Some(cursor) = after {
        url.query_pairs_mut().append_pair("after", cursor);
    }
    let response = api.client.get(url).bearer_auth(token).send().await.unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    response
}

async fn inventory(api: &Service, token: &str) -> Vec<Value> {
    let body: Value = expect_status(read(api, token, TENANT, SITE, None).await, StatusCode::OK)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(body["tenant_id"], TENANT);
    assert_eq!(body["site_id"], SITE);
    assert!(body["next"].is_null());
    body["items"].as_array().unwrap().clone()
}

fn item<'a>(items: &'a [Value], kind: &str, agent: &str) -> &'a Value {
    let mut matches = items
        .iter()
        .filter(|row| row["kind"] == kind && row["agent_id"] == agent);
    let row = matches.next().unwrap();
    assert!(matches.next().is_none());
    row
}

struct Enrollment {
    token: String,
    pin: Sha256Digest,
}

impl Enrollment {
    async fn enroll(api: &Service, admin: &str, issuer: &Issuer, agent: &str) -> Self {
        let principal = Uuid::new_v4();
        let pin = Sha256Digest::of(agent.as_bytes());
        let not_after = (OffsetDateTime::now_utc() + Duration::days(1))
            .format(&Rfc3339)
            .unwrap();
        success(api.change(admin,TENANT,json!({
            "operation":"enroll_certificate","site":SITE,"agent":agent,"principal":principal,
            "certificate_sha256":pin,"not_after":not_after
        })).await,true).await;
        Self {
            token: issuer.token(principal, json!({"idtyp":"app","roles":["Jobs.Agent"]})),
            pin,
        }
    }

    async fn claim(&self, agents: &Service, status: StatusCode) -> Response {
        expect_status(
            agents
                .agent(&self.token, &self.pin, Method::POST, CLAIMS)
                .await,
            status,
        )
        .await
    }

    async fn receipt(&self, agents: &Service, attempt: &str, outcome: &str, status: StatusCode) {
        let response = agents
            .client
            .put(agents.path(&format!("/v1/agent/attempts/{attempt}/receipt")))
            .bearer_auth(&self.token)
            .header(
                "X-Forwarded-Client-Cert",
                format!("Hash={}", self.pin.as_str()),
            )
            .json(&json!({"outcome":outcome}))
            .send()
            .await
            .unwrap();
        expect_status(response, status).await;
    }
}

#[tokio::test]
#[ignore = "requires its own empty local F09 PostgreSQL fixture"]
async fn site_fleet_over_http() {
    let (db, api_pool, agent_pool, epoch) = setup().await;
    let (issuer, auth) = Issuer::fixture();
    let api = Service::start(api_pool.clone(), auth.clone(), Surface::Api, epoch).await;
    let agents = Service::start(agent_pool.clone(), auth.clone(), Surface::Agent, epoch).await;
    let admin = Uuid::new_v4();
    let tenant = TENANT.parse::<Uuid>().unwrap();
    let site = SITE.parse::<Uuid>().unwrap();
    let old_id = OLD.parse::<Uuid>().unwrap();
    sqlx::query("INSERT INTO memberships VALUES ($1,$2,'identity_admin')")
        .bind(tenant)
        .bind(admin)
        .execute(&db)
        .await
        .unwrap();
    let token = issuer.token(admin, json!({"scp":"Administration.Manage"}));
    let wrong = issuer.token(admin, json!({"scp":"Audit.Export Jobs.Operate"}));
    let outsider = issuer.token(Uuid::new_v4(), json!({"scp":"Administration.Manage"}));
    let app = issuer.token(admin, json!({"idtyp":"app","scp":"Administration.Manage"}));
    for (who, t, s, status) in [
        (&wrong, TENANT, SITE, StatusCode::UNAUTHORIZED),
        (&app, TENANT, SITE, StatusCode::UNAUTHORIZED),
        (&outsider, TENANT, SITE, StatusCode::FORBIDDEN),
        (&token, OTHER_TENANT, OTHER_SITE, StatusCode::FORBIDDEN),
        (&token, TENANT, OTHER_SITE, StatusCode::NOT_FOUND),
    ] {
        expect_status(read(&api, who, t, s, None).await, status).await;
    }
    expect_status(
        read(&agents, &token, TENANT, SITE, None).await,
        StatusCode::NOT_FOUND,
    )
    .await;

    // Reuse an agent ID and printer name across sites. Neither contact,
    // eligibility nor reconciliation may leak across those boundaries.
    success(
        api.change(
            &token,
            TENANT,
            json!({"operation":"agent","site":SIBLING_SITE,
        "agent":OLD,"enabled":true}),
        )
        .await,
        true,
    )
    .await;
    sqlx::query("INSERT INTO printers SELECT $1,$2,'spare-' || n FROM generate_series(1,201) n")
        .bind(tenant)
        .bind(SIBLING_SITE.parse::<Uuid>().unwrap())
        .execute(&db)
        .await
        .unwrap();
    let old = Enrollment::enroll(&api, &token, &issuer, OLD).await;
    let initial = inventory(&api, &token).await;
    assert_eq!(initial.len(), 7);
    assert_eq!(
        item(&initial, "agent", OLD),
        &json!({"kind":"agent","agent_id":OLD,
        "enabled":true,"enrollment_available":true,"last_contact":null,
        "contact":"never","needs_reconciliation":0})
    );
    let first: Value = old
        .claim(&agents, StatusCode::OK)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(first["job_id"], JOB);
    let attempt = first["attempt_id"].as_str().unwrap();
    let after_claim = inventory(&api, &token).await;
    assert_eq!(item(&after_claim, "agent", OLD)["contact"], "recent");
    assert_eq!(item(&after_claim, "attempt", OLD)["attempt_id"], attempt);
    let page: Value = read(&api, &token, TENANT, SIBLING_SITE, None)
        .await
        .json()
        .await
        .unwrap();
    let rows = page["items"].as_array().unwrap();
    assert_eq!(rows.len(), 200);
    assert_eq!(
        item(rows, "agent", OLD),
        &json!({"kind":"agent","agent_id":OLD,"enabled":true,
        "enrollment_available":false,"last_contact":null,"contact":"never","needs_reconciliation":0})
    );
    let next = page["next"].as_str().unwrap();
    let second: Value = read(&api, &token, TENANT, SIBLING_SITE, Some(next))
        .await
        .json()
        .await
        .unwrap();
    assert!(second["next"].is_null());
    let printers: std::collections::HashSet<_> = rows
        .iter()
        .chain(second["items"].as_array().unwrap())
        .filter(|row| row["kind"] == "printer")
        .map(|row| row["printer_id"].as_str().unwrap())
        .collect();
    assert_eq!(printers.len(), 202);
    assert!(printers.contains("carton-capture"));
    assert!(!printers.contains("carton-restore"));

    sqlx::query(
        "UPDATE agent_heartbeats SET last_emitted=now()-interval '6 minutes'
        WHERE tenant_id=$1 AND site_id=$2 AND agent_id=$3",
    )
    .bind(tenant)
    .bind(site)
    .bind(old_id)
    .execute(&db)
    .await
    .unwrap();
    let stale = inventory(&api, &token).await;
    assert_eq!(item(&stale, "agent", OLD)["contact"], "stale");
    let replacement = Uuid::new_v4().to_string();
    let enable = |agent: &str, enabled| json!({"operation":"agent","site":SITE,"agent":agent,"enabled":enabled});
    let assign = |agent: &str, assigned| {
        json!({"operation":"agent_printer","site":SITE,
        "agent":agent,"printer":"carton-capture","assigned":assigned})
    };
    success(
        api.change(&token, TENANT, enable(&replacement, true)).await,
        true,
    )
    .await;
    let new = Enrollment::enroll(&api, &token, &issuer, &replacement).await;
    success(api.change(&token, TENANT, assign(OLD, false)).await, true).await;
    success(
        api.change(&token, TENANT, assign(&replacement, true)).await,
        true,
    )
    .await;
    let changed = inventory(&api, &token).await;
    assert_eq!(item(&changed, "agent", OLD), item(&stale, "agent", OLD));
    assert_eq!(item(&changed, "agent", OLD)["needs_reconciliation"], 1);
    assert_eq!(item(&changed, "attempt", OLD)["state"], "awaiting_receipt");
    assert!(
        !changed
            .iter()
            .any(|row| row["kind"] == "assignment" && row["agent_id"] == OLD)
    );
    assert_eq!(
        item(&changed, "assignment", &replacement)["printer_id"],
        "carton-capture"
    );
    assert_eq!(item(&changed, "agent", &replacement)["contact"], "never");
    new.claim(&agents, StatusCode::NO_CONTENT).await;
    new.receipt(&agents, attempt, "accepted", StatusCode::NOT_FOUND)
        .await;

    // Make a different job eligible; the first remains pinned even though
    // its agent is stale and no longer assigned to the printer.
    let fresh = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO jobs (id,tenant_id,site_id,printer_id,revision_id,requested_by,
        request_key,request_sha256,content_sha256,content_length,ready_at)
        SELECT $1,tenant_id,site_id,printer_id,revision_id,requested_by,$1,request_sha256,
               content_sha256,content_length,now() FROM jobs WHERE id=$2",
    )
    .bind(fresh)
    .bind(JOB.parse::<Uuid>().unwrap())
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO outbox (job_id) VALUES ($1)")
        .bind(fresh)
        .execute(&db)
        .await
        .unwrap();
    old.claim(&agents, StatusCode::NO_CONTENT).await;
    let granted: Value = new
        .claim(&agents, StatusCode::OK)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(granted["job_id"], json!(fresh));
    let pending: Value = agents
        .agent(&old.token, &old.pin, Method::GET, "/v1/agent/attempts")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(pending, json!([first]));
    for _ in 0..2 {
        old.receipt(&agents, attempt, "accepted", StatusCode::NO_CONTENT)
            .await;
    }
    new.receipt(
        &agents,
        granted["attempt_id"].as_str().unwrap(),
        "uncertain",
        StatusCode::NO_CONTENT,
    )
    .await;
    let reconciled = inventory(&api, &token).await;
    assert_eq!(item(&reconciled, "agent", OLD)["needs_reconciliation"], 0);
    assert_eq!(
        item(&reconciled, "attempt", &replacement)["state"],
        "uncertain"
    );
    success(api.change(&token, TENANT, enable(OLD, false)).await, true).await;
    drop(api);
    drop(agents);
    let api = Service::start(api_pool, auth.clone(), Surface::Api, epoch).await;
    let agents = Service::start(agent_pool, auth, Surface::Agent, epoch).await;
    let retired = inventory(&api, &token).await;
    assert_eq!(item(&retired, "agent", OLD)["enabled"], false);
    assert_eq!(item(&retired, "agent", OLD)["enrollment_available"], false);
    assert_eq!(
        item(&retired, "agent", &replacement)["needs_reconciliation"],
        1
    );
    old.claim(&agents, StatusCode::UNAUTHORIZED).await;
    new.claim(&agents, StatusCode::NO_CONTENT).await;
    let ledger: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT a.job_id,a.agent_id,r.outcome FROM attempts a JOIN receipts r ON r.attempt_id=a.id
         WHERE a.tenant_id=$1 AND a.site_id=$2 ORDER BY a.job_id",
    )
    .bind(tenant)
    .bind(site)
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(ledger.len(), 2);
    assert!(ledger.contains(&(JOB.parse().unwrap(), old_id, "accepted".into())));
    assert!(ledger.contains(&(fresh, replacement.parse().unwrap(), "uncertain".into())));
    let changes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit
         WHERE tenant_id=$1 AND site_id=$2 AND subject=$3 AND action='agent_printer_changed'",
    )
    .bind(tenant)
    .bind(site)
    .bind(admin)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(changes, 2);
    sqlx::query(
        "DELETE FROM memberships WHERE tenant_id=$1 AND subject=$2 AND role='identity_admin'",
    )
    .bind(tenant)
    .bind(admin)
    .execute(&db)
    .await
    .unwrap();
    expect_status(
        read(&api, &token, TENANT, SITE, None).await,
        StatusCode::FORBIDDEN,
    )
    .await;
}
