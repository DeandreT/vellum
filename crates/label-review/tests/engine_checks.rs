#![cfg(feature = "engine")]

use label_review::*;
use serde_json::{Value, json};

fn badge() -> Value {
    let mut input: Value =
        serde_json::from_str(include_str!("../fixtures/verify-badge.json")).unwrap();
    input["suite"]["cases"] = json!([{"id":"one", "data":{"guest":{"type":"text","value":"abc"}}}]);
    input
}

fn verify(request: &Value) -> CaseResult {
    let input: VerifyRequest = serde_json::from_str(&request.to_string()).unwrap();
    verify_label(&input).unwrap().cases.remove(0)
}

#[test]
fn a_matching_literal_control_or_other_field_is_not_output_proof() {
    let mut request = badge();
    let layer = &mut request["source"]["template"]["elements"][0];
    layer["show_when"] = json!({"kind":"present","value":"guest"});
    layer["content"] = json!({"kind":"text","text":"abc","style":{"size":6}});
    let case = verify(&request);
    assert_eq!(case.checks[0].code, "required_output_missing");
    assert!(
        case.evidence
            .iter()
            .any(|e| e.role == Role::Condition && e.channel.is_none())
    );
    assert!(
        case.evidence
            .iter()
            .any(|e| e.source == ValueSource::Literal)
    );
    request["source"]["template"]["variables"]["copy"] = json!({"kind":"text"});
    request["suite"]["cases"][0]["data"]["copy"] = json!({"type":"text","value":"abc"});
    request["source"]["template"]["elements"][0]["content"] = json!({
        "kind":"field","value":{"kind":"field","value":"copy"},"style":{"size":6}
    });
    assert_eq!(verify(&request).verdict, Verdict::Fail);
    request["suite"]["requirements"][0]["check"] = json!("absent");
    assert_eq!(verify(&request).verdict, Verdict::Pass);
}

#[test]
fn failed_render_has_no_output_evidence_but_provided_is_still_checked() {
    let mut request = badge();
    request["suite"]["cases"][0]["data"] = json!({});
    request["suite"]["requirements"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id":"sent","check":"provided","binding":{"field":"guest"}
        }));
    let case = verify(&request);
    assert_eq!(case.render_status, RenderStatus::Failed);
    assert_eq!(case.verdict, Verdict::Fail);
    assert!(case.output.is_none() && case.evidence.is_empty());
    assert_eq!(case.checks[0].verdict, Verdict::Inconclusive);
    assert_eq!(case.checks[1].code, "missing_input");
    assert_eq!(case.checks[1].verdict, Verdict::Fail);
}

#[test]
fn unsupported_fragment_blocks_output_without_erasing_the_template_schema() {
    let mut request = badge();
    request["source"]["template"]["variables"]["guest"]["default"] =
        json!({"type":"text","value":"Private"});
    let document: TranslationDocument = serde_json::from_value(request["source"].take()).unwrap();
    request["source"] = json!({
        "kind":"translation", "translation":{
            "schema":"vellum.translation.v1", "translator":{"name":"fixture","version":"1"},
            "original_sha256":ir::Sha256Digest::of(b"wrapper"),
            "mapping_sha256":ir::Sha256Digest::of(b"mapping"),
            "document_sha256":document.sha256().unwrap(), "document":document,
            "fragments":[{"id":"other", "state":"unsupported", "span":{"start":1,"end":5}}]
        }
    });
    request["suite"]["requirements"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id":"supplied","check":"provided","binding":{"field":"guest"}
        }));
    request["suite"]["cases"] = json!([
        {"id":"wrong-type", "data":{"guest":{"type":"integer","value":42}}},
        {"id":"valid", "data":{"guest":{"type":"text","value":"abc"}}},
        {"id":"excluded", "data":{"guest":{"type":"text","value":"abc"}}, "exclude_from_binding":["guest"]},
        {"id":"default", "data":{}}
    ]);
    let request: VerifyRequest = serde_json::from_str(&request.to_string()).unwrap();
    let report = verify_label(&request).unwrap();
    assert_eq!(report.verdict, Verdict::Fail);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == "unsupported_construct")
    );
    let wrong = &report.cases[0];
    assert_eq!(wrong.render_status, RenderStatus::Failed);
    assert_eq!(wrong.verdict, Verdict::Fail);
    assert_eq!(wrong.checks[1].verdict, Verdict::Fail);
    assert_eq!(wrong.checks[1].code, "invalid_input");
    assert!(
        wrong.diagnostics.iter().any(|d| {
            d.code == "invalid_input_type" && d.pointer == "/suite/cases/0/data/guest"
        })
    );
    let valid = &report.cases[1];
    assert_eq!(valid.render_status, RenderStatus::Blocked);
    assert_eq!(valid.verdict, Verdict::Inconclusive);
    assert_eq!(valid.checks[1].verdict, Verdict::Pass);
    assert!(report.cases[2].excluded.is_empty());
    assert!(
        report.cases[2]
            .diagnostics
            .iter()
            .any(|d| d.code == "declared_input_excluded")
    );
    assert_eq!(report.cases[3].checks[1].code, "defaulted_input");
    for case in &report.cases {
        assert!(case.output.is_none() && case.evidence.is_empty());
        assert_eq!(case.checks[0].verdict, Verdict::Inconclusive);
    }
    assert!(!serde_json::to_string(&report).unwrap().contains("Private"));
    let preview = PreviewRequest {
        source: request.source,
        data: request.suite.cases[0].data.record().unwrap().clone(),
        target: request.suite.target,
        strict: true,
    };
    let PreviewResponse::Blocked { diagnostics, .. } = preview_label(&preview).unwrap() else {
        panic!("unsupported translation must not render");
    };
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "invalid_input_type" && d.pointer == "/data/guest")
    );
}

#[test]
fn defaults_never_satisfy_positive_checks_but_are_real_output_for_absence() {
    let mut request = badge();
    request["source"]["template"]["variables"]["guest"]["default"] =
        json!({"type":"text","value":"Private"});
    request["suite"]["cases"][0]["data"] = json!({});
    request["suite"]["requirements"] = json!([
        {"id":"p","check":"provided","binding":{"field":"guest"}},
        {"id":"e","check":"emitted","binding":{"field":"guest"},"channel":"text"},
        {"id":"a","check":"absent","binding":{"field":"guest"}}
    ]);
    let case = verify(&request);
    assert_eq!(case.render_status, RenderStatus::Rendered);
    assert_eq!(case.evidence[0].source, ValueSource::Default);
    assert!(case.checks.iter().all(|c| c.verdict == Verdict::Fail));
    assert_eq!(case.checks[0].code, "defaulted_input");
    assert_eq!(case.checks[2].code, "unexpected_output");
    assert!(!serde_json::to_string(&case).unwrap().contains("Private"));
    request["suite"]["cases"][0]["data"] = json!({"guest":{"type":"text","value":"   "}});
    assert_eq!(verify(&request).checks[0].code, "blank_input");
}

#[test]
fn compare_whole_channel_values_and_keep_the_original_scalar_types() {
    let mut request = badge();
    request["source"]["template"]["elements"][0]["content"]["value"] = json!({
        "kind":"concat","value":[{"kind":"literal","value":"ID-"},{"kind":"field","value":"guest"}]
    });
    assert_eq!(verify(&request).checks[0].code, "value_mismatch");
    request["suite"]["cases"][0]["expected"] = json!({"badge-name":["ID-abc"]});
    assert_eq!(verify(&request).verdict, Verdict::Pass);
    for (kind, value, expected) in [
        ("text", json!("0001"), "ID-0001"),
        ("integer", json!(0), "ID-0"),
        ("boolean", json!(false), "ID-false"),
        ("date", json!("2028-02-29"), "ID-2028-02-29"),
    ] {
        request["source"]["template"]["variables"]["guest"]["kind"] = json!(kind);
        request["suite"]["cases"][0]["data"]["guest"] = json!({"type":kind,"value":value});
        request["suite"]["cases"][0]["expected"]["badge-name"] = json!([expected]);
        assert_eq!(verify(&request).verdict, Verdict::Pass);
    }
}

#[test]
fn validate_before_excluding_and_never_erase_a_requirement() {
    let mut request = badge();
    request["suite"]["cases"][0]["data"]["other"] = json!({"type":"date","value":"2027-02-28"});
    let case = verify(&request);
    assert_eq!(case.render_status, RenderStatus::Failed);
    assert_eq!(case.checks[0].verdict, Verdict::Inconclusive);
    request["suite"]["cases"][0]["exclude_from_binding"] = json!(["other"]);
    request["suite"]["requirements"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id":"extra", "check":"provided", "binding":{"field":"other"}
        }));
    let case = verify(&request);
    assert_eq!(case.excluded, ["other"]);
    assert_eq!(case.verdict, Verdict::Pass);
    request["suite"]["cases"][0]["data"]["other"]["value"] = json!("2027-02-29");
    let case = verify(&request);
    assert_eq!(case.checks.len(), 2);
    assert_eq!(case.checks[1].verdict, Verdict::Fail);
    assert_eq!(case.render_status, RenderStatus::Failed);
    request["suite"]["cases"][0]["data"]["other"]["value"] = json!("2027-02-28");
    request["suite"]["cases"][0]["exclude_from_binding"] = json!(["guest", "other"]);
    let case = verify(&request);
    assert_eq!(case.excluded, ["other"]);
    assert_eq!(case.verdict, Verdict::Fail);
}

#[test]
fn final_region_clipping_occlusion_and_opaque_art_are_not_success() {
    let mut request = badge();
    request["suite"]["requirements"][0]["region_mm"] = json!({"x":0,"y":0,"width":8,"height":25});
    assert_eq!(verify(&request).verdict, Verdict::Fail);
    request["suite"]["requirements"][0]["region_mm"]["width"] = json!(79);
    assert_eq!(verify(&request).verdict, Verdict::Pass);
    let mut clipped = badge();
    clipped["source"]["template"]["elements"][0]["bounds"]["x"] = json!(78);
    assert_eq!(verify(&clipped).checks[0].code, "clipped");
    let mut covered = badge();
    covered["source"]["template"]["elements"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id":"cover","bounds":{"x":0,"y":0,"width":80,"height":35},"ink":"white",
            "content":{"kind":"rectangle","style":{"fill":true,"stroke":0}}
        }));
    assert_eq!(verify(&covered).verdict, Verdict::Fail);
    request["source"]["template"]["elements"][0]["content"] = json!({
        "kind":"raster","width":1,"height":1,"grayscale":[0]
    });
    assert_eq!(verify(&request).verdict, Verdict::Inconclusive);
    request["suite"]["requirements"][0]["check"] = json!("absent");
    assert_eq!(verify(&request).verdict, Verdict::Inconclusive);
}

#[test]
fn hidden_values_and_substituted_glyphs_are_not_faithful_emission() {
    let mut request = badge();
    request["source"]["template"]["variables"]["visible"] = json!({"kind":"boolean"});
    request["source"]["template"]["elements"][0]["show_when"] =
        json!({"kind":"field","value":"visible"});
    request["suite"]["cases"][0]["data"]["visible"] = json!({"type":"boolean","value":false});
    let hidden = verify(&request);
    assert_eq!(hidden.checks[0].reason.as_deref(), Some("hidden"));
    assert!(
        hidden
            .evidence
            .iter()
            .any(|e| e.outcome == Outcome::Hidden && e.role == Role::Value)
    );
    request["suite"]["requirements"][0]["check"] = json!("absent");
    assert_eq!(verify(&request).verdict, Verdict::Pass);

    let mut unsupported = badge();
    unsupported["suite"]["cases"][0]["data"]["guest"]["value"] = json!("漢");
    let substituted = verify(&unsupported);
    assert_eq!(substituted.verdict, Verdict::Fail);
    assert!(
        substituted
            .diagnostics
            .iter()
            .any(|d| d.code == "raster_glyph")
    );
    assert!(!serde_json::to_string(&substituted).unwrap().contains('漢'));
}

#[test]
fn a_matching_digital_link_caption_cannot_prove_the_uri_host_was_printed() {
    let mut request = badge();
    let layer = &mut request["source"]["template"]["elements"][0];
    layer["bounds"]["height"] = json!(26);
    layer["content"] = json!({
        "kind":"barcode", "style":{"symbology":"gs1_digital_link_qr","module":0.375,"human_readable":true},
        "value":{"kind":"concat","value":[
            {"kind":"literal","value":"https://"}, {"kind":"field","value":"guest"},
            {"kind":"literal","value":"/01/00012345600012"}
        ]}
    });
    request["suite"]["cases"][0]["data"]["guest"]["value"] = json!("labels.example");
    request["suite"]["cases"][0]["expected"] = json!({
        "uri":["https://labels.example/01/00012345600012"], "caption":["(01)00012345600012"]
    });
    request["suite"]["requirements"] = json!([
        {"id":"uri","check":"emitted","binding":{"field":"guest"},"channel":"barcode"},
        {"id":"caption","check":"emitted","binding":{"field":"guest"},"channel":"caption"},
        {"id":"no-host","check":"absent","binding":{"field":"guest"},"channel":"caption"}
    ]);
    let case = verify(&request);
    assert_eq!(case.render_status, RenderStatus::Rendered);
    assert_eq!(case.checks[0].verdict, Verdict::Pass);
    assert_eq!(case.checks[1].verdict, Verdict::Inconclusive);
    assert_eq!(case.checks[2].verdict, Verdict::Inconclusive);
    assert_eq!(case.verdict, Verdict::Inconclusive);
    assert!(
        !serde_json::to_string(&case)
            .unwrap()
            .contains("labels.example")
    );
}

#[test]
fn barcode_caption_and_plain_text_are_distinct_channels() {
    let mut request = badge();
    request["source"]["template"]["elements"][0]["content"] = json!({
        "kind":"barcode","value":{"kind":"field","value":"guest"},
        "style":{"symbology":"code128","module":0.25,"human_readable":true}
    });
    request["suite"]["requirements"] = json!([
        {"id":"symbol","check":"emitted","binding":{"field":"guest"},"channel":"barcode"},
        {"id":"caption","check":"emitted","binding":{"field":"guest"},"channel":"caption"},
        {"id":"plain","check":"absent","binding":{"field":"guest"},"channel":"text"}
    ]);
    assert_eq!(verify(&request).verdict, Verdict::Pass);
    request["source"]["template"]["elements"][0]["content"]["style"]["human_readable"] =
        json!(false);
    let case = verify(&request);
    assert_eq!(case.checks[0].verdict, Verdict::Pass);
    assert_eq!(case.checks[1].verdict, Verdict::Fail);
}
