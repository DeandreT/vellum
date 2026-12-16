//! Real Local listener, PostgreSQL and Floci. All identities and labels are synthetic.
use super::*;
use label_review::{INSPECTIONS_PATH, PREVIEWS_PATH, VERIFICATIONS_PATH};
use sqlx::PgPool;

#[path = "review_sdk.rs"]
mod review_sdk;

const INSPECT: &str = include_str!("../../../crates/label-review/fixtures/inspect-badge.json");
const PREVIEW: &str = include_str!("../../../crates/label-review/fixtures/preview-badge.json");
const VERIFY: &str = include_str!("../../../crates/label-review/fixtures/verify-badge.json");
const THERMAL: &str = include_str!("../../../crates/label-review/fixtures/inspect-thermal.json");
const DISABLED: &str =
    include_str!("../../../crates/label-review/fixtures/verify-disabled-seats.json");
const EXPECTED: &str = include_str!("../../../crates/label-review/fixtures/expected.json");

fn projection(actual: &Value, expected: &Value) {
    match expected {
        Value::Object(fields) => {
            for (key, value) in fields {
                projection(&actual[key], value);
            }
        }
        Value::Array(rows) => {
            assert_eq!(actual.as_array().unwrap().len(), rows.len());
            for (i, value) in rows.iter().enumerate() {
                projection(&actual[i], value);
            }
        }
        value => assert_eq!(actual, value),
    }
}

async fn seed(
    db: &PgPool,
    storage: &Storage,
    tenant: Uuid,
    label: Uuid,
    package: &RevisionPackage,
) -> Sha256Digest {
    let bytes = serde_json::to_vec(package).unwrap();
    let digest = Sha256Digest::of(&bytes);
    let blob = Storage::object_name(tenant, "revision", &digest);
    storage.pin(&blob, &digest, bytes.into()).await.unwrap();
    let revision = Uuid::new_v4();
    let author = release::AUTHOR_ID.parse::<Uuid>().unwrap();
    let mut tx = db.begin().await.unwrap();
    sqlx::query("INSERT INTO tenants (id, controlled_releases) VALUES ($1, true)")
        .bind(tenant)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO memberships VALUES ($1, $2, 'analyze')")
        .bind(tenant)
        .bind(release::UNASSIGNED_ID.parse::<Uuid>().unwrap())
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO release_labels (tenant_id, id) VALUES ($1, $2)")
        .bind(tenant)
        .bind(label)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO release_roles VALUES ($1, $2, $3, 'reviewer')")
        .bind(tenant)
        .bind(label)
        .bind(release::REVIEWER_ID.parse::<Uuid>().unwrap())
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO revisions (tenant_id, id, sha256, published_by) VALUES ($1, $2, $3, $4)",
    )
    .bind(tenant)
    .bind(revision)
    .bind(digest.as_str())
    .bind(author)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO release_versions VALUES ($1, $2, 1, $3, $4)")
        .bind(tenant)
        .bind(label)
        .bind(revision)
        .bind(author)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE release_labels SET candidate_number = 1, candidate_stage = 'in_review'
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(label)
    .execute(&mut *tx)
    .await
    .unwrap();
    // Even an existing counter for this field must not supply or reserve a value.
    sqlx::query(
        "INSERT INTO serial_counters (tenant_id, id, label_id, serial_field, digits, first_value,
            last_value, next_ordinal, imported_next, source_name, source_sha256, imported_by)
         VALUES ($1, $2, $3, 'guest', 3, 1, 999, 0, '001', 'badge', $4, $5)",
    )
    .bind(tenant)
    .bind(Uuid::new_v4())
    .bind(label)
    .bind(digest.as_str())
    .bind(author)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    digest
}

// No other fixture workers run in this phase. Compare the entire set of row
// versions, not just counts: an update to a lookup, counter or outbox row is
// also a side effect. Keep record contents out of assertions and logs.
async fn effects(db: &PgPool) -> Vec<(&'static str, Vec<String>)> {
    let mut snapshot = Vec::new();
    for table in [
        "operator_lookups",
        "jobs",
        "outbox",
        "attempts",
        "receipts",
        "production_serials",
        "production_queues",
        "offline_print_grants",
        "revisions",
        "release_versions",
        "release_events",
        "release_labels",
        "audit",
        "serial_counters",
    ] {
        let sql = format!("SELECT xmin::text FROM {table} ORDER BY 1");
        snapshot.push((table, sqlx::query_scalar(&sql).fetch_all(db).await.unwrap()));
    }
    snapshot
}

// Listing is a disposable emulator assertion, not an application permission.
async fn blobs(app: &Service) -> Vec<String> {
    let base = env::var("VELLUM_BLOB_URL").unwrap();
    assert!(base.starts_with("http://127.0.0.1:"));
    let xml = app
        .client
        .get(format!("{base}?restype=container&comp=list"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    // The single-page fixture uses only UUID/digest names, without XML escapes.
    let mut names: Vec<_> = xml
        .split("<Name>")
        .skip(1)
        .map(|name| name.split_once("</Name>").unwrap().0.to_owned())
        .collect();
    names.sort_unstable();
    names
}

fn local_report(path: &str, input: &Value) -> Value {
    // Use the exact wire bytes, including the undecodable verification case.
    let bytes = serde_json::to_vec(input).unwrap();
    let report = match path {
        INSPECTIONS_PATH => {
            let request = serde_json::from_slice(&bytes).unwrap();
            serde_json::to_vec(&label_review::inspect_label(&request).unwrap())
        }
        PREVIEWS_PATH => {
            let request = serde_json::from_slice(&bytes).unwrap();
            serde_json::to_vec(&label_review::preview_label(&request).unwrap())
        }
        VERIFICATIONS_PATH => {
            let request = serde_json::from_slice(&bytes).unwrap();
            serde_json::to_vec(&label_review::verify_label(&request).unwrap())
        }
        _ => unreachable!(),
    }
    .unwrap();
    serde_json::from_slice(&report).unwrap()
}

async fn documents(app: &Service, tenant: Uuid, token: Uuid, package: &RevisionPackage) {
    let post = async |suffix: &str, input: &Value, status| {
        let path = format!("/v1/tenants/{tenant}{suffix}");
        let response = app
            .request(Method::POST, &path, token, None, Some(input))
            .await;
        assert_eq!(response.headers()["cache-control"], "no-store");
        json_value(response, status).await
    };
    let inspect = async |input: &Value, status| post(INSPECTIONS_PATH, input, status).await;
    let mut packaged = json!({"source":{"kind":"package", "package":package}});
    let report = inspect(&packaged, StatusCode::OK).await;
    assert_eq!(report, local_report(INSPECTIONS_PATH, &packaged));
    assert_eq!(
        report["identity"]["package_sha256"],
        label_review::canonical_sha256(package).unwrap().as_str()
    );
    packaged["source"]["package"]["manifest"]["template_bytes"] = json!(0);
    inspect(&packaged, StatusCode::UNPROCESSABLE_ENTITY).await;

    let thermal: Value = serde_json::from_str(THERMAL).unwrap();
    let report = inspect(&thermal, StatusCode::OK).await;
    assert_eq!(report, local_report(INSPECTIONS_PATH, &thermal));
    assert_eq!(report["identity"]["stock"]["source_dpi"], 203);
    let mut translated: Value = serde_json::from_str(include_str!(
        "../../../crates/label-review/fixtures/inspect-translation.json"
    ))
    .unwrap();
    let report = inspect(&translated, StatusCode::OK).await;
    assert_eq!(report, local_report(INSPECTIONS_PATH, &translated));
    assert_eq!(report["identity"]["translation"]["adapter_reported"], true);
    translated["source"]["translation"]["document_sha256"] = json!(Sha256Digest::of(b"changed"));
    inspect(&translated, StatusCode::UNPROCESSABLE_ENTITY).await;

    // A valid manifest or translation digest cannot make a linked face
    // portable. Only bare and translated templates allow structural review.
    let linked: Value = serde_json::from_str(include_str!(
        "../../../crates/label-review/fixtures/inspect-linked.json"
    ))
    .unwrap();
    let document: label_review::TranslationDocument =
        serde_json::from_value(linked["source"].clone()).unwrap();
    translated["source"]["translation"]["document"] = linked["source"].clone();
    translated["source"]["translation"]["document_sha256"] = json!(document.sha256().unwrap());
    translated["source"]["translation"]["metadata"] = json!({});
    translated["source"]["translation"]["fragments"] = json!([]);
    for input in [&linked, &translated] {
        let report = inspect(input, StatusCode::OK).await;
        assert_eq!(report, local_report(INSPECTIONS_PATH, input));
        assert_eq!(report["status"], "blocked");
        assert_eq!(report["layers"][0]["element_id"], "name");
        assert_eq!(report["diagnostics"][0]["code"], "linked_font");

        let mut preview: Value = serde_json::from_str(PREVIEW).unwrap();
        preview["source"] = input["source"].clone();
        preview["strict"] = json!(false);
        let blocked = post(PREVIEWS_PATH, &preview, StatusCode::OK).await;
        assert_eq!(blocked, local_report(PREVIEWS_PATH, &preview));
        assert_eq!(blocked["status"], "blocked");
        assert_eq!(blocked["diagnostics"][0]["code"], "linked_font");
        assert!(blocked.get("preview").is_none() && blocked.get("output").is_none());

        let mut verify: Value = serde_json::from_str(VERIFY).unwrap();
        verify["source"] = input["source"].clone();
        verify["suite"]["cases"].as_array_mut().unwrap().truncate(1);
        let report = post(VERIFICATIONS_PATH, &verify, StatusCode::OK).await;
        assert_eq!(report, local_report(VERIFICATIONS_PATH, &verify));
        assert_eq!(report["verdict"], "inconclusive");
        assert_eq!(report["diagnostics"][0]["code"], "linked_font");
        assert_eq!(report["cases"][0]["render_status"], "blocked");
        assert!(report["cases"][0].get("output").is_none());
    }
    let label_review::TranslationDocument::Template { template } = document else {
        unreachable!()
    };
    let package = RevisionPackage::new(&template).unwrap();
    package.verify().unwrap();
    let packaged = json!({"source":{"kind":"package", "package":package}, "strict":false});
    let error = inspect(&packaged, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(error, json!({"error":"invalid_request"}));
}

async fn invalid_suites(app: &Service, tenant: Uuid, token: Uuid) {
    let verify = async |input: &Value| {
        let path = format!("/v1/tenants/{tenant}{VERIFICATIONS_PATH}");
        let response = app
            .request(Method::POST, &path, token, None, Some(input))
            .await;
        assert_eq!(response.headers()["cache-control"], "no-store");
        let error = json_value(response, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert_eq!(error, json!({"error":"invalid_request"}));
    };
    let mut invalid: Value = serde_json::from_str(VERIFY).unwrap();
    invalid["suite"]["requirements"][0]["case_ids"] = json!(["not-a-case"]);
    verify(&invalid).await;
    for (member, limit) in [
        ("cases", label_review::MAX_CASES),
        ("requirements", label_review::MAX_REQUIREMENTS),
    ] {
        let mut input: Value = serde_json::from_str(VERIFY).unwrap();
        let mut sample = input["suite"][member][0].clone();
        let rows = input["suite"][member].as_array_mut().unwrap();
        rows.clear();
        for index in 0..=limit {
            sample["id"] = json!(format!("item-{index}"));
            rows.push(sample.clone());
        }
        verify(&input).await;
    }
    let mut rows: Value = serde_json::from_str(DISABLED).unwrap();
    let table = &mut rows["suite"]["cases"][0]["data"]["tickets"]["value"]["rows"];
    *table = Value::Array(vec![table[0].clone(); label_review::MAX_INPUT_ROWS + 1]);
    verify(&rows).await;

    // Preserve duplicate keys all the way through the real byte decoder. A
    // Value intermediary would silently turn this into a valid passing case.
    let mut request: label_review::VerifyRequest = serde_json::from_str(VERIFY).unwrap();
    request.suite.cases[0].data = serde_json::from_str(
        r#"{"guest":{"type":"text","value":"private-marker"},
            "guest":{"type":"text","value":"Sam"}}"#,
    )
    .unwrap();
    let response = app
        .client
        .post(format!(
            "{}/v1/tenants/{tenant}{VERIFICATIONS_PATH}",
            app.base
        ))
        .bearer_auth(token)
        .json(&request)
        .send()
        .await
        .unwrap();
    let report = json_value(response, StatusCode::OK).await;
    assert_eq!(report["cases"][0]["verdict"], "fail");
    assert_eq!(report["cases"][3]["verdict"], "pass");
    assert!(!report.to_string().contains("private-marker"));
}

pub(super) async fn verify(
    app: &Service,
    db: &PgPool,
    storage: &Storage,
    actors: &release::Actors,
    operator: Uuid,
    agent: Uuid,
) {
    let tenant = Uuid::new_v4();
    let label = Uuid::new_v4();
    let inspect: Value = serde_json::from_str(INSPECT).unwrap();
    let template = serde_json::from_value(inspect["source"]["template"].clone()).unwrap();
    let package = RevisionPackage::new(&template).unwrap();
    let digest = seed(db, storage, tenant, label, &package).await;
    let source = json!({
        "kind":"stored_version", "label_id":label, "revision_number":1, "package_sha256":digest
    });
    let baseline = effects(db).await;
    let blob = Storage::object_name(tenant, "revision", &digest);
    let initial_blobs = blobs(app).await;
    assert!(initial_blobs.contains(&blob));
    let expected: Value = serde_json::from_str(EXPECTED).unwrap();
    let analyze = actors.unassigned;
    let reviewer = actors.reviewer;
    let post = async |tenant, path: &str, token, input: &Value, status| {
        let url = format!("/v1/tenants/{tenant}{path}");
        let response = app
            .request(Method::POST, &url, token, None, Some(input))
            .await;
        assert_eq!(response.headers()["cache-control"], "no-store");
        json_value(response, status).await
    };
    let other = TENANT.parse::<Uuid>().unwrap();
    for (path, sample, name) in [
        (INSPECTIONS_PATH, INSPECT, "inspect-badge.json"),
        (PREVIEWS_PATH, PREVIEW, "preview-badge.json"),
        (VERIFICATIONS_PATH, VERIFY, "verify-badge.json"),
        (VERIFICATIONS_PATH, DISABLED, "verify-disabled-seats.json"),
    ] {
        let mut input: Value = serde_json::from_str(sample).unwrap();
        let inline = post(tenant, path, analyze, &input, StatusCode::OK).await;
        projection(&inline, &expected[name]);
        assert_eq!(inline["identity"]["source_kind"], "template");
        assert_eq!(inline, local_report(path, &input));
        if path == PREVIEWS_PATH {
            let png: label_review::PreviewImage =
                serde_json::from_value(inline["preview"].clone()).unwrap();
            assert!(png.decode().unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
            assert_eq!(
                inline["output"]["content_sha256"],
                png.content_sha256.as_str()
            );
        }
        if sample == DISABLED {
            continue;
        }
        post(other, path, analyze, &input, StatusCode::FORBIDDEN).await;
        post(tenant, path, reviewer, &input, StatusCode::FORBIDDEN).await;
        post(tenant, path, agent, &input, StatusCode::UNAUTHORIZED).await;
        input["source"] = source.clone();
        let stored = post(tenant, path, reviewer, &input, StatusCode::OK).await;
        projection(&stored, &expected[name]);
        let identity = &stored["identity"];
        assert_eq!(identity["source_kind"], "stored_version");
        assert_eq!(identity["package_sha256"], digest.as_str());
        assert_eq!(
            identity["template_sha256"],
            inline["identity"]["template_sha256"]
        );
        assert_ne!(identity["input_sha256"], inline["identity"]["input_sha256"]);
        if path == PREVIEWS_PATH {
            assert_eq!(stored["preview"], inline["preview"]);
            assert_eq!(stored["output"], inline["output"]);
        }
        post(other, path, reviewer, &input, StatusCode::FORBIDDEN).await;
        post(tenant, path, analyze, &input, StatusCode::FORBIDDEN).await;
    }
    if let Some(binary) = env::var_os("VELLUM_REVIEW_SDK_BIN") {
        review_sdk::verify(&binary, app, tenant, analyze, reviewer).await;
    }
    documents(app, tenant, analyze, &package).await;
    invalid_suites(app, tenant, analyze).await;
    let blocked = post(tenant, PREVIEWS_PATH, analyze, &inspect, StatusCode::OK).await;
    assert_eq!(blocked["status"], "blocked");
    assert!(blocked.get("preview").is_none() && blocked.get("output").is_none());
    post(
        other,
        INSPECTIONS_PATH,
        operator,
        &inspect,
        StatusCode::FORBIDDEN,
    )
    .await;
    let mut pinned = json!({"source":source});
    pinned["source"]["package_sha256"] = json!(package.manifest().template_sha256());
    let conflict = post(
        tenant,
        INSPECTIONS_PATH,
        reviewer,
        &pinned,
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(conflict, json!({"error":"conflict"}));

    // This reviewer can resolve the version, but its package pin is wrong.
    // Only a well-formed suite should get far enough to see that conflict.
    let verify = async |input: &Value, status| {
        post(tenant, VERIFICATIONS_PATH, reviewer, input, status).await
    };
    let mut seats: Value = serde_json::from_str(DISABLED).unwrap();
    seats["source"] = pinned["source"].clone();
    seats["suite"]["cases"][0]["expected"] = json!({"seat-line":["B7","B8"]});
    assert_eq!(verify(&seats, StatusCode::CONFLICT).await, conflict);
    seats["suite"]["cases"][0]["expected"] = json!({"seat-line":["B7"]});
    let invalid = verify(&seats, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(invalid, json!({"error":"invalid_request"}));

    // An undecodable cell cannot establish table cardinality. With a valid
    // pin it fails its case, not the following badge case or the whole suite.
    let mut badges: Value = serde_json::from_str(VERIFY).unwrap();
    badges["source"] = source.clone();
    let suite = &mut badges["suite"];
    suite["requirements"] = json!([seats["suite"]["requirements"][0], suite["requirements"][0]]);
    suite["requirements"][0]["case_ids"] = json!(["two-seats"]);
    suite["cases"] = json!([seats["suite"]["cases"][0], suite["cases"][0]]);
    suite["cases"][0]["data"]["tickets"]["value"]["rows"][1]["seat"]["value"] = json!(8);
    let mixed = verify(&badges, StatusCode::OK).await;
    assert_eq!(mixed["cases"][0]["id"], "two-seats");
    assert_eq!(mixed["cases"][0]["render_status"], "failed");
    assert_eq!(mixed["cases"][0]["verdict"], "fail");
    assert_eq!(mixed["cases"][1]["id"], "unicode");
    assert_eq!(mixed["cases"][1]["verdict"], "pass");

    pinned["source"]["revision_number"] = json!(2);
    post(
        tenant,
        INSPECTIONS_PATH,
        reviewer,
        &pinned,
        StatusCode::NOT_FOUND,
    )
    .await;

    // Race two distinct operations against an outstanding exclusive release
    // change. Exactly one gets the tenant slot. The other must not queue.
    let mut change = db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 56))")
        .bind(format!("release/{tenant}/{label}"))
        .execute(&mut *change)
        .await
        .unwrap();
    // The same count error must also win over a blocked snapshot (503).
    let blocked = verify(&seats, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(blocked, invalid);
    sqlx::query(
        "DELETE FROM release_roles WHERE tenant_id = $1 AND label_id = $2 AND role = 'reviewer'",
    )
    .bind(tenant)
    .bind(label)
    .execute(&mut *change)
    .await
    .unwrap();
    let stored = json!({"source":source});
    let review = async |suffix: &str| {
        let path = format!("/v1/tenants/{tenant}{suffix}");
        app.request(Method::POST, &path, reviewer, None, Some(&stored))
            .await
    };
    let first = review(INSPECTIONS_PATH);
    let second = review(PREVIEWS_PATH);
    tokio::pin!(first, second);
    let (busy, waiting) = tokio::select! {
        response = &mut first => (response, second),
        response = &mut second => (response, first),
    };
    assert_eq!(busy.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(busy.headers()["retry-after"], "1");
    assert_eq!(busy.headers()["cache-control"], "no-store");
    post(
        other,
        INSPECTIONS_PATH,
        analyze,
        &inspect,
        StatusCode::FORBIDDEN,
    )
    .await;
    change.commit().await.unwrap();
    checked(waiting.await, StatusCode::FORBIDDEN).await;
    post(
        tenant,
        INSPECTIONS_PATH,
        reviewer,
        &stored,
        StatusCode::FORBIDDEN,
    )
    .await;
    sqlx::query("DELETE FROM memberships WHERE tenant_id = $1 AND role = 'analyze'")
        .bind(tenant)
        .execute(db)
        .await
        .unwrap();
    post(
        tenant,
        INSPECTIONS_PATH,
        analyze,
        &inspect,
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(effects(db).await, baseline);
    assert_eq!(blobs(app).await, initial_blobs);
    assert_eq!(
        storage.read(&blob, &digest).await.unwrap(),
        serde_json::to_vec(&package).unwrap()
    );
    println!("LABEL_REVIEW_HTTP_OK");
}
