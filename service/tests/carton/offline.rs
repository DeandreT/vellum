#![cfg(target_os = "linux")]

use std::{
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{ExitStatus, Output},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ir::Sha256Digest;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    NEXT_EPOCH, OTHER_SITE, OTHER_TENANT, Service, checked, events, grants, json_value, release,
};

#[path = "handoff.rs"]
mod handoff;
#[path = "routing.rs"]
pub(super) mod routing;

const LABEL: &str = "55000000-0000-4000-8000-000000000077";
const COUNTER: &str = "56000000-0000-4000-8000-000000000077";
const PRINTER: &str = "carton-capture";
const STOCK: &str = "offline-carton-4x6";

struct Work {
    selection: Value,
    selection_path: PathBuf,
    expected_payload: Vec<u8>,
    expected_serial: String,
    job: Uuid,
    attempt: Uuid,
    journal: Uuid,
}

struct Input {
    prepare: Value,
    expected_payload: Vec<u8>,
    expected_serial: String,
}

pub(super) struct Fixture<'a> {
    pub handoff: bool,
    pub binary: &'a Path,
    pub db: &'a sqlx::PgPool,
    pub api_url: &'a str,
    pub identities: &'a Value,
    pub actors: &'a release::Actors,
    pub operator: Uuid,
    pub agent: Uuid,
    pub other_site: Uuid,
}

struct Offline {
    _dir: tempfile::TempDir,
    binary: PathBuf,
    endpoint: String,
    agent_token: PathBuf,
    journal: PathBuf,
    routes: PathBuf,
    capture: PathBuf,
    clock: PathBuf,
    lose_ack: PathBuf,
    expires: u64,
    captured: Work,
    interrupted: Work,
    fresh_key: Uuid,
    expired_request: Value,
}

// Make the next sample eligible without sleeping or touching another enrollment.
async fn age_contact(db: &sqlx::PgPool, agent: &Value) {
    sqlx::query(
        "UPDATE agent_heartbeats SET last_emitted = now() - interval '6 minutes'
         WHERE tenant_id = $1 AND site_id = $2 AND agent_id = $3",
    )
    .bind(OTHER_TENANT.parse::<Uuid>().unwrap())
    .bind(OTHER_SITE.parse::<Uuid>().unwrap())
    .bind(serde_json::from_value::<Uuid>(agent.clone()).unwrap())
    .execute(db)
    .await
    .unwrap();
}

pub(super) async fn verify(fixture: &Fixture<'_>) {
    let log = tempfile::NamedTempFile::new().unwrap();
    let app = Service::start_logged(
        fixture.identities,
        fixture.api_url,
        Some(NEXT_EPOCH),
        Some(&log),
    )
    .await;
    let token = Sha256Digest::of(fixture.agent.to_string().as_bytes());
    let [capture, interrupted] = prepare_inputs(
        &app,
        fixture.db,
        fixture.actors,
        OTHER_TENANT,
        OTHER_SITE,
        &fixture.identities[token.as_str()]["id"],
        Some(fixture.operator),
    )
    .await;
    age_contact(fixture.db, &fixture.identities[token.as_str()]["id"]).await;
    let offline = Offline::stage(&app, fixture, capture, interrupted, &log).await;
    let address = app.base.strip_prefix("http://").unwrap().parse().unwrap();
    drop(app);
    if fixture.handoff {
        offline.verify_callers().await;
    } else {
        offline.disconnected().await;
    }

    let next_epoch = Uuid::new_v4().to_string();
    grants(fixture.db, NEXT_EPOCH, &next_epoch, true).await;
    let log = tempfile::NamedTempFile::new().unwrap();
    let app = Service::start_at(
        fixture.identities,
        fixture.api_url,
        Some(&next_epoch),
        address,
        Some(&log),
    )
    .await;
    offline.reconcile(&app, fixture, &log).await;
}

async fn prepare_inputs(
    app: &Service,
    db: &sqlx::PgPool,
    actors: &release::Actors,
    tenant: &str,
    site: &str,
    agent_id: &Value,
    operator: Option<Uuid>,
) -> [Input; 2] {
    let tenant: Uuid = tenant.parse().unwrap();
    let site: Uuid = site.parse().unwrap();
    let label: Uuid = LABEL.parse().unwrap();
    let mut template = ir::Template::from_json(br#"{
        "schema_version":1,"name":"Synthetic disconnected cartons",
        "stock":{"width":101.6,"height":152.4},
        "variables":{"item":{"kind":"text"},"serial":{"kind":"text"}},
        "elements":[
            {"id":"item","bounds":{"x":6,"y":7,"width":90,"height":8},
             "content":{"kind":"field","value":{"kind":"field","value":"item"},"style":{"size":4}}},
            {"id":"serial","bounds":{"x":6,"y":20,"width":90,"height":8},
             "content":{"kind":"field","value":{"kind":"field","value":"serial"},"style":{"size":4}}}
        ]
    }"#).unwrap();
    let stock = Sha256Digest::of(&serde_json::to_vec(&template.stock).unwrap());
    sqlx::query("INSERT INTO release_labels (tenant_id, id) VALUES ($1, $2)")
        .bind(tenant)
        .bind(label)
        .execute(db)
        .await
        .unwrap();
    for (role, actor) in [
        ("author", release::AUTHOR_ID),
        ("reviewer", release::REVIEWER_ID),
        ("publisher", release::PUBLISHER_ID),
    ] {
        sqlx::query("INSERT INTO release_roles (tenant_id, label_id, subject, role) VALUES ($1, $2, $3, $4)")
            .bind(tenant).bind(label).bind(actor.parse::<Uuid>().unwrap()).bind(role)
            .execute(db).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO memberships (tenant_id, subject, role) VALUES ($1, $2, 'publish') ON CONFLICT DO NOTHING",
    )
    .bind(tenant).bind(release::PUBLISHER_ID.parse::<Uuid>().unwrap())
    .execute(db).await.unwrap();
    sqlx::query(
        "INSERT INTO printer_stock_profiles
            (tenant_id, site_id, printer_id, stock_id, stock_sha256, content_format, dpi)
         VALUES ($1, $2, $3, $4, $5, 'zpl', 203)",
    )
    .bind(tenant)
    .bind(site)
    .bind(PRINTER)
    .bind(STOCK)
    .bind(stock.as_str())
    .execute(db)
    .await
    .unwrap();

    let release = format!("/v1/tenants/{tenant}/labels/{label}");
    let publish = async |design: &ir::Template, expected: Value| {
        let package = ir::RevisionPackage::new(design).unwrap();
        let mut snapshot = json_value(
        app.request(Method::POST, &format!("{release}/candidates"), actors.author, None,
            Some(&json!({"package":package, "expected":expected, "reason":"Disconnected capture fixture"})),
        ).await,
        StatusCode::CREATED,
    ).await;
        for (token, action) in [
            (actors.author, "submit_for_review"),
            (actors.reviewer, "approve"),
            (actors.publisher, "publish"),
        ] {
            snapshot = json_value(
            app.request(Method::POST, &format!("{release}/transitions"), token, None,
                Some(&json!({"expected":snapshot["expected"],"action":action,"reason":"Disconnected capture fixture"})),
            ).await,
            StatusCode::OK,
        ).await;
        }
        snapshot
    };
    checked(
        app.request(Method::PUT, &format!("/v1/tenants/{tenant}/counters/{COUNTER}"), actors.publisher, None,
            Some(&json!({
                "label_id":label, "serial_field":"serial", "digits":6, "first_value":1, "last_value":100,
                "handoff":{
                    "source_name":"offline-carton-fixture",
                    "source_sha256":Sha256Digest::of(b"Synthetic offline counter: next 000042"),
                    "verified_next":"000042",
                },
            })),
        ).await,
        StatusCode::CREATED,
    ).await;

    let request = |published: &Value, item: &str| {
        json!({
            "site_id":site, "agent_id":agent_id, "printer_id":PRINTER, "stock_id":STOCK,
            "revision_id":published["revision_id"],
            "production": {
                "counter_id":COUNTER,
                "publication":{
                    "label_id":label, "package_sha256":published["package_sha256"],
                    "revision_number":published["revision_number"], "activation":published["activation"],
                },
                "records":[{"record_id":item,"data":{"item":{"type":"text","value":item}}}],
            }
        })
    };
    let mut expected = Value::Null;
    if let Some(operator) = operator {
        template.variables.insert(
            "extra".into(),
            ir::Variable {
                kind: ir::ValueType::Boolean,
                default: Some(ir::Value::Boolean(false)),
            },
        );
        let mut copy = template.elements[1].clone();
        copy.id = "copy".into();
        copy.show_when = Some(ir::Expr::Field("extra".into()));
        template.elements.push(copy);
        let state = async || {
            sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(
                "SELECT next_ordinal,(SELECT count(*) FROM jobs),(SELECT count(*) FROM outbox),
                        (SELECT count(*) FROM attempts),(SELECT count(*) FROM offline_print_grants)
                 FROM serial_counters WHERE tenant_id=$1 AND id=$2",
            )
            .bind(tenant)
            .bind(COUNTER.parse::<Uuid>().unwrap())
            .fetch_one(db)
            .await
            .unwrap()
        };
        let before = state().await;
        assert_eq!(before.0, 41);
        let refuse = async |mut body: Value| {
            body["expires_unix_ms"] = json!(now() + 600_000);
            checked(
                app.request(
                    Method::POST,
                    &format!("/v1/tenants/{tenant}/offline/jobs"),
                    operator,
                    Some(Uuid::new_v4()),
                    Some(&body),
                )
                .await,
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
            assert_eq!(state().await, before);
        };
        for (design, fields) in super::production::unreliable_serials(&template, "000042") {
            let snapshot = publish(&design, expected).await;
            expected = snapshot["expected"].clone();
            let mut body = request(&snapshot["published"], "J07-0250");
            body["production"]["records"][0]["data"]
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            refuse(body).await;
        }
        let snapshot = publish(&template, expected).await;
        let mut invalid = request(&snapshot["published"], "J07-0250");
        invalid["production"]["records"][0]["data"]["extra"] =
            json!({"type":"text","value":"false"});
        refuse(invalid).await;
        expected = snapshot;
    } else {
        expected = publish(&template, expected).await;
    }
    let published = &expected["published"];
    [("J07-0250", "000042"), ("offline-interrupted", "000043")].map(|(item, serial)| {
        let expected = ir::Record::from([
            ("item".into(), ir::Value::Text(item.into())),
            ("serial".into(), ir::Value::Text(serial.into())),
        ]);
        let expected_payload = formats::compile(
            &template,
            &expected,
            formats::OutputFormat::Zpl,
            Default::default(),
        )
        .unwrap()
        .bytes;
        let prepare = request(published, item);
        Input {
            prepare,
            expected_payload,
            expected_serial: serial.into(),
        }
    })
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap()
}

fn write_json(path: &Path, value: &Value) {
    fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
}

fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn failed(output: &Output, error: &str) {
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(error),
        "{output:?}"
    );
}

fn finished_status(status: ExitStatus) {
    assert!(status.success(), "fixture helper returned {status}");
}

impl Offline {
    async fn stage(
        app: &Service,
        fixture: &Fixture<'_>,
        captured: Input,
        interrupted: Input,
        log: &tempfile::NamedTempFile,
    ) -> Self {
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let agent_token = dir.path().join("agent-token");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&agent_token)
            .unwrap()
            .write_all(fixture.agent.to_string().as_bytes())
            .unwrap();
        let journal = dir.path().join("managed.jsonl");
        let routes = dir.path().join("routes.json");
        let capture = dir.path().join("capture");
        fs::create_dir(&capture).unwrap();
        let printer = captured.prepare["printer_id"].as_str().unwrap();
        assert_eq!(interrupted.prepare["printer_id"], printer);
        write_json(
            &routes,
            &json!({
                (printer): {"format":"zpl", "destination":{"type":"capture_file", "directory":capture}},
            }),
        );

        let clock = dir.path().join("clock.so");
        finished_status(
            std::process::Command::new("cc")
                .args(["-Wall", "-Wextra", "-Werror", "-shared", "-fPIC", "-o"])
                .arg(&clock)
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/carton/offline_clock.c"
                ))
                .status()
                .unwrap(),
        );
        let lose_ack = dir.path().join("curl-drop-ack");
        fs::write(
            &lose_ack,
            "#!/bin/sh\ncurl \"$@\" >/dev/null || exit $?\nexit 52\n",
        )
        .unwrap();
        fs::set_permissions(&lose_ack, fs::Permissions::from_mode(0o700)).unwrap();

        let connection = |args: &[&str]| {
            let mut command = tokio::process::Command::new(fixture.binary);
            command
                .args(args)
                .arg("--journal")
                .arg(&journal)
                .arg("--endpoint")
                .arg(&app.base)
                .arg("--agent-id")
                .arg("offline-fixture-site")
                .arg("--token-file")
                .arg(&agent_token)
                .arg("--allow-insecure-loopback")
                .kill_on_drop(true);
            command
        };
        success(connection(&["agent", "init"]).output().await.unwrap());

        let expires = now() + 30_000;
        let mut expired_request = captured.prepare.clone();
        expired_request["expires_unix_ms"] = json!(expires);
        let stage = async |mut input: Input, name: &str, lose: bool| {
            input.prepare["expires_unix_ms"] = json!(expires);
            let key = Uuid::new_v4();
            let path = format!("/v1/tenants/{OTHER_TENANT}/offline/jobs");
            let selection = json_value(
                app.request(
                    Method::POST,
                    &path,
                    fixture.operator,
                    Some(key),
                    Some(&input.prepare),
                )
                .await,
                StatusCode::CREATED,
            )
            .await;
            let replay = json_value(
                app.request(
                    Method::POST,
                    &path,
                    fixture.operator,
                    Some(key),
                    Some(&input.prepare),
                )
                .await,
                StatusCode::OK,
            )
            .await;
            assert_eq!(selection, replay);
            let job: Uuid = serde_json::from_value(selection["job_id"].clone()).unwrap();
            let checkout = format!("/v1/agent/offline/{job}/checkout");
            let body = json!({"journal_id":Uuid::new_v4(), "selection":selection});
            checked(
                app.request(
                    Method::POST,
                    &checkout,
                    fixture.other_site,
                    None,
                    Some(&body),
                )
                .await,
                StatusCode::NOT_FOUND,
            )
            .await;
            let mut wrong_revision = body.clone();
            wrong_revision["selection"]["scope"]["revision_sha256"] =
                json!(Sha256Digest::of(b"wrong revision"));
            checked(
                app.request(
                    Method::POST,
                    &checkout,
                    fixture.agent,
                    None,
                    Some(&wrong_revision),
                )
                .await,
                StatusCode::FORBIDDEN,
            )
            .await;
            let selection_path = dir.path().join(format!("{name}.json"));
            write_json(&selection_path, &selection);

            let run = |drop_ack| {
                let mut cmd = connection(&["agent", "offline", "stage"]);
                cmd.arg("--request")
                    .arg(&selection_path)
                    .arg("--routes")
                    .arg(&routes);
                if drop_ack {
                    cmd.arg("--curl-path").arg(&lose_ack);
                }
                cmd
            };
            let lost_binding: Option<Uuid> = if lose {
                assert!(events(log, "agent_heartbeat").is_empty());
                failed(
                    &run(true).output().await.unwrap(),
                    "site service request did not complete",
                );
                assert_eq!(
                    events(log, "agent_heartbeat"),
                    [json!({"event":"agent_heartbeat","agent_id":selection["scope"]["agent_id"]})]
                );
                Some(
                    sqlx::query_scalar::<_, Uuid>(
                        "SELECT journal_id FROM offline_print_grants WHERE job_id = $1",
                    )
                    .bind(job)
                    .fetch_one(fixture.db)
                    .await
                    .unwrap(),
                )
            } else {
                None
            };
            let manifest = success(run(false).output().await.unwrap());
            assert_eq!(manifest["selection"], selection);
            assert_eq!(manifest["expires_unix_ms"], expires);
            assert_eq!(
                manifest["content_sha256"],
                Sha256Digest::of(&input.expected_payload).as_str()
            );
            assert_eq!(manifest["content_length"], input.expected_payload.len());
            assert_eq!(manifest["reservation_job_id"], job.to_string());
            assert_eq!(manifest["serial_values"], json!([input.expected_serial]));
            let attempt = serde_json::from_value(manifest["attempt_id"].clone()).unwrap();
            let journal = serde_json::from_value(manifest["journal_id"].clone()).unwrap();
            if let Some(lost_binding) = lost_binding {
                assert_eq!(journal, lost_binding);
                assert_eq!(events(log, "agent_heartbeat").len(), 1);
            }
            checked(
                app.request(Method::POST, &checkout, fixture.agent, None, Some(&body))
                    .await,
                StatusCode::CONFLICT,
            )
            .await;
            let attempts = format!("/v1/agent/attempts/{attempt}");
            checked(
                app.request(
                    Method::GET,
                    &format!("{attempts}/payload"),
                    fixture.agent,
                    None,
                    None,
                )
                .await,
                StatusCode::NOT_FOUND,
            )
            .await;
            checked(
                app.request(
                    Method::PUT,
                    &format!("{attempts}/receipt"),
                    fixture.agent,
                    None,
                    Some(&json!({"outcome":"captured"})),
                )
                .await,
                StatusCode::NOT_FOUND,
            )
            .await;
            Work {
                selection,
                selection_path,
                expected_payload: input.expected_payload,
                expected_serial: input.expected_serial,
                job,
                attempt,
                journal,
            }
        };
        let captured = stage(captured, "capture", true).await;
        let interrupted = stage(interrupted, "interrupt", false).await;
        assert_eq!(captured.journal, interrupted.journal);

        Self {
            _dir: dir,
            binary: fixture.binary.to_owned(),
            endpoint: app.base.clone(),
            agent_token,
            journal,
            routes,
            capture,
            clock,
            lose_ack,
            expires,
            captured,
            interrupted,
            fresh_key: Uuid::new_v4(),
            expired_request,
        }
    }

    fn print(&self, selection: &Path, time: u64) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&self.binary);
        command
            .args(["agent", "offline", "print"])
            .arg("--journal")
            .arg(&self.journal)
            .arg("--routes")
            .arg(&self.routes)
            .arg("--request")
            .arg(selection)
            .env("LD_PRELOAD", &self.clock)
            .env("VELLUM_FIXTURE_CLOCK_UNIX_MS", time.to_string())
            .kill_on_drop(true);
        command
    }

    async fn disconnected(&self) {
        let before = self.expires - 1000;
        let after = self.expires + 1000;
        let altered = self.capture.with_file_name("altered.json");
        let mut wrong_site = self.captured.selection.clone();
        wrong_site["scope"]["site_id"] = json!(Uuid::new_v4());
        write_json(&altered, &wrong_site);
        let journal = fs::read(&self.journal).unwrap();
        failed(
            &self.print(&altered, before).output().await.unwrap(),
            "outside the prepared offline scope",
        );
        assert_eq!(fs::read(&self.journal).unwrap(), journal);

        let captured = success(
            self.print(&self.captured.selection_path, before)
                .output()
                .await
                .unwrap(),
        );
        assert_eq!(captured["started_unix_ms"], before);
        assert_eq!(captured["attempt_id"], self.captured.attempt.to_string());
        let capture_file = self.capture.join(format!("{}.print", self.captured.job));
        assert_eq!(
            fs::read(&capture_file).unwrap(),
            self.captured.expected_payload
        );
        let retained_capture = self.capture.with_file_name("retained-capture.print");
        fs::rename(&capture_file, &retained_capture).unwrap();
        assert_eq!(
            success(
                self.print(&self.captured.selection_path, after)
                    .output()
                    .await
                    .unwrap()
            ),
            captured,
        );
        assert!(!capture_file.exists());
        fs::rename(retained_capture, capture_file).unwrap();

        let mut fresh = self.captured.selection.clone();
        fresh["request_key"] = json!(self.fresh_key);
        write_json(&altered, &fresh);
        let journal = fs::read(&self.journal).unwrap();
        failed(
            &self.print(&altered, after).output().await.unwrap(),
            "offline grant expired",
        );
        assert_eq!(fs::read(&self.journal).unwrap(), journal);

        let output = self
            .print(&self.interrupted.selection_path, before)
            .env("VELLUM_FIXTURE_INTERRUPT_CAPTURE", &self.capture)
            .output()
            .await
            .unwrap();
        assert_eq!(output.status.code(), Some(93));
        let interrupted_file = self.capture.join(format!("{}.print", self.interrupted.job));
        assert_eq!(
            fs::read(&interrupted_file).unwrap(),
            self.interrupted.expected_payload
        );
        fs::remove_file(&interrupted_file).unwrap();
        failed(
            &self
                .print(&self.interrupted.selection_path, after)
                .output()
                .await
                .unwrap(),
            "submission did not complete",
        );
        assert!(!interrupted_file.exists());
        assert_eq!(fs::read_dir(&self.capture).unwrap().count(), 1);
        failed(
            &self.sync(false).output().await.unwrap(),
            "site service request did not complete",
        );
    }

    fn sync(&self, lose_ack: bool) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&self.binary);
        command
            .args(["agent", "offline", "sync"])
            .arg("--journal")
            .arg(&self.journal)
            .arg("--endpoint")
            .arg(&self.endpoint)
            .arg("--agent-id")
            .arg("offline-fixture-site")
            .arg("--token-file")
            .arg(&self.agent_token)
            .arg("--allow-insecure-loopback")
            .kill_on_drop(true);
        if lose_ack {
            command.arg("--curl-path").arg(&self.lose_ack);
        }
        command
    }

    async fn reconcile(self, app: &Service, fixture: &Fixture<'_>, log: &tempfile::NamedTempFile) {
        assert_eq!(self.endpoint, app.base);
        tokio::time::sleep(Duration::from_millis(
            self.expires.saturating_sub(now()) + 1_000,
        ))
        .await;
        let counter_ordinal = async || {
            sqlx::query_scalar::<_, i64>(
                "SELECT next_ordinal FROM serial_counters WHERE tenant_id = $1 AND id = $2",
            )
            .bind(OTHER_TENANT.parse::<Uuid>().unwrap())
            .bind(COUNTER.parse::<Uuid>().unwrap())
            .fetch_one(fixture.db)
            .await
            .unwrap()
        };
        let before_expired = counter_ordinal().await;
        checked(
            app.request(
                Method::POST,
                &format!("/v1/tenants/{OTHER_TENANT}/offline/jobs"),
                fixture.operator,
                Some(self.fresh_key),
                Some(&self.expired_request),
            )
            .await,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
        assert_eq!(
            counter_ordinal().await,
            before_expired,
            "an expired request advanced the seeded counter",
        );
        let agent = &self.captured.selection["scope"]["agent_id"];
        let heartbeat = json!({"event":"agent_heartbeat","agent_id":agent});
        age_contact(fixture.db, agent).await;
        failed(
            &self.sync(true).output().await.unwrap(),
            "site service request did not complete",
        );
        // UUID order determines which job lost its ACK. Replay exactly that
        // receipt in isolation before the CLI sync also commits the other job.
        let committed: Vec<(Uuid, String, i64, i64)> = sqlx::query_as(
            "SELECT a.job_id, r.outcome, g.started_unix_ms, g.finished_unix_ms
             FROM receipts r JOIN attempts a ON a.id = r.attempt_id
             JOIN offline_print_grants g ON g.job_id = a.job_id
             WHERE r.attempt_id IN ($1, $2)",
        )
        .bind(self.captured.attempt)
        .bind(self.interrupted.attempt)
        .fetch_all(fixture.db)
        .await
        .unwrap();
        let [(job, outcome, start, finish)] = committed.as_slice() else {
            panic!("expected one receipt after lost ACK");
        };
        let first = json!({"event":"receipt_committed","outcome":outcome});
        assert_eq!(
            events(log, "receipt_committed"),
            std::slice::from_ref(&first)
        );
        assert_eq!(
            events(log, "agent_heartbeat"),
            std::slice::from_ref(&heartbeat)
        );
        let route = format!("/v1/agent/offline/{job}/receipt");
        let mut body = json!({
            "journal_id":self.captured.journal, "outcome":outcome,
            "started_unix_ms":start, "finished_unix_ms":finish
        });
        age_contact(fixture.db, agent).await;
        for (token, value, status, samples) in [
            (
                fixture.other_site,
                outcome.as_str(),
                StatusCode::NOT_FOUND,
                1,
            ),
            (fixture.agent, "accepted", StatusCode::CONFLICT, 1),
            (fixture.agent, outcome.as_str(), StatusCode::NO_CONTENT, 2),
        ] {
            body["outcome"] = json!(value);
            checked(
                app.request(Method::PUT, &route, token, None, Some(&body))
                    .await,
                status,
            )
            .await;
            assert_eq!(
                events(log, "agent_heartbeat"),
                vec![heartbeat.clone(); samples]
            );
            assert_eq!(
                events(log, "receipt_committed"),
                std::slice::from_ref(&first)
            );
        }
        assert_eq!(
            success(self.sync(false).output().await.unwrap())["reconciled"],
            2
        );
        assert_eq!(
            success(self.sync(false).output().await.unwrap())["reconciled"],
            0
        );
        let mut expected_events = vec![first];
        for (work, outcome) in [
            (&self.captured, "captured"),
            (
                &self.interrupted,
                if fixture.handoff {
                    "captured"
                } else {
                    "uncertain"
                },
            ),
        ] {
            if work.job != *job {
                expected_events.push(json!({"event":"receipt_committed","outcome":outcome}));
            }
            let (actual, start, audits, serial, queued, was_ready): (String, i64, i64, String, i64, bool) = sqlx::query_as(
                "SELECT r.outcome, g.started_unix_ms,
                    (SELECT count(*) FROM audit WHERE object_id = a.id AND action = 'offline_receipt_reconciled'),
                    (SELECT serial FROM production_serials WHERE job_id = g.job_id),
                    (SELECT count(*) FROM outbox WHERE job_id = g.job_id), j.ready_at IS NOT NULL
                 FROM offline_print_grants g JOIN attempts a USING (job_id)
                 JOIN jobs j ON j.id = g.job_id
                 JOIN receipts r ON r.attempt_id = a.id WHERE a.id = $1 AND g.job_id = $2",
            )
            .bind(work.attempt)
            .bind(work.job)
            .fetch_one(fixture.db).await.unwrap();
            assert_eq!(
                (actual.as_str(), start, audits, &serial, queued, was_ready),
                (
                    outcome,
                    (self.expires - 1000) as i64,
                    1,
                    &work.expected_serial,
                    0,
                    false
                ),
            );
        }
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM jobs WHERE request_key = $1)"
            )
            .bind(self.fresh_key)
            .fetch_one(fixture.db)
            .await
            .unwrap()
        );
        assert_eq!(events(log, "receipt_committed"), expected_events);
        assert_eq!(
            events(log, "agent_heartbeat"),
            [heartbeat.clone(), heartbeat]
        );
        println!(
            "telemetry_case=offline_receipt first_commit_events=2 replay_and_conflict_events=0 checkout_contact=1 receipt_contact=1 retry_contact=1"
        );
        if fixture.handoff {
            assert_eq!(fs::read_dir(&self.capture).unwrap().count(), 2);
            for work in [&self.captured, &self.interrupted] {
                let saved = self.capture.join(format!("{}.saved", work.job));
                assert_eq!(fs::read(saved).unwrap(), work.expected_payload);
            }
            println!(
                "Restricted and unattended offline captures reconciled once each: {}/{} and {}/{}",
                self.captured.job,
                self.captured.attempt,
                self.interrupted.job,
                self.interrupted.attempt
            );
            return;
        }
        assert_eq!(fs::read_dir(&self.capture).unwrap().count(), 1);
        println!(
            "Offline capture {}/{}: serial {}, SHA-256 {}, admitted at T-1s; fresh key denied at T+1s; interrupted {}/{} remained uncertain; each receipt reconciled once.",
            self.captured.job,
            self.captured.attempt,
            self.captured.expected_serial,
            Sha256Digest::of(&self.captured.expected_payload).as_str(),
            self.interrupted.job,
            self.interrupted.attempt,
        );
    }
}
