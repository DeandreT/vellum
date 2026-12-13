//! Exercise the actual private wire types without storage, a listener or credentials.
use super::*;
use serde_json::{Value, json};

fn repeating_rows(samples: &mut Value, carton: &ir::Template) {
    let mut template = ir::Template::from_json(include_bytes!(
        "../../../qualification/f03/order-lines.vellum"
    ))
    .unwrap();
    // Use the actual service dimensions, retaining the row fixture's margins.
    template.stock.width = carton.stock.width;
    template.stock.height = carton.stock.height;
    let plain = checked_package(&template, 1);
    template.operator_form = Some(ir::OperatorForm {
        title: "Order detail".into(),
        fields: vec![ir::FormField {
            variable: "order_lines".into(),
            label: "Order lines".into(),
        }],
    });
    let portable = checked_package(&template, 2);
    assert!(serde_json::to_vec(&portable).unwrap().len() <= MAX_CONTENT);
    samples["publishRevision"]["request:rows"] = json!(plain);
    samples["publishRevision"]["request:rows_form"] = json!(portable);
    let mut input = samples["submitJob"]["request"].clone();
    let data: Record =
        serde_json::from_str(include_str!("../../../qualification/f03/order-lines.json")).unwrap();
    input["data"] = json!(data);
    let request: Submit = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(json!(request), input);
    let label = compile(
        &portable.verify().unwrap(),
        &data,
        OutputFormat::Zpl,
        CompileOptions::default(),
    )
    .unwrap();
    assert!(!label.bytes.is_empty() && label.bytes.len() <= MAX_CONTENT);
    samples["submitJob"]["request:rows"] = input;
    rich_text(samples, template.clone(), &data);
    template.schema_version = 2;
    assert!(RevisionPackage::new(&template).is_err());
    template.schema_version = 5;
    assert!(RevisionPackage::new(&template).is_err());
}

fn rich_text(samples: &mut Value, mut template: ir::Template, data: &Record) {
    let heading = template
        .elements
        .iter()
        .position(|e| e.id == "heading")
        .unwrap();
    let ir::Content::ShapedText { style, .. } = &template.elements[heading].content else {
        panic!("expected shaped heading")
    };
    let span = ir::TextSpan {
        text: "0042".into(),
        font: Some(style.font.clone()),
        underline: true,
    };
    template.elements[heading].content = ir::Content::RichText {
        spans: vec![span],
        style: style.clone(),
    };
    assert!(matches!(
        RevisionPackage::new(&template),
        Err(ir::Invalid::RichText { .. })
    ));
    template.schema_version = ir::RICH_TEXT_SCHEMA_VERSION;
    let portable = checked_package(&template, 2);
    let label = compile(
        &portable.verify().unwrap(),
        data,
        OutputFormat::Zpl,
        CompileOptions::default(),
    )
    .unwrap();
    assert!(!label.bytes.is_empty() && label.bytes.len() <= MAX_CONTENT);
    samples["publishRevision"]["request:rich_form"] = json!(portable);
    let form = template.operator_form.take();
    samples["publishRevision"]["request:rich"] = json!(checked_package(&template, 1));

    // Only the explicit run face is used. An absent base or fallback
    // distinguishes portable form packages from legacy packages.
    let missing = Sha256Digest::of(b"unavailable rich text face");
    for base in [false, true] {
        let mut incomplete = template.clone();
        let ir::Content::RichText { style, .. } = &mut incomplete.elements[heading].content else {
            unreachable!()
        };
        if base {
            style.font = missing.clone();
        } else {
            style.fallback.push(missing.clone());
        }
        RevisionPackage::new(&incomplete).unwrap().verify().unwrap();
        incomplete.operator_form = form.clone();
        assert!(matches!(
            RevisionPackage::new(&incomplete),
            Err(ir::Invalid::Font(_))
        ));
    }
    let ir::Content::RichText { spans, .. } = &mut template.elements[heading].content else {
        unreachable!()
    };
    spans[0].font = Some(missing);
    for presentation in [None, form] {
        template.operator_form = presentation;
        assert!(matches!(
            RevisionPackage::new(&template),
            Err(ir::Invalid::RichText { .. })
        ));
    }
}

fn checked_package(template: &ir::Template, version: u16) -> RevisionPackage {
    let package = RevisionPackage::new(template).unwrap();
    let bytes = serde_json::to_vec(&package).unwrap();
    let request: RevisionPackage = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(request.verify().unwrap(), *template);
    let body = serde_json::to_value(&request).unwrap();
    assert_eq!(body["manifest"]["package_version"], version);
    // Keep the canonical template, digest and length intact. Only verify()
    // can detect a supported package version paired with the wrong form.
    for wrong in [3 - version, 3] {
        let mut invalid = body.clone();
        invalid["manifest"]["package_version"] = json!(wrong);
        let request: RevisionPackage = serde_json::from_value(invalid).unwrap();
        assert!(request.verify().is_err());
    }
    request
}

#[tokio::test]
async fn wire_samples() {
    let spec: Value = serde_json::from_str(include_str!("../../openapi.json")).unwrap();
    let paths = &spec["paths"];
    let jobs = &paths["/v1/tenants/{tenant}/jobs"]["post"];
    let body = &jobs["requestBody"]["content"]["application/json"]["example"];
    let request: Submit = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(serde_json::to_value(&request).unwrap(), *body);
    assert_eq!(
        request.data.clone().unwrap(),
        serde_json::from_str::<Record>(include_str!("../../../examples/carton-data.json")).unwrap()
    );
    let mut extra = body.clone();
    extra["unexpected"] = json!(true);
    assert!(serde_json::from_value::<Submit>(extra).is_err());
    let mut headers = HeaderMap::new();
    let key = spec["components"]["parameters"]["Key"]["example"]
        .as_str()
        .unwrap();
    headers.insert("idempotency-key", key.parse().unwrap());
    assert_eq!(idempotency(&headers).unwrap().to_string(), key);
    let mut template =
        ir::Template::from_json(include_bytes!("../../../examples/carton-4x6.vellum")).unwrap();
    let package = checked_package(&template, 1);
    template.operator_form = Some(ir::OperatorForm {
        title: "Confirm carton".into(),
        fields: vec![ir::FormField {
            variable: "order".into(),
            label: "Order number".into(),
        }],
    });
    let with_form = checked_package(&template, 2);
    let (lookup_package, lookup_request) = lookup_table(&template, body);
    let published = Published {
        revision_id: request.revision_id,
        sha256: Sha256Digest::of(&serde_json::to_vec(&package).unwrap()),
    };
    let receipt = &paths["/v1/agent/attempts/{attempt}/receipt"]["put"]["requestBody"]["content"]["application/json"]
        ["example"];
    let claim = agent::openapi_claim(receipt.clone());
    let submitted = Submitted {
        job_id: Uuid::from_u128(1),
    };
    let mut status = JobStatus {
        original_job_id: None,
        job_id: submitted.job_id,
        revision_id: request.revision_id,
        site_id: request.site_id,
        printer_id: request.printer_id.clone(),
        content_sha256: Sha256Digest::of(b"sample").as_str().into(),
        content_length: 6,
        state: "held".into(),
    };
    let mut samples = json!({
        "publishRevision": {"request": package, "request:v2": with_form, "201": published, "200": published},
        "submitJob": {"request": request, "request:table": lookup_request, "201": submitted, "200": submitted},
        "jobStatus": {"200": status},
        "claimAttempt": {"200": claim},
        "unresolvedAttempts": {"200": [claim]},
        "recordReceipt": {"request": receipt},
    });
    release::openapi_samples(&mut samples);
    samples["operatorContext"] = release::lookup::openapi_context().await;
    let mut lookup = body.clone();
    lookup.as_object_mut().unwrap().remove("data");
    lookup["lookup_id"] = samples["lookupOrder"]["200"]["lookup_id"].clone();
    let mut proof = samples["activePublication"]["200"].clone();
    lookup["revision_id"] = proof
        .as_object_mut()
        .unwrap()
        .remove("revision_id")
        .unwrap();
    lookup["publication_proof"] = proof;
    let scoped: Submit = serde_json::from_value(lookup.clone()).unwrap();
    assert_eq!(serde_json::to_value(scoped).unwrap(), lookup);
    samples["submitJob"]["request:lookup"] = lookup;
    let mut batch = body.clone();
    batch.as_object_mut().unwrap().remove("data");
    batch["production"] = json!({
        "counter_id": Uuid::from_u128(7),
        "publication": samples["submitJob"]["request:lookup"]["publication_proof"],
        "records": [{"record_id": "J01-0001", "data": {"item":{"type":"text","value":"000042"}}}]
    });
    batch["revision_id"] = samples["submitJob"]["request:lookup"]["revision_id"].clone();
    let parsed: Submit = serde_json::from_value(batch.clone()).unwrap();
    assert_eq!(
        parsed.production.as_ref().unwrap().serial_count().unwrap(),
        1
    );
    samples["submitJob"]["request:batch"] = batch.clone();
    samples["submitJob"]["request:normalized"] = serde_json::to_value(parsed).unwrap();
    batch["production"]["copies_per_serial"] = Value::Null;
    assert!(serde_json::from_value::<Submit>(batch).is_err());
    status.original_job_id = Some(status.job_id);
    status.job_id = Uuid::from_u128(9);
    samples["jobStatus"]["200:reprint"] = json!(status);
    production::openapi_samples(
        &mut samples,
        Submitted {
            job_id: status.job_id,
        },
    );
    crate::administration::openapi::samples(&mut samples);
    offline::openapi::samples(&mut samples);
    for error in [
        ApiError::Unauthorized,
        ApiError::Forbidden,
        ApiError::NotFound,
        ApiError::Conflict,
        ApiError::StalePublication,
        ApiError::IdempotencyConflict,
        ApiError::LookupExpired,
        ApiError::Invalid,
        ApiError::Unavailable,
    ] {
        let response = error.into_response();
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
        }
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let case = format!("{}:{}", status.as_str(), body["error"]);
        for operation in [
            "prepareOffline",
            "checkoutOffline",
            "offlineReceipt",
            "changeIdentity",
            "fleetInventory",
            "exportTenantAudit",
            "exportSiteAudit",
        ] {
            let supported = match status.as_u16() {
                401 | 403 | 422 | 503 => true,
                404 => !operation.starts_with("export"),
                409 if body["error"] == "stale_publication" => {
                    matches!(operation, "prepareOffline" | "checkoutOffline")
                }
                409 if body["error"] == "conflict" => matches!(
                    operation,
                    "prepareOffline" | "checkoutOffline" | "offlineReceipt" | "changeIdentity"
                ),
                _ => false,
            };
            if supported {
                samples[operation][case.as_str()] = body.clone();
            }
        }
        samples["submitJob"][case] = body;
    }
    samples["publishRevision"]["request:table"] = json!(lookup_package);
    repeating_rows(&mut samples, &template);
    if let Some(path) = std::env::var_os("VELLUM_OPENAPI_SAMPLES") {
        std::fs::write(path, serde_json::to_vec(&samples).unwrap()).unwrap();
    }
}

fn lookup_table(carton: &ir::Template, body: &Value) -> (RevisionPackage, Submit) {
    let mut template = carton.clone();
    template.variables.get_mut("destination").unwrap().kind = ir::ValueType::LookupTable;
    template
        .operator_form
        .as_mut()
        .unwrap()
        .fields
        .push(ir::FormField {
            variable: "destination".into(),
            label: "Facilities".into(),
        });
    let field = template
        .elements
        .iter_mut()
        .find(|e| e.id == "destination")
        .unwrap();
    let ir::Content::Field { value, .. } = &mut field.content else {
        panic!("expected carton destination field")
    };
    *value = ir::Expr::Lookup {
        table: "destination".into(),
        key: Box::new(ir::Expr::Literal("000042".into())),
        column: "facility".into(),
        column_type: ir::ValueType::Text,
    };
    let package = checked_package(&template, 2);
    let mut input = body.clone();
    input["data"]["destination"] = json!({
        "type": "lookup_table",
        "value": {
            "key": "code", "columns": {"code": "text", "facility": "text"},
            "rows": [{"code": {"type": "text", "value": "000042"}, "facility": body["data"]["destination"]}]
        }
    });
    let request: Submit = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(json!(request), input);
    let mut data: Record = serde_json::from_value(input["data"].clone()).unwrap();
    let render = |record: &Record| {
        compile(
            &template,
            record,
            OutputFormat::Zpl,
            CompileOptions::default(),
        )
    };
    assert!(!render(&data).unwrap().bytes.is_empty());
    assert!(compile(carton, &data, OutputFormat::Zpl, CompileOptions::default()).is_err());
    let ir::Value::LookupTable(table) = data.get_mut("destination").unwrap() else {
        panic!("expected external table")
    };
    table.rows.push(table.rows[0].clone());
    assert!(render(&data).is_err());
    let duplicate = r#"{"type":"lookup_table","value":{"key":"k","columns":{"k":"text","k":"text"},"rows":[]}}"#;
    assert!(serde_json::from_str::<ir::Value>(duplicate).is_err());
    let duplicate_cell = r#"{"type":"lookup_table","value":{"key":"k","columns":{"k":"text"},"rows":[{"k":{"type":"text","value":"a"},"k":{"type":"text","value":"b"}}]}}"#;
    assert!(serde_json::from_str::<ir::Value>(duplicate_cell).is_err());
    (package, request)
}
