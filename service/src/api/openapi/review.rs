//! Keep the checked-in authoring examples, shared JSON fixtures, Serde wire
//! types, engine reports and HTTP error projections on the same contract.
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    response::IntoResponse,
};
use label_review::{self as review, InspectRequest, PreviewRequest, ReviewError, VerifyRequest};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::{
    api::{ApiError, App, Surface, router},
    auth::Auth,
    storage::{Storage, init_http_tls},
};

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../crates/label-review/fixtures/",
            $name,
            ".json"
        ))
    };
}

const OPERATIONS: [(&str, &str, &str); 3] = [
    ("inspectLabel", review::INSPECTIONS_PATH, "inspect-badge"),
    ("previewLabel", review::PREVIEWS_PATH, "preview-badge"),
    (
        "verifyLabel",
        review::VERIFICATIONS_PATH,
        "verify-disabled-seats",
    ),
];

fn fixtures() -> Value {
    let mut inputs = json!({});
    for (name, text) in [
        ("inspect-badge", fixture!("inspect-badge")),
        ("inspect-linked", fixture!("inspect-linked")),
        ("inspect-stored", fixture!("inspect-stored")),
        ("inspect-thermal", fixture!("inspect-thermal")),
        ("inspect-translation", fixture!("inspect-translation")),
        ("preview-badge", fixture!("preview-badge")),
        ("verify-disabled-seats", fixture!("verify-disabled-seats")),
    ] {
        inputs[name] = serde_json::from_str(text).unwrap();
    }
    inputs
}

fn decode<T: DeserializeOwned>(input: &Value) -> T {
    // Exercise the same serde_json byte decoder as the service, including RawValue.
    serde_json::from_slice(&serde_json::to_vec(input).unwrap()).unwrap()
}

fn wire<T: Serialize + DeserializeOwned>(report: T) -> Value {
    let bytes = serde_json::to_vec(&report).unwrap();
    let decoded: T = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(serde_json::to_vec(&decoded).unwrap(), bytes);
    serde_json::from_slice(&bytes).unwrap()
}

pub(super) async fn samples(samples: &mut Value, spec: &Value) {
    let inputs = fixtures();
    for (name, suffix, fixture) in OPERATIONS {
        let path = format!("/v1/tenants/{{tenant}}{suffix}");
        let op = &spec["paths"][path]["post"];
        assert_eq!(op["operationId"], name);
        let body = &op["requestBody"]["content"]["application/json"]["example"];
        assert_eq!(body, &inputs[fixture]);
        samples[name] = json!({"request": body});
    }
    let limits = &spec["components"]["responses"]["ReviewInvalid"]["x-vellum-limits"];
    assert_eq!(
        *limits,
        json!({
            "request_bytes": review::MAX_REQUEST_BYTES, "cases": review::MAX_CASES,
            "requirements": review::MAX_REQUIREMENTS, "input_rows": review::MAX_INPUT_ROWS,
            "canvas_pixels": ir::MAX_PIXELS, "raster_pixels": review::MAX_RASTER_PIXELS,
            "artifact_bytes": review::MAX_ARTIFACT_BYTES, "response_bytes": review::MAX_RESPONSE_BYTES
        })
    );
    inspections(samples, &inputs);
    translation_digests(spec, &inputs);
    source_bindings(samples, &inputs);
    previews(&mut samples["previewLabel"], &inputs);
    verifications(&mut samples["verifyLabel"], &inputs);
    linked_fonts(samples, &inputs);
    font_requirements(&mut samples["inspectLabel"], &inputs);
    unsupported_source(samples);
    invalid_requests(&inputs);
    invalid_reports(samples);
    responses(samples).await;
}

fn inspections(samples: &mut Value, inputs: &Value) {
    for (name, suffix) in [
        ("badge", ""),
        ("thermal", ":thermal"),
        ("translation", ":translation"),
    ] {
        let request: InspectRequest = decode(&inputs[format!("inspect-{name}")]);
        let report = review::inspect_label(&request).unwrap();
        samples["inspectLabel"][format!("request:normalized-{name}")] = json!(request);
        samples["inspectLabel"][format!("200{suffix}")] = wire(report);
    }
    // These are nullable in native IR, unlike optional *review* members. Omitted
    // and explicit null IR options produce the same canonical input identity.
    let mut nullable = inputs["inspect-badge"].clone();
    let template = &mut nullable["source"]["template"];
    template["operator_form"] = Value::Null;
    template["sheet"] = Value::Null;
    template["font_uses"] = json!([]);
    template["variables"]["guest"]["default"] = Value::Null;
    template["elements"][0]["show_when"] = Value::Null;
    let normalized: InspectRequest = decode(&nullable);
    assert_eq!(
        wire(review::inspect_label(&normalized).unwrap()),
        samples["inspectLabel"]["200"]
    );
    samples["inspectLabel"]["request:nullable-ir"] = nullable;
    // Reuse already verified specimens. Guard the *inline* schema against real
    // native rows, rich text, forms, embedded assets, expressions and symbols.
    for suffix in ["", ":table", ":rows_form", ":rich_form"] {
        let package = &samples["publishRevision"][format!("request{suffix}")];
        let template: ir::Template =
            serde_json::from_str(package["template"].as_str().unwrap()).unwrap();
        let inline = InspectRequest {
            source: template.into(),
            strict: true,
        };
        inline.validate().unwrap();
        samples["inspectLabel"][format!("request:inline{suffix}")] = json!(inline);
    }
    let package = &samples["publishRevision"]["request"];
    let request: InspectRequest = decode(&json!({"source": {"kind":"package", "package":package}}));
    let package_bytes = serde_json::to_vec(match &request.source {
        review::Source::Package { package } => package,
        _ => unreachable!(),
    })
    .unwrap();
    let report = review::inspect_label(&request).unwrap();
    let digest = ir::Sha256Digest::of(&package_bytes);
    assert_eq!(report.identity.package_sha256.as_ref(), Some(&digest));
    samples["inspectLabel"]["request:package"] = json!(request);
    samples["inspectLabel"]["200:package"] = wire(report);

    let mut stored: InspectRequest = decode(&inputs["inspect-stored"]);
    assert!(matches!(
        review::inspect_label(&stored),
        Err(ReviewError::StoredVersionRequired)
    ));
    let review::Source::StoredVersion(pin) = &mut stored.source else {
        unreachable!()
    };
    pin.package_sha256 = digest;
    let resolved =
        review::ResolvedVersion::reopen(pin, Uuid::from_u128(42), &package_bytes).unwrap();
    let cancelled = || false;
    let context = review::ReviewContext::new(Some(&resolved), &cancelled);
    let stored_report = review::inspect_label_with(&stored, &context).unwrap();
    samples["inspectLabel"]["request:stored"] = json!(stored);
    samples["inspectLabel"]["200:stored"] = wire(stored_report);
}

fn translation_digests(spec: &Value, inputs: &Value) {
    // A Value round trip loses declaration order and numeric spelling. Compare
    // the published bytes directly with the typed serializer used for the pin.
    let vectors = &spec["components"]["schemas"]["TranslationDocument"]["x-vellum-digest-vectors"];
    for name in ["template", "linked_template", "thermal", "mapped_thermal"] {
        let vector = &vectors[name];
        let document: review::TranslationDocument = decode(&vector["input"]);
        let bytes = serde_json::to_vec(&document).unwrap();
        assert_eq!(
            bytes.as_slice(),
            vector["canonical_utf8"].as_str().unwrap().as_bytes(),
            "{name}"
        );
        let digest = document.sha256().unwrap();
        assert_eq!(digest, ir::Sha256Digest::of(&bytes));
        assert_eq!(json!(digest), vector["document_sha256"], "{name}");

        let mut request: InspectRequest = decode(&inputs["inspect-translation"]);
        let review::Source::Translation { translation } = &mut request.source else {
            unreachable!()
        };
        translation.document = document;
        translation.document_sha256 = digest;
        translation.fragments.clear();
        translation.metadata = Default::default();
        request.validate().unwrap();
    }
}

fn linked_fonts(samples: &mut Value, inputs: &Value) {
    let input = &inputs["inspect-linked"];
    let document: review::TranslationDocument = decode(&input["source"]);
    let mut translated = inputs["inspect-translation"].clone();
    let translation = &mut translated["source"]["translation"];
    translation["document"] = input["source"].clone();
    translation["document_sha256"] = json!(document.sha256().unwrap());
    translation["metadata"] = json!({});
    translation["fragments"] = json!([]);
    for (name, request) in [("linked", input), ("translated-linked", &translated)] {
        let inspect: InspectRequest = decode(request);
        let report = review::inspect_label(&inspect).unwrap();
        assert_eq!(report.status, review::InspectStatus::Blocked);
        samples["inspectLabel"][format!("request:{name}")] = request.clone();
        samples["inspectLabel"][format!("request:normalized-{name}")] = json!(inspect);
        samples["inspectLabel"][format!("200:{name}")] = wire(report);
        let mut preview = inputs["preview-badge"].clone();
        preview["source"] = request["source"].clone();
        preview["strict"] = json!(false);
        let report = review::preview_label(&decode(&preview)).unwrap();
        assert!(matches!(report, review::PreviewResponse::Blocked { .. }));
        samples["previewLabel"][format!("request:{name}")] = preview;
        samples["previewLabel"][format!("200:{name}")] = wire(report);
        let mut verify = samples["verifyLabel"]["request:pass"].clone();
        verify["source"] = request["source"].clone();
        let report = review::verify_label(&decode(&verify)).unwrap();
        assert_eq!(report.verdict, review::Verdict::Inconclusive);
        samples["verifyLabel"][format!("request:{name}")] = verify;
        samples["verifyLabel"][format!("200:{name}")] = wire(report);
    }

    // A valid local authoring package is neither publishable nor reviewable.
    let review::TranslationDocument::Template { template } = document else {
        unreachable!()
    };
    let package = ir::RevisionPackage::new(&template).unwrap();
    assert!(package.verify().is_ok());
    assert!(crate::api::verify_portable(&package).is_err());
    let bytes = serde_json::to_vec(&package).unwrap();
    let mut pin: review::Source = decode(&inputs["inspect-stored"]["source"]);
    let review::Source::StoredVersion(pin) = &mut pin else {
        unreachable!()
    };
    pin.package_sha256 = ir::Sha256Digest::of(&bytes);
    let Err(error) = review::ResolvedVersion::reopen(pin, Uuid::from_u128(42), &bytes) else {
        panic!("a stored package with a local link must not reopen");
    };
    assert_eq!(error, ReviewError::InvalidSnapshot);
    assert_eq!(
        ApiError::from(error).into_response().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let error = review::inspect_label(&InspectRequest {
        source: package.into(),
        strict: false,
    })
    .unwrap_err();
    assert_eq!(error, ReviewError::InvalidRequest("/source/package"));
    assert_eq!(
        ApiError::from(error).into_response().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

fn font_requirements(samples: &mut Value, inputs: &Value) {
    // A v1 design can retain source requirements without retaining font assets.
    let mut request = inputs["inspect-badge"].clone();
    let usage = &inputs["inspect-linked"]["source"]["template"]["font_uses"][0];
    request["source"]["template"]["font_uses"] = json!([usage]);
    for (name, mapped, strict) in [
        ("unresolved", false, false),
        ("monospace", true, true),
        ("exploratory", true, false),
    ] {
        let usage = &mut request["source"]["template"]["font_uses"][0];
        usage["digest"] = Value::Null;
        usage["monospace"] = json!(mapped);
        request["strict"] = json!(strict);
        let report = review::inspect_label(&decode(&request)).unwrap();
        let expected = if mapped && !strict {
            review::InspectStatus::Ready
        } else {
            review::InspectStatus::Blocked
        };
        assert_eq!(report.status, expected);
        samples[format!("request:{name}")] = request.clone();
        samples[format!("200:{name}")] = wire(report);
    }
}

fn source_bindings(samples: &mut Value, inputs: &Value) {
    // Some binding names are checked during layer extraction, after native IR
    // validation. Exercise the public entry point, not just request.validate().
    type Mutation = (String, String, String, String, Value);
    let mutations: Vec<Mutation> = serde_json::from_str(fixture!("invalid-source-names")).unwrap();
    for (suffix, id, pointer, member, value) in mutations {
        let mut request = samples["inspectLabel"][format!("request:inline:{suffix}")].clone();
        let element = request["source"]["template"]["elements"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|e| e["id"] == id)
            .unwrap();
        element["content"].pointer_mut(&pointer).unwrap()[&member] = value;
        let result = review::inspect_label(&decode(&request));
        assert!(
            matches!(result, Err(ReviewError::InvalidRequest(_))),
            "{suffix} {pointer}/{member}"
        );
    }
    let mut line = inputs["inspect-badge"].clone();
    line["source"]["template"]["elements"][0]["content"] = json!({
        "kind": "line", "end": {"x": 10, "y": 0}, "stroke": 1
    });
    decode::<InspectRequest>(&line).validate().unwrap();
    samples["inspectLabel"]["request:line"] = line;

    // A printable name absent from the supplied table is different: a binding
    // failure in a completed preview, not a malformed source or JSON envelope.
    let seats = &inputs["verify-disabled-seats"];
    let mut preview =
        json!({"source": seats["source"], "data": seats["suite"]["cases"][0]["data"]});
    preview["source"]["template"]["elements"][0]["content"] = json!({
        "kind": "field", "style": {"size": 6},
        "value": {"kind": "lookup", "value": {
            "table": "tickets", "key": {"kind": "literal", "value": "01"},
            "column": "section", "column_type": "text"
        }}
    });
    let report = review::preview_label(&decode(&preview)).unwrap();
    assert!(
        matches!(&report, review::PreviewResponse::Blocked { diagnostics, .. }
        if diagnostics.iter().any(|d| d.code == "invalid_column"))
    );
    samples["previewLabel"]["request:missing-column"] = preview;
    samples["previewLabel"]["200:missing-column"] = wire(report);
}

fn previews(samples: &mut Value, inputs: &Value) {
    let mut request: PreviewRequest = decode(&inputs["preview-badge"]);
    let report = review::preview_label(&request).unwrap();
    let review::PreviewResponse::Rendered {
        preview, output, ..
    } = &report
    else {
        panic!("badge preview was blocked");
    };
    let png = preview.decode().unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(preview.content_sha256, output.content_sha256);
    assert_eq!(png.len(), output.content_length);
    samples["request:normalized"] = json!(request);
    samples["200"] = wire(report);
    request.target.format = review::TargetFormat::Zpl;
    samples["request:zpl"] = json!(request);
    samples["200:zpl"] = wire(review::preview_label(&request).unwrap());
    request.data.clear();
    let blocked = review::preview_label(&request).unwrap();
    assert!(matches!(blocked, review::PreviewResponse::Blocked { .. }));
    samples["request:missing"] = json!(request);
    samples["200:blocked"] = wire(blocked);
}

fn verifications(samples: &mut Value, inputs: &Value) {
    let mut request: VerifyRequest = decode(&inputs["verify-disabled-seats"]);
    let suite: review::VerificationSuite = serde_json::from_str(fixture!("suite-seats")).unwrap();
    assert_eq!(json!(request.suite), json!(suite));
    let report = review::verify_label(&request).unwrap();
    assert_eq!(report.verdict, review::Verdict::Fail);
    samples["request:normalized"] = json!(request);
    samples["200"] = wire(report);

    // An inactive adapter reference may explain an omitted element, not prove it.
    let document: review::TranslationDocument = decode(&inputs["verify-disabled-seats"]["source"]);
    let mut source = inputs["inspect-translation"]["source"].clone();
    let translation = &mut source["translation"];
    translation["document_sha256"] = json!(document.sha256().unwrap());
    translation["document"] = json!(document);
    translation["metadata"] = json!({});
    translation["original_sha256"] = json!(ir::Sha256Digest::of(b"<details enabled='false'/>"));
    translation["mapping_sha256"] = json!(ir::Sha256Digest::of(b"tickets.seat"));
    translation["fragments"] = json!([{
        "id":"details", "state":"inactive", "span":{"start":0,"end":26},
        "element_ids":["details"], "bindings":[{"binding":{"table":"tickets","column":"seat"},
            "role":"value", "channel":"text", "is_row_field":true, "column_type":"text"}]
    }]);
    request.source = decode(&source);
    samples["request:inactive"] = json!(request);
    samples["200:inactive"] = wire(review::verify_label(&request).unwrap());
    source["translation"]["fragments"][0]["state"] = json!("unsupported");
    request.source = decode(&source);
    let unsupported = review::verify_label(&request).unwrap();
    assert_eq!(unsupported.verdict, review::Verdict::Inconclusive);
    samples["request:unsupported"] = json!(request);
    samples["200:unsupported"] = wire(unsupported);

    // Only the verification case's data is isolated. The identical ill-typed
    // text value cannot be deserialized as a preview record.
    let input: Value = serde_json::from_str(fixture!("verify-badge")).unwrap();
    // Preserve the original bytes inside the malformed case for input_sha256.
    let mut mixed: VerifyRequest = serde_json::from_str(fixture!("verify-badge")).unwrap();
    assert!(mixed.suite.cases[2].data.record().is_none());
    let preview = json!({"source": input["source"], "data": input["suite"]["cases"][2]["data"]});
    assert!(
        serde_json::from_slice::<PreviewRequest>(&serde_json::to_vec(&preview).unwrap()).is_err()
    );
    let report = review::verify_label(&mixed).unwrap();
    assert_eq!(report.verdict, review::Verdict::Fail);
    let invalid = &report.cases[2];
    assert_eq!(invalid.render_status, review::RenderStatus::Failed);
    assert_eq!(invalid.verdict, review::Verdict::Fail);
    assert!(invalid.output.is_none());
    assert!(invalid.diagnostics.iter().any(|d| {
        d.code == "invalid_input"
            && d.pointer == "/suite/cases/2/data"
            && d.location.case_id.as_deref() == Some("invalid")
    }));
    for peer in [&report.cases[0], &report.cases[3]] {
        assert_eq!(peer.render_status, review::RenderStatus::Rendered);
        assert_eq!(peer.verdict, review::Verdict::Pass);
    }
    samples["request:mixed"] = input;
    samples["200:mixed"] = wire(report);
    mixed.suite.cases.truncate(1);
    let success = review::verify_label(&mixed).unwrap();
    assert_eq!(success.verdict, review::Verdict::Pass);
    samples["request:pass"] = json!(mixed);
    samples["200:pass"] = wire(success);

    // provided checks the original sample. absent scopes output, not presence in
    // the request. Exercise both selectors on the same successfully rendered case.
    let mut checks = samples["request:pass"].clone();
    checks["suite"]["requirements"] = json!([
        {"id":"supplied", "check":"provided", "binding":{"field":"guest"}},
        {"id":"no-code", "check":"absent", "binding":{"field":"guest"}, "channel":"barcode",
         "region_mm":{"x":0,"y":0,"width":80,"height":35}, "case_ids":["unicode"]}
    ]);
    let report = review::verify_label(&decode(&checks)).unwrap();
    assert_eq!(report.verdict, review::Verdict::Pass);
    samples["request:selectors"] = checks;
    samples["200:selectors"] = wire(report);
}

// A syntactically valid envelope with an uninterpretable layout is a 200
// domain result in all three operations, not a malformed-contract error.
fn unsupported_source(samples: &mut Value) {
    let source = json!({
        "kind": "thermal", "format": "zpl", "source_dpi": 203, "bytes_base64": "Pz8/"
    });
    let input = json!({"source": source});
    let inspect = review::inspect_label(&decode(&input)).unwrap();
    assert_eq!(inspect.status, review::InspectStatus::Blocked);
    samples["inspectLabel"]["request:unreadable"] = input.clone();
    samples["inspectLabel"]["200:unreadable"] = wire(inspect);
    let preview = review::preview_label(&decode(&input)).unwrap();
    assert!(matches!(preview, review::PreviewResponse::Blocked { .. }));
    samples["previewLabel"]["request:unreadable"] = input;
    samples["previewLabel"]["200:unreadable"] = wire(preview);
    let mut input: Value = serde_json::from_str(fixture!("verify-badge")).unwrap();
    input["source"] = source;
    input["suite"]["cases"].as_array_mut().unwrap().truncate(1);
    let verify = review::verify_label(&decode(&input)).unwrap();
    assert_eq!(verify.verdict, review::Verdict::Inconclusive);
    samples["verifyLabel"]["request:unreadable"] = input;
    samples["verifyLabel"]["200:unreadable"] = wire(verify);
}

fn invalid_requests(inputs: &Value) {
    type Mutation = (String, String, String, Value);
    let mutations: Vec<Mutation> = serde_json::from_str(fixture!("invalid-contracts")).unwrap();
    for (name, pointer, member, value) in mutations {
        let mut input = inputs[&name].clone();
        input.pointer_mut(&pointer).unwrap()[&member] = value;
        let bytes = serde_json::to_vec(&input).unwrap();
        let valid =
            match name.split_once('-').unwrap().0 {
                "inspect" => serde_json::from_slice::<InspectRequest>(&bytes)
                    .is_ok_and(|r| r.validate().is_ok()),
                "preview" => serde_json::from_slice::<PreviewRequest>(&bytes)
                    .is_ok_and(|r| r.validate().is_ok()),
                "verify" => serde_json::from_slice::<VerifyRequest>(&bytes)
                    .is_ok_and(|r| r.validate().is_ok()),
                _ => unreachable!(),
            };
        assert!(!valid, "accepted {name} {pointer}/{member}");
    }
    let mut seats: VerifyRequest = decode(&inputs["verify-disabled-seats"]);
    seats.suite.requirements[0].case_ids = Some(vec!["unknown".into()]);
    assert!(seats.validate().is_err());
    seats.suite.requirements[0].case_ids = None;
    seats.suite.cases[0]
        .expected
        .insert("unknown".into(), vec![]);
    assert!(seats.validate().is_err());
    seats.suite.cases[0].expected.clear();
    let mut table = inputs["verify-disabled-seats"]["suite"]["cases"][0]["data"]["tickets"].clone();
    let rows = table["value"]["rows"].as_array_mut().unwrap();
    for index in 3..=review::MAX_INPUT_ROWS {
        let mut row = rows[0].clone();
        row["id"]["value"] = json!(index.to_string());
        rows.push(row);
    }
    seats.suite.cases[0].data = decode(&json!({"tickets": table}));
    seats.validate().unwrap();
    // The row limit is over the whole request, not per table or per case.
    let mut next = seats.suite.cases[0].clone();
    next.id = "another-case".into();
    seats.suite.cases.push(next);
    assert_eq!(
        seats.validate(),
        Err(ReviewError::LimitExceeded("input_rows"))
    );
    seats.suite.cases.truncate(1);
    // Duplicate keys stay invalid across round-trips. A later empty value must
    // not hide oversized arrays in the original record from the row budget.
    let rows = vec!["{}"; review::MAX_INPUT_ROWS + 1].join(",");
    let invalid = format!(r#"{{"tickets":{{"value":{{"rows":[{rows}]}}}},"tickets":{{}}}}"#);
    let data: review::CaseData = serde_json::from_str(&invalid).unwrap();
    assert!(data.record().is_none());
    assert_eq!(serde_json::to_string(&data).unwrap(), invalid);
    seats.suite.cases[0].data = data;
    assert_eq!(
        seats.validate(),
        Err(ReviewError::LimitExceeded("input_rows"))
    );
    let mut corrupted = inputs["inspect-translation"].clone();
    corrupted["source"]["translation"]["document"]["source_dpi"] = json!(300);
    assert!(decode::<InspectRequest>(&corrupted).validate().is_err());
}

fn invalid_reports(samples: &Value) {
    type Mutation = (String, String, String, String, Value);
    let mutations: Vec<Mutation> = serde_json::from_str(fixture!("invalid-reports")).unwrap();
    for (operation, sample, pointer, member, value) in mutations {
        let mut report = samples[&operation][&sample].clone();
        report.pointer_mut(&pointer).unwrap()[&member] = value;
        let bytes = serde_json::to_vec(&report).unwrap();
        let valid = match operation.as_str() {
            "inspectLabel" => serde_json::from_slice::<review::InspectResponse>(&bytes).is_ok(),
            "previewLabel" => serde_json::from_slice::<review::PreviewResponse>(&bytes).is_ok(),
            "verifyLabel" => serde_json::from_slice::<review::VerifyResponse>(&bytes).is_ok(),
            _ => unreachable!(),
        };
        assert!(!valid, "accepted {operation} {sample} {pointer}/{member}");
    }
}

async fn responses(samples: &mut Value) {
    for (error, status) in [
        (ApiError::BadInput, 400),
        (ApiError::Unauthorized, 401),
        (ApiError::Forbidden, 403),
        (ApiError::NotFound, 404),
        (ReviewError::VersionMismatch.into(), 409),
        (ApiError::TooLarge, 413),
        (ApiError::MediaType, 415),
        (ReviewError::LimitExceeded("input_rows").into(), 422),
        (ApiError::ReviewBusy, 429),
        (ReviewError::Cancelled.into(), 503),
    ] {
        let response = error.into_response();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        if status == 429 {
            assert_eq!(response.headers()[header::RETRY_AFTER], "1");
        }
        let bytes = to_bytes(response.into_body(), 256).await.unwrap();
        let body: review::ReviewErrorBody = serde_json::from_slice(&bytes).unwrap();
        for (name, _, _) in OPERATIONS {
            samples[name][status.to_string()] = json!(body);
        }
    }
    // Call the real router with each documented body. Authorization fails before
    // any database, storage or worker use. No listener or access token is needed.
    init_http_tls();
    let app = App {
        db: PgPool::connect_lazy("postgres://127.0.0.1:1/unused").unwrap(),
        storage: Storage::new(
            "http://127.0.0.1:1/unused/revisions",
            "http://127.0.0.1:1/unused/jobs",
            None,
        )
        .unwrap(),
        auth: Auth::Local(Default::default()),
        claim_epoch: None,
    };
    for (name, path, _) in OPERATIONS {
        for surface in [Surface::Local, Surface::Api, Surface::Agent] {
            let request = Request::post(format!("/v1/tenants/{}{path}", Uuid::from_u128(1)))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&samples[name]["request"]).unwrap(),
                ))
                .unwrap();
            let response = router(app.clone(), surface, None)
                .oneshot(request)
                .await
                .unwrap();
            if matches!(surface, Surface::Agent) {
                assert_eq!(response.status(), StatusCode::NOT_FOUND);
                continue;
            }
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
            assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
            let bytes = to_bytes(response.into_body(), 256).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                samples[name]["401"]
            );
        }
    }
}
