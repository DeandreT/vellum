use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    io::Write,
    process::{Command, Output},
    sync::Arc,
    time::{Duration, Instant},
};

use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;
use vellum_service::{storage::Storage, worker};

use super::{OPERATOR_ID, SITE, Service, TENANT, checked, json_value};

#[path = "joined_audit.rs"]
mod joined_audit;
pub(super) use joined_audit::BatchProof;

const LABEL: &str = "55000000-0000-4000-8000-000000000001";
const LOT_COUNTER: &str = "56000000-0000-4000-8000-000000000001";
const BATCH_COUNTER: &str = "56000000-0000-4000-8000-000000000002";
const UNCERTAIN_COUNTER: &str = "56000000-0000-4000-8000-000000000003";

pub(super) struct Fixture<'a> {
    pub db: &'a PgPool,
    pub worker_db: &'a PgPool,
    pub storage: &'a Storage,
    pub api_url: &'a str,
    pub identities: &'a Value,
    pub operator: Uuid,
    pub agent: Uuid,
    pub other_operator: Uuid,
}

struct ReleaseActors {
    author: Uuid,
    reviewer: Uuid,
    publisher: Uuid,
}

async fn configure_release(db: &PgPool, identities: &mut Value) -> ReleaseActors {
    let tenant: Uuid = TENANT.parse().unwrap();
    let label: Uuid = LABEL.parse().unwrap();
    sqlx::query("UPDATE tenants SET controlled_releases = true WHERE id = $1")
        .bind(tenant)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO release_labels (tenant_id, id, allow_reprint) VALUES ($1, $2, true)")
        .bind(tenant)
        .bind(label)
        .execute(db)
        .await
        .unwrap();
    let actors = ReleaseActors {
        author: Uuid::new_v4(),
        reviewer: Uuid::new_v4(),
        publisher: Uuid::new_v4(),
    };
    for (role, token) in [
        ("author", actors.author),
        ("reviewer", actors.reviewer),
        ("publisher", actors.publisher),
    ] {
        let subject = Uuid::new_v4();
        let digest = ir::Sha256Digest::of(token.to_string().as_bytes());
        identities[digest.as_str()] = json!({"kind":"human", "subject":subject});
        sqlx::query("INSERT INTO release_roles VALUES ($1, $2, $3, $4)")
            .bind(tenant)
            .bind(label)
            .bind(subject)
            .bind(role)
            .execute(db)
            .await
            .unwrap();
        if role == "publisher" {
            sqlx::query(
                "INSERT INTO memberships (tenant_id, subject, role) VALUES ($1, $2, 'publish')",
            )
            .bind(tenant)
            .bind(subject)
            .execute(db)
            .await
            .unwrap();
        }
    }
    sqlx::query("INSERT INTO release_roles VALUES ($1, $2, $3, 'reprint')")
        .bind(tenant)
        .bind(label)
        .bind(OPERATOR_ID.parse::<Uuid>().unwrap())
        .execute(db)
        .await
        .unwrap();
    actors
}

#[derive(Clone)]
struct Client {
    app: Arc<Service>,
    token: Uuid,
    jobs: String,
}

#[derive(Clone)]
struct Consumer {
    path: OsString,
    source_id: Uuid,
}

impl Consumer {
    async fn run(&self, client: &Client, args: &[&str]) -> Output {
        let mut command = tokio::process::Command::new(&self.path);
        command
            .env_clear()
            .env("VELLUM_URL", &client.app.base)
            .env("VELLUM_TOKEN", client.token.to_string())
            .args(args)
            .kill_on_drop(true);
        tokio::time::timeout(Duration::from_secs(90), command.output())
            .await
            .expect("production client timed out")
            .unwrap()
    }

    async fn submit(
        &self,
        client: &Client,
        number: usize,
        job: &Value,
        status: StatusCode,
    ) -> Uuid {
        let mut input = tempfile::NamedTempFile::new().unwrap();
        serde_json::to_writer(
            &mut input,
            &json!({"source_id":self.source_id,"batch_id":format!("J{number:02}"),"tenant_id":TENANT,"job":job}),
        ).unwrap();
        input.flush().unwrap();
        let output = self
            .run(
                client,
                &["submit-production", input.path().to_str().unwrap()],
            )
            .await;
        if status == StatusCode::CONFLICT {
            assert!(!output.status.success());
            assert!(String::from_utf8_lossy(&output.stderr).contains("HTTP 409"));
            return Uuid::nil();
        }
        let receipt = self.checked_output(output);
        let receipt: Value = serde_json::from_str(&receipt).unwrap();
        assert_eq!(receipt["replayed"], status == StatusCode::OK);
        serde_json::from_value(receipt["job_id"].clone()).unwrap()
    }

    async fn instances(&self, client: &Client, job: Uuid) -> Vec<Value> {
        let output = self
            .run(client, &["instances", "--tenant", TENANT, &job.to_string()])
            .await;
        self.checked_output(output)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn checked_output(&self, output: Output) -> String {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Client {
    fn as_actor(&self, token: Uuid) -> Self {
        Self {
            token,
            ..self.clone()
        }
    }

    async fn submit(&self, key: Uuid, body: &Value, status: StatusCode) -> Uuid {
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let response = self
                .app
                .client
                .post(format!("{}{}", self.app.base, self.jobs))
                .bearer_auth(self.token)
                .header("Idempotency-Key", key.to_string())
                .timeout(Duration::from_secs(40))
                .json(body)
                .send()
                .await
                .unwrap();
            if response.status() != StatusCode::SERVICE_UNAVAILABLE || Instant::now() >= deadline {
                let result = json_value(response, status).await;
                return serde_json::from_value(result["job_id"].clone()).unwrap();
            }
            // The fixture asserts correctness under contention, not a latency
            // target. A saturated connection pool must accept the same key.
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn instances(&self, job: Uuid) -> Vec<Value> {
        json_value(
            self.app
                .request(
                    Method::GET,
                    &format!("{}/{job}/instances", self.jobs),
                    self.token,
                    None,
                    None,
                )
                .await,
            StatusCode::OK,
        )
        .await
        .as_array()
        .unwrap()
        .clone()
    }
}

fn batch(
    revision: &Value,
    counter: &str,
    printer: &str,
    job: usize,
    records: usize,
    copies: u32,
    sequence: Option<usize>,
) -> Value {
    let records: Vec<_> = (1..=records)
        .map(|record| {
            let id = format!("J{job:02}-{record:04}");
            json!({
                "record_id": id,
                "serial_count": if record <= 250 { 1 } else { 2 },
                "data": {"item":{"type":"text","value":id}},
            })
        })
        .collect();
    let mut request = json!({
        "revision_id": revision["revision_id"], "site_id": SITE, "printer_id": printer,
        "production": {
            "counter_id": counter,
            "publication": {
                "label_id": LABEL, "package_sha256":revision["package_sha256"],
                "revision_number":revision["revision_number"],"activation":revision["activation"],
            },
            "copies_per_serial": copies,
            "records": records,
        }
    });
    if let Some(sequence) = sequence {
        request["production"]["queue_sequence"] = json!(sequence);
    }
    request
}

async fn activate(app: &Service, actors: &ReleaseActors, package: Value, expected: Value) -> Value {
    let release = format!("/v1/tenants/{TENANT}/labels/{LABEL}");
    let mut snapshot = json_value(
        app.request(
            Method::POST, &format!("{release}/candidates"), actors.author, None,
            Some(&json!({"package":package,"expected":expected,"reason":"Synthetic capture fixture"})),
        ).await,
        StatusCode::CREATED,
    ).await;
    for (action, token) in [
        ("submit_for_review", actors.author),
        ("approve", actors.reviewer),
        ("publish", actors.publisher),
    ] {
        snapshot = json_value(
            app.request(
                Method::POST, &format!("{release}/transitions"), token, None,
                Some(&json!({"expected":snapshot["expected"],"action":action,"reason":"Synthetic capture fixture"})),
            ).await,
            StatusCode::OK,
        ).await;
    }
    snapshot
}

fn handoff(source: &str, next: &str) -> Value {
    let evidence =
        format!("Synthetic cutover: {source}\nsaved start: 0001\nverified live next: {next}\n");
    let expected = json!({
        "source_name":source,
        "source_sha256":ir::Sha256Digest::of(evidence.as_bytes()),
        "verified_next":next,
    });
    let Some(cli) = env::var_os("VELLUM_COUNTER_HANDOFF_BIN") else {
        return expected;
    };
    let mut input = tempfile::NamedTempFile::new().unwrap();
    input.write_all(evidence.as_bytes()).unwrap();
    input.flush().unwrap();
    let output = Command::new(cli)
        .env_clear()
        .arg("counter-handoff")
        .arg(input.path())
        .args(["--source-name", source, "--verified-next", next])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let handoff: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(handoff, expected);
    handoff
}

async fn seed(
    client: &Client,
    counter: &str,
    next: &str,
    source: &str,
    max: i32,
    cycles: u32,
    status: StatusCode,
) {
    let body = json!({
        "label_id": LABEL, "serial_field": "serial", "digits": next.len(),
        "first_value": 1, "last_value": max, "last_cycle": cycles,
        "handoff": handoff(source, next),
    });
    checked(
        client
            .app
            .request(
                Method::PUT,
                &format!("/v1/tenants/{TENANT}/counters/{counter}"),
                client.token,
                None,
                Some(&body),
            )
            .await,
        status,
    )
    .await;
}

async fn drain(fixture: &Fixture<'_>) -> BTreeSet<Uuid> {
    while worker::dispatch(fixture.worker_db, fixture.storage)
        .await
        .unwrap()
    {}
    let mut seen = BTreeSet::new();
    loop {
        let messages = worker::receive(fixture.storage, 30).await.unwrap();
        if messages.is_empty() {
            return seen;
        }
        for message in messages {
            let job = message.message_text.as_ref().unwrap().parse().unwrap();
            seen.insert(job);
            worker::consume(fixture.worker_db, fixture.storage, message)
                .await
                .unwrap();
        }
    }
}

async fn capture(app: &Service, agent: Uuid) -> Option<(Uuid, Uuid, Vec<u8>)> {
    let key = Uuid::new_v4();
    let response = app.claim(agent, key).await;
    if response.status() == StatusCode::NO_CONTENT {
        return None;
    }
    let claim = json_value(response, StatusCode::OK).await;
    let replay = json_value(app.claim(agent, key).await, StatusCode::OK).await;
    assert_eq!(claim, replay);
    let attempt = claim["attempt_id"].as_str().unwrap();
    let bytes = checked(
        app.request(
            Method::GET,
            &format!("/v1/agent/attempts/{attempt}/payload"),
            agent,
            None,
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await
    .bytes()
    .await
    .unwrap();
    assert_eq!(
        ir::Sha256Digest::of(&bytes).as_str(),
        claim["content_sha256"]
    );
    assert_eq!(
        bytes.len(),
        claim["content_length"].as_u64().unwrap() as usize
    );
    let receipt = format!("/v1/agent/attempts/{attempt}/receipt");
    let outcome = json!({"outcome":"captured"});
    for _ in 0..2 {
        checked(
            app.request(Method::PUT, &receipt, agent, None, Some(&outcome))
                .await,
            StatusCode::NO_CONTENT,
        )
        .await;
    }
    Some((
        serde_json::from_value(claim["job_id"].clone()).unwrap(),
        attempt.parse().unwrap(),
        bytes.to_vec(),
    ))
}

async fn verify_uncertain(
    client: &Client,
    fixture: &Fixture<'_>,
    publisher: Uuid,
    publication: &Value,
) {
    seed(
        &client.as_actor(publisher),
        UNCERTAIN_COUNTER,
        "1",
        "F06-UNCERTAIN",
        1,
        0,
        StatusCode::CREATED,
    )
    .await;
    let body = batch(
        publication,
        UNCERTAIN_COUNTER,
        "carton-capture",
        1,
        1,
        1,
        None,
    );
    let job = client
        .submit(Uuid::new_v4(), &body, StatusCode::CREATED)
        .await;
    assert_eq!(drain(fixture).await, BTreeSet::from([job]));
    let claim = json_value(
        client.app.claim(fixture.agent, Uuid::new_v4()).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(claim["job_id"], job.to_string());
    let attempt = claim["attempt_id"].as_str().unwrap();
    let receipt = format!("/v1/agent/attempts/{attempt}/receipt");
    let uncertainty = json!({"outcome":"uncertain"});
    for _ in 0..2 {
        checked(
            client
                .app
                .request(
                    Method::PUT,
                    &receipt,
                    fixture.agent,
                    None,
                    Some(&uncertainty),
                )
                .await,
            StatusCode::NO_CONTENT,
        )
        .await;
    }
    fixture.storage.enqueue(job).await.unwrap();
    assert_eq!(drain(fixture).await, BTreeSet::from([job]));
    assert!(capture(&client.app, fixture.agent).await.is_none());
    let chosen = client.instances(job).await;
    let request = json!({"instance_ids":[chosen[0]["instance_id"]],"reason":"damaged-label"});
    checked(
        client
            .app
            .request(
                Method::POST,
                &format!("{}/{job}/reprints", client.jobs),
                client.token,
                Some(Uuid::new_v4()),
                Some(&request),
            )
            .await,
        StatusCode::CONFLICT,
    )
    .await;
}

async fn refused_serial(client: &Client, db: &PgPool, body: &Value) {
    let snapshot = async || {
        sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT next_ordinal,(SELECT count(*) FROM jobs),(SELECT count(*) FROM outbox)
             FROM serial_counters WHERE tenant_id=$1 AND id=$2",
        )
        .bind(TENANT.parse::<Uuid>().unwrap())
        .bind(LOT_COUNTER.parse::<Uuid>().unwrap())
        .fetch_one(db)
        .await
        .unwrap()
    };
    let before = snapshot().await;
    assert_eq!(before.0, 42);
    checked(
        client
            .app
            .request(
                Method::POST,
                &client.jobs,
                client.token,
                Some(Uuid::new_v4()),
                Some(body),
            )
            .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(snapshot().await, before);
}

// The fixture's second element is the reliable serial, followed by an
// optional copy. All negative designs are valid for ordinary printing.
pub(super) fn unreliable_serials(
    template: &ir::Template,
    serial: &str,
) -> [(ir::Template, Value); 3] {
    let mut hidden = template.clone();
    hidden.elements.remove(1);
    let mut condition_only = hidden.clone();
    condition_only.elements.pop();
    condition_only.variables.insert(
        "flags".into(),
        ir::Variable {
            kind: ir::ValueType::LookupTable,
            default: None,
        },
    );
    let mut key_only = condition_only.clone();
    condition_only.elements[0].show_when = Some(ir::Expr::Lookup {
        table: "flags".into(),
        key: Box::new(ir::Expr::Field("serial".into())),
        column: "visible".into(),
        column_type: ir::ValueType::Boolean,
    });
    let flags = json!({"type":"lookup_table","value":{
        "key":"id","columns":{"id":"text","visible":"boolean"},
        "rows":[{"id":{"type":"text","value":serial},"visible":{"type":"boolean","value":true}}]
    }});
    let ir::Content::Field { value, .. } = &mut key_only.elements[0].content else {
        panic!("expected the item field");
    };
    *value = ir::Expr::Lookup {
        table: "flags".into(),
        key: Box::new(ir::Expr::Field("serial".into())),
        column: "heading".into(),
        column_type: ir::ValueType::Text,
    };
    let row = |id: &str| {
        json!({
            "id":{"type":"text","value":id},"heading":{"type":"text","value":"Carton"}
        })
    };
    let next = format!(
        "{:0width$}",
        serial.parse::<u32>().unwrap() + 1,
        width = serial.len()
    );
    let headings = json!({"flags":{"type":"lookup_table","value":{
        "key":"id","columns":{"id":"text","heading":"text"},"rows":[row(serial),row(&next)]
    }}});
    // The negative case must render successfully without the production guard.
    let render = |id: &str| {
        let mut data: ir::Record = serde_json::from_value(headings.clone()).unwrap();
        data.insert("item".into(), ir::Value::Text("J01-0001".into()));
        data.insert("serial".into(), ir::Value::Text(id.into()));
        formats::compile(
            &key_only,
            &data,
            formats::OutputFormat::Zpl,
            Default::default(),
        )
        .unwrap()
        .bytes
    };
    assert_eq!(render(serial), render(&next));
    [
        (hidden, json!({})),
        (condition_only, json!({"flags":flags})),
        (key_only, headings),
    ]
}

pub(super) async fn verify(fixture: &Fixture<'_>) -> BatchProof {
    let mut identities = fixture.identities.clone();
    let actors = configure_release(fixture.db, &mut identities).await;
    let app = Service::start(&identities, fixture.api_url, Some(super::NEXT_EPOCH)).await;
    let client = Client {
        app: Arc::new(app),
        token: fixture.operator,
        jobs: format!("/v1/tenants/{TENANT}/jobs"),
    };
    let template = ir::Template::from_json(
        br#"{
      "schema_version":1,"name":"Synthetic production capture",
      "stock":{"width":101.6,"height":152.4},
      "variables":{"item":{"kind":"text"},"serial":{"kind":"text"},
                   "extra":{"kind":"boolean","default":{"type":"boolean","value":false}}},
      "elements":[
        {"id":"item","bounds":{"x":6,"y":7,"width":90,"height":8},
         "content":{"kind":"field","value":{"kind":"field","value":"item"},"style":{"size":4}}},
        {"id":"serial","bounds":{"x":6,"y":20,"width":90,"height":8},
         "content":{"kind":"field","value":{"kind":"field","value":"serial"},"style":{"size":4}}},
        {"id":"copy","bounds":{"x":6,"y":32,"width":90,"height":8},
         "show_when":{"kind":"field","value":"extra"},
         "content":{"kind":"field","value":{"kind":"field","value":"serial"},"style":{"size":4}}}
      ]
    }"#,
    )
    .unwrap();
    sqlx::raw_sql(&format!(
        "INSERT INTO printers VALUES ('{TENANT}','{SITE}','batch-a'), ('{TENANT}','{SITE}','batch-b');
         INSERT INTO agent_printers VALUES
          ('{TENANT}','{SITE}','40000000-0000-4000-8000-000000000001','batch-a'),
          ('{TENANT}','{SITE}','40000000-0000-4000-8000-000000000001','batch-b');
         INSERT INTO production_queues VALUES ('{TENANT}','{SITE}','batch-a',1), ('{TENANT}','{SITE}','batch-b',1);",
    )).execute(fixture.db).await.unwrap();

    let counter_path = format!("/v1/tenants/{TENANT}/counters/{LOT_COUNTER}");
    let saved_start_only = json!({
        "label_id":LABEL,"serial_field":"serial","digits":4,"first_value":1,"last_value":44,
        "handoff":{"source_name":"LOT-SEQ","source_sha256":ir::Sha256Digest::of(b"unknown next")},
    });
    checked(
        client
            .app
            .request(
                Method::PUT,
                &counter_path,
                actors.publisher,
                None,
                Some(&saved_start_only),
            )
            .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    seed(
        &client,
        LOT_COUNTER,
        "0043",
        "LOT-SEQ",
        44,
        1,
        StatusCode::FORBIDDEN,
    )
    .await;
    seed(
        &client.as_actor(actors.publisher),
        LOT_COUNTER,
        "0043",
        "LOT-SEQ",
        44,
        1,
        StatusCode::CREATED,
    )
    .await;
    let mut expected = Value::Null;
    for (design, fields) in unreliable_serials(&template, "0043") {
        let package = serde_json::to_value(ir::RevisionPackage::new(&design).unwrap()).unwrap();
        let state = activate(&client.app, &actors, package, expected).await;
        expected = state["expected"].clone();
        let mut body = batch(
            &expected["published"],
            LOT_COUNTER,
            "carton-capture",
            1,
            1,
            1,
            None,
        );
        body["production"]["records"][0]["data"]
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        refused_serial(&client, fixture.db, &body).await;
    }
    let package = serde_json::to_value(ir::RevisionPackage::new(&template).unwrap()).unwrap();
    let snapshot = activate(&client.app, &actors, package, expected).await;
    let revision = &snapshot["expected"]["published"];
    let lot = batch(revision, LOT_COUNTER, "carton-capture", 1, 1, 1, None);
    let mut invalid = lot.clone();
    invalid["production"]["records"][0]["data"]["extra"] = json!({"type":"text","value":"false"});
    refused_serial(&client, fixture.db, &invalid).await;
    let first_key = Uuid::new_v4();
    let first = client.submit(first_key, &lot, StatusCode::CREATED).await;
    assert_eq!(client.instances(first).await[0]["serial"], "0043");

    // The process that admitted the first job does not hold any allocation state.
    drop(client.app);
    let client = Client {
        app: Arc::new(Service::start(&identities, fixture.api_url, Some(super::NEXT_EPOCH)).await),
        token: client.token,
        jobs: client.jobs,
    };
    seed(
        &client.as_actor(actors.publisher),
        LOT_COUNTER,
        "0043",
        "LOT-SEQ",
        44,
        1,
        StatusCode::OK,
    )
    .await;
    seed(
        &client.as_actor(actors.publisher),
        LOT_COUNTER,
        "0044",
        "LOT-SEQ",
        44,
        1,
        StatusCode::CONFLICT,
    )
    .await;
    let mut omitted_defaults = lot.clone();
    omitted_defaults["production"]
        .as_object_mut()
        .unwrap()
        .remove("copies_per_serial");
    omitted_defaults["production"]["records"][0]
        .as_object_mut()
        .unwrap()
        .remove("serial_count");
    assert_eq!(
        client
            .submit(first_key, &omitted_defaults, StatusCode::OK)
            .await,
        first
    );
    let second = client
        .submit(Uuid::new_v4(), &lot, StatusCode::CREATED)
        .await;
    assert_eq!(client.instances(second).await[0]["serial"], "0044");
    let mut invalid_data = lot.clone();
    invalid_data["production"]["records"][0]["data"]
        .as_object_mut()
        .unwrap()
        .remove("item");
    checked(
        client
            .app
            .request(
                Method::POST,
                &client.jobs,
                client.token,
                Some(Uuid::new_v4()),
                Some(&invalid_data),
            )
            .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let rolled = client
        .submit(Uuid::new_v4(), &lot, StatusCode::CREATED)
        .await;
    assert_eq!(client.instances(rolled).await[0]["serial"], "1-0001");
    let mut exhaust = lot.clone();
    exhaust["production"]["records"][0]["serial_count"] = json!(44);
    checked(
        client
            .app
            .request(
                Method::POST,
                &client.jobs,
                client.token,
                Some(Uuid::new_v4()),
                Some(&exhaust),
            )
            .await,
        StatusCode::CONFLICT,
    )
    .await;
    let after_shortfall = client
        .submit(Uuid::new_v4(), &lot, StatusCode::CREATED)
        .await;
    assert_eq!(
        client.instances(after_shortfall).await[0]["serial"],
        "1-0002"
    );
    let mut finish = lot.clone();
    finish["production"]["records"][0]["serial_count"] = json!(42);
    let final_job = client
        .submit(Uuid::new_v4(), &finish, StatusCode::CREATED)
        .await;
    assert_eq!(
        client.instances(final_job).await.last().unwrap()["serial"],
        "1-0044"
    );
    checked(
        client
            .app
            .request(
                Method::POST,
                &client.jobs,
                client.token,
                Some(Uuid::new_v4()),
                Some(&lot),
            )
            .await,
        StatusCode::CONFLICT,
    )
    .await;
    drain(fixture).await;
    for _ in 0..5 {
        assert!(capture(&client.app, fixture.agent).await.is_some());
    }
    assert!(capture(&client.app, fixture.agent).await.is_none());

    seed(
        &client.as_actor(actors.publisher),
        BATCH_COUNTER,
        "00001",
        "F07-SYNTHETIC",
        20000,
        0,
        StatusCode::CREATED,
    )
    .await;
    let consumer = env::var_os("VELLUM_BATCH_INTAKE_BIN").map(|path| Consumer {
        path,
        source_id: Uuid::new_v4(),
    });
    let mut submissions = tokio::task::JoinSet::new();
    for number in 1..=20 {
        let client = client.clone();
        let consumer = consumer.clone();
        let printer = if number <= 10 { "batch-a" } else { "batch-b" };
        let sequence = 1 + (number - 1) % 10;
        let request = batch(
            revision,
            BATCH_COUNTER,
            printer,
            number,
            500,
            2,
            Some(sequence),
        );
        submissions.spawn(async move {
            if let Some(consumer) = consumer {
                let job = consumer
                    .submit(&client, number, &request, StatusCode::CREATED)
                    .await;
                if matches!(number, 3 | 7) {
                    assert_eq!(
                        consumer
                            .submit(&client, number, &request, StatusCode::OK)
                            .await,
                        job
                    );
                    let mut changed = request;
                    changed["production"]["records"]
                        .as_array_mut()
                        .unwrap()
                        .swap(0, 1);
                    consumer
                        .submit(&client, number, &changed, StatusCode::CONFLICT)
                        .await;
                }
                return (number, job);
            }
            let key = Uuid::new_v4();
            let job = client.submit(key, &request, StatusCode::CREATED).await;
            if matches!(number, 3 | 7) {
                assert_eq!(client.submit(key, &request, StatusCode::OK).await, job);
                let mut changed = request;
                changed["production"]["records"]
                    .as_array_mut()
                    .unwrap()
                    .swap(0, 1);
                checked(
                    client
                        .app
                        .request(
                            Method::POST,
                            &client.jobs,
                            client.token,
                            Some(key),
                            Some(&changed),
                        )
                        .await,
                    StatusCode::CONFLICT,
                )
                .await;
            }
            (number, job)
        });
    }
    let mut jobs = [Uuid::nil(); 20];
    while let Some(result) = submissions.join_next().await {
        let (number, job) = result.unwrap();
        jobs[number - 1] = job;
    }
    // Take 6's first dispatch out of order; 7 and original duplicate IDs still
    // pass through the real SDK queue and normal worker readiness path.
    sqlx::query("UPDATE outbox SET due_at = 'infinity' WHERE job_id = $1")
        .bind(jobs[5])
        .execute(fixture.db)
        .await
        .unwrap();
    fixture.storage.enqueue(jobs[2]).await.unwrap();
    fixture.storage.enqueue(jobs[6]).await.unwrap();
    let delivered = drain(fixture).await;
    assert_eq!(delivered.len(), 19);
    assert!(!delivered.contains(&jobs[5]));
    assert!(delivered.contains(&jobs[6]));

    let mut captured = Vec::new();
    while let Some(capture) = capture(&client.app, fixture.agent).await {
        captured.push(capture);
    }
    assert_eq!(captured.len(), 15);
    assert!(!captured.iter().any(|(job, _, _)| *job == jobs[6]));
    sqlx::query("UPDATE outbox SET due_at = now() WHERE job_id = $1")
        .bind(jobs[5])
        .execute(fixture.db)
        .await
        .unwrap();
    assert_eq!(drain(fixture).await, BTreeSet::from([jobs[5]]));
    while let Some(capture) = capture(&client.app, fixture.agent).await {
        captured.push(capture);
    }
    assert_eq!(captured.len(), 20);
    let actual_jobs: Vec<_> = captured.iter().map(|(job, _, _)| *job).collect();
    for queue in [&jobs[..10], &jobs[10..]] {
        assert_eq!(
            actual_jobs
                .iter()
                .copied()
                .filter(|job| queue.contains(job))
                .collect::<Vec<_>>(),
            queue
        );
    }

    let mut all_serials = BTreeSet::new();
    let mut old_label = Vec::new();
    let mut original_serial = String::new();
    let mut instance_id = Value::Null;
    let mut attempts = [Uuid::nil(); 20];
    for (job, attempt, bytes) in captured {
        let number = jobs.iter().position(|id| *id == job).unwrap() + 1;
        attempts[number - 1] = attempt;
        let zpl = std::str::from_utf8(&bytes).unwrap();
        let labels: Vec<_> = zpl.split_inclusive("^XZ\n").collect();
        let instances = if let Some(consumer) = &consumer {
            consumer.instances(&client, job).await
        } else {
            client.instances(job).await
        };
        assert_eq!(labels.len(), 1500);
        assert_eq!(instances.len(), labels.len());
        let mut cursor = 0;
        for record in 1..=500 {
            let expected_item = format!("J{number:02}-{record:04}");
            for _ in 0..if record <= 250 { 1 } else { 2 } {
                let pair = &instances[cursor..cursor + 2];
                let serial = pair[0]["serial"].as_str().unwrap();
                assert!(
                    all_serials.insert(serial.to_owned()),
                    "allocated serial repeated"
                );
                for copy in 0..2 {
                    assert_eq!(pair[copy]["serial"], serial);
                    assert_eq!(pair[copy]["record_id"], expected_item);
                    assert_eq!(pair[copy]["copy_number"], copy + 1);
                    assert!(labels[cursor + copy].contains(&format!("^FD{expected_item}^FS")));
                    assert!(labels[cursor + copy].contains(&format!("^FD{serial}^FS")));
                }
                assert_eq!(labels[cursor], labels[cursor + 1]);
                if number == 7 && record == 250 {
                    instance_id = pair[0]["instance_id"].clone();
                    original_serial = serial.to_owned();
                    old_label = labels[cursor].as_bytes().to_vec();
                }
                cursor += 2;
            }
        }
        assert_eq!(cursor, 1500);
    }
    assert_eq!(all_serials.len(), 15000);
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "WITH production AS (SELECT job_id FROM production_jobs WHERE counter_id = $1::text::uuid)
         SELECT (SELECT count(*) FROM production),
                (SELECT count(*) FROM production_records JOIN production USING(job_id)),
                (SELECT count(*) FROM production_serials JOIN production USING(job_id)),
                (SELECT count(*) FROM production_instances JOIN production USING(job_id))",
    )
    .bind(BATCH_COUNTER)
    .fetch_one(fixture.db)
    .await
    .unwrap();
    assert_eq!(counts, (20, 10000, 15000, 30000));
    let before: i64 =
        sqlx::query_scalar("SELECT next_ordinal FROM serial_counters WHERE id = $1::text::uuid")
            .bind(BATCH_COUNTER)
            .fetch_one(fixture.db)
            .await
            .unwrap();
    let mut edited: Value = serde_json::to_value(&template).unwrap();
    edited["elements"][1]["bounds"]["x"] = json!(7);
    let revised = ir::Template::from_json(&serde_json::to_vec(&edited).unwrap()).unwrap();
    let package = serde_json::to_value(ir::RevisionPackage::new(&revised).unwrap()).unwrap();
    let later = activate(&client.app, &actors, package, snapshot["expected"].clone()).await;
    let new_publication = &later["expected"]["published"];
    assert_ne!(
        revision["package_sha256"],
        new_publication["package_sha256"]
    );
    assert_eq!(client.submit(first_key, &lot, StatusCode::OK).await, first);
    checked(
        client
            .app
            .request(
                Method::POST,
                &client.jobs,
                client.token,
                Some(Uuid::new_v4()),
                Some(&lot),
            )
            .await,
        StatusCode::CONFLICT,
    )
    .await;
    let reprints = format!("{}/{}/reprints", client.jobs, jobs[6]);
    let selection = json!({"instance_ids":[instance_id],"reason":"damaged-label"});
    checked(
        client
            .app
            .request(
                Method::POST,
                &reprints,
                fixture.other_operator,
                Some(Uuid::new_v4()),
                Some(&selection),
            )
            .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    let key = Uuid::new_v4();
    let reprint = json_value(
        client
            .app
            .request(
                Method::POST,
                &reprints,
                client.token,
                Some(key),
                Some(&selection),
            )
            .await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(
        json_value(
            client
                .app
                .request(
                    Method::POST,
                    &reprints,
                    client.token,
                    Some(key),
                    Some(&selection)
                )
                .await,
            StatusCode::OK,
        )
        .await,
        reprint
    );
    let reprint: Uuid = serde_json::from_value(reprint["job_id"].clone()).unwrap();
    assert_ne!(reprint, jobs[6]);
    let retained = client.instances(reprint).await;
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0]["instance_id"], selection["instance_ids"][0]);
    assert_eq!(retained[0]["record_id"], "J07-0250");
    assert_eq!(retained[0]["serial"], original_serial);
    assert_eq!(drain(fixture).await, BTreeSet::from([reprint]));
    let (child, child_attempt, bytes) = capture(&client.app, fixture.agent).await.unwrap();
    assert_eq!((child, bytes), (reprint, old_label));
    let linked: (Uuid, String, bool, i64) = sqlx::query_as(
        "SELECT r.original_job_id, r.reason, original.revision_id = new.revision_id, c.next_ordinal
         FROM historical_reprints r JOIN jobs new ON new.id = r.job_id
         JOIN jobs original ON original.id = r.original_job_id
         JOIN production_jobs p ON p.job_id = original.id
         JOIN serial_counters c ON (c.tenant_id,c.id) = (p.tenant_id,p.counter_id)
         WHERE r.job_id = $1 AND EXISTS (SELECT 1 FROM audit a
            WHERE a.object_id = r.job_id AND a.action = 'historical_reprint_submitted')",
    )
    .bind(reprint)
    .fetch_one(fixture.db)
    .await
    .unwrap();
    assert_eq!(linked, (jobs[6], "damaged-label".into(), true, before));
    assert!(capture(&client.app, fixture.agent).await.is_none());
    verify_uncertain(&client, fixture, actors.publisher, new_publication).await;
    println!(
        "F07 connected: 20 jobs, 10,000 records, 15,000 distinct serials, 30,000 instances; ordered redelivery and exact reprint passed"
    );
    BatchProof {
        jobs,
        attempts,
        reprint,
        child_attempt,
        revision: serde_json::from_value(revision["revision_id"].clone()).unwrap(),
        instance: serde_json::from_value(instance_id).unwrap(),
        serial: original_serial,
        source: consumer.map(|cli| cli.source_id),
    }
}
