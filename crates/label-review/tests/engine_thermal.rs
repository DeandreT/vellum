#![cfg(feature = "engine")]

use base64::{Engine, engine::general_purpose::STANDARD};
use ir::Sha256Digest;
use label_review::*;
use serde_json::json;

const COMPLETE: &[u8] = b"^XA^PW600^LL300^FO20,20^A0N,30,18^FD[[guest]]^FS^XZ";

fn thermal(bytes: &[u8]) -> ThermalSource {
    serde_json::from_value(json!({
        "format":"zpl", "source_dpi":300, "bytes_base64":STANDARD.encode(bytes),
        "tokens":{"[[guest]]":"guest"}
    }))
    .unwrap()
}

fn verification(source: Source) -> VerifyRequest {
    let mut request: VerifyRequest =
        serde_json::from_str(include_str!("../fixtures/verify-badge.json")).unwrap();
    request.source = source;
    request.suite.cases.truncate(1);
    request.suite.requirements[0].element_id = Some("element-1".into());
    request
}

fn verify(source: Source) -> VerifyResponse {
    verify_label(&verification(source)).unwrap()
}

fn preview(source: Source, strict: bool) -> Result<PreviewResponse, ReviewError> {
    let mut request: PreviewRequest =
        serde_json::from_str(include_str!("../fixtures/preview-badge.json")).unwrap();
    request.source = source;
    request.strict = strict;
    preview_label(&request)
}

#[test]
fn raw_bytes_and_source_dot_dimensions_are_independent_of_output_dpi() {
    let mut stream = thermal(COMPLETE);
    stream.stock_mm = Some(serde_json::from_value(json!({"width":50.81,"height":25.4})).unwrap());
    let result = verify(Source::Thermal(stream));
    assert_eq!(result.verdict, Verdict::Pass);
    assert_eq!(
        result.identity.thermal_sha256,
        Some(Sha256Digest::of(COMPLETE))
    );
    let provenance = result.identity.stock.unwrap();
    assert_eq!(result.target.dpi.get(), 203);
    assert_eq!(provenance.source_dpi.unwrap().get(), 300);
    assert_eq!(provenance.declared_width_mm.unwrap().mm(), 50.8);
    assert_eq!(provenance.effective_mm.unwrap().width.mm(), 50.8);
    assert_eq!(provenance.supplied_mm.unwrap().width.mm(), 50.81);
}

#[test]
fn empty_dimension_commands_are_not_declarations_at_source_dpi() {
    let bytes = b"^XA^PW^LL^FO20,20^A0N,30,18^FD[[guest]]^FS^XZ";
    let mut stream = thermal(bytes);
    let missing = verify(Source::Thermal(stream.clone()));
    assert_eq!(missing.verdict, Verdict::Inconclusive);
    assert_eq!(missing.cases[0].render_status, RenderStatus::Blocked);
    assert!(
        missing
            .diagnostics
            .iter()
            .any(|d| d.code == "missing_stock")
    );
    assert!(missing.identity.template_sha256.is_none());
    let stock = missing.identity.stock.unwrap();
    assert_eq!(stock.source_dpi.unwrap().get(), 300);
    assert!(stock.declared_width_mm.is_none() && stock.declared_height_mm.is_none());
    assert!(stock.effective_mm.is_none() && stock.supplied_mm.is_none());
    assert!(matches!(
        preview(Source::Thermal(stream.clone()), false).unwrap(),
        PreviewResponse::Blocked { .. }
    ));

    // Neither dimension matches the parser's historical 812 x 1218 dot defaults.
    let supplied = serde_json::from_value(json!({"width":50.8,"height":25.4})).unwrap();
    stream.stock_mm = Some(supplied);
    let report = verify(Source::Thermal(stream.clone()));
    assert_eq!(report.verdict, Verdict::Pass);
    assert_eq!(
        report.identity.thermal_sha256,
        Some(Sha256Digest::of(bytes))
    );
    let stock = report.identity.stock.unwrap();
    assert!(stock.declared_width_mm.is_none() && stock.declared_height_mm.is_none());
    assert_eq!(stock.supplied_mm, Some(supplied));
    assert_eq!(stock.effective_mm, Some(supplied));
    assert!(matches!(
        preview(Source::Thermal(stream), true).unwrap(),
        PreviewResponse::Rendered { .. }
    ));
}

#[test]
fn conflicting_guessed_or_unmapped_sources_cannot_clear_verification() {
    let mut stream = thermal(b"^XA^PW600^FO20,20^FD[[guest]]^FS^XZ");
    let info = inspect_label(&InspectRequest {
        source: Source::Thermal(stream.clone()),
        strict: false,
    })
    .unwrap();
    assert_eq!(info.status, InspectStatus::Blocked);
    assert!(info.stock_mm.is_none() && info.identity.template_sha256.is_none());
    assert_eq!(info.layers.len(), 1);
    assert_eq!(
        verify(Source::Thermal(stream.clone())).verdict,
        Verdict::Inconclusive
    );
    assert!(matches!(
        preview(Source::Thermal(stream.clone()), false).unwrap(),
        PreviewResponse::Blocked { .. }
    ));
    stream.stock_mm = Some(serde_json::from_value(json!({"width":50.8,"height":32})).unwrap());
    let result = verify(Source::Thermal(stream.clone()));
    assert_eq!(result.verdict, Verdict::Pass);
    let stock = result.identity.stock.unwrap();
    assert!(stock.declared_height_mm.is_none());
    assert_eq!(stock.effective_mm.unwrap().height.mm(), 32.0);
    stream.stock_mm = Some(serde_json::from_value(json!({"width":49,"height":32})).unwrap());
    let conflict = verify(Source::Thermal(stream));
    assert_eq!(conflict.verdict, Verdict::Fail);
    assert!(
        conflict
            .diagnostics
            .iter()
            .any(|item| item.code == "stock_conflict")
    );
    let mut wrong = thermal(COMPLETE);
    wrong
        .tokens
        .insert("[[SECRET-NOT-MATCHED]]".into(), "unused".into());
    let unused = verify(Source::Thermal(wrong.clone()));
    assert_eq!(unused.verdict, Verdict::Fail);
    assert!(
        unused
            .diagnostics
            .iter()
            .any(|item| item.code == "unused_token")
    );
    assert!(
        !serde_json::to_string(&unused)
            .unwrap()
            .contains("SECRET-NOT-MATCHED")
    );
    assert!(matches!(
        preview(Source::Thermal(wrong), false).unwrap(),
        PreviewResponse::Blocked { .. }
    ));
}

#[test]
fn partial_thermal_recovery_cannot_prove_a_field_is_unexpected() {
    let stream = thermal(b"^XA^PW600^LL300^ZZprivate^FO20,20^FD[[guest]]^FS^XZ");
    let mut request = verification(Source::Thermal(stream));
    let CaseData::Record(record) = &mut request.suite.cases[0].data else {
        unreachable!()
    };
    record.insert("other".into(), ir::Value::Text("private".into()));
    let report = verify_label(&request).unwrap();
    assert_eq!(report.verdict, Verdict::Inconclusive);
    let case = &report.cases[0];
    assert_eq!(case.render_status, RenderStatus::Blocked);
    assert!(
        !case
            .diagnostics
            .iter()
            .any(|d| d.code == "unexpected_input")
    );
}

#[test]
fn strict_import_distinguishes_exploration_from_proof_and_hides_parser_errors() {
    let stream = thermal(b"^XA^PW600^LL300^ZZprivate^FO20,20^FD[[guest]]^FS^XZ");
    let source = Source::Thermal(stream);
    let result = verify(source.clone());
    assert_eq!(result.verdict, Verdict::Inconclusive);
    assert_eq!(result.cases[0].render_status, RenderStatus::Blocked);
    assert!(matches!(
        preview(source.clone(), true).unwrap(),
        PreviewResponse::Blocked { .. }
    ));
    assert!(matches!(
        preview(source, false).unwrap(),
        PreviewResponse::Rendered { .. }
    ));
    let invalid = verify(Source::Thermal(thermal(b"^XA^PWprivate^LL300^XZ")));
    assert_eq!(invalid.verdict, Verdict::Inconclusive);
    assert!(!serde_json::to_string(&invalid).unwrap().contains("private"));
}

fn translated() -> TranslationV1 {
    let document = TranslationDocument::Thermal(thermal(COMPLETE));
    TranslationV1 {
        schema: TranslationSchema::V1,
        translator: Translator {
            name: "fixture".into(),
            version: "1".into(),
        },
        original_sha256: Sha256Digest::of(b"wrapper"),
        mapping_sha256: Sha256Digest::of(b"mapping"),
        document_sha256: document.sha256().unwrap(),
        document,
        metadata: TranslationMetadata {
            stream_sha256: Some(Sha256Digest::of(b"adapter-reported only")),
            ..Default::default()
        },
        fragments: vec![
            serde_json::from_value(json!({
                "id":"base", "span":{"start":4,"end":60}, "state":"active",
                "element_ids":["element-1"],
                "bindings":[{"binding":{"field":"guest"},"role":"value","channel":"text"}]
            }))
            .unwrap(),
        ],
        diagnostics: Vec::new(),
    }
}

#[test]
fn thermal_translation_validates_document_and_active_references_not_adapter_claims() {
    let source = |translation| Source::Translation {
        translation: Box::new(translation),
    };
    let mut translation = translated();
    let result = verify(source(translation.clone()));
    assert_eq!(result.verdict, Verdict::Pass);
    assert_eq!(
        result.identity.thermal_sha256,
        Some(Sha256Digest::of(COMPLETE))
    );
    let identity = result.identity.translation.unwrap();
    assert!(identity.adapter_reported);
    assert_ne!(identity.stream_sha256, result.identity.thermal_sha256);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "reported_stream_mismatch")
    );
    translation.fragments[0].element_ids[0] = "missing".into();
    assert!(matches!(
        preview(source(translation), true),
        Err(ReviewError::InvalidRequest(_))
    ));
    let mut translation = translated();
    translation.fragments[0].bindings[0].role = Role::Condition;
    assert!(matches!(
        preview(source(translation), true),
        Err(ReviewError::InvalidRequest(_))
    ));
    let mut translation = translated();
    let TranslationDocument::Thermal(stream) = &mut translation.document else {
        unreachable!()
    };
    stream.tokens.clear();
    assert!(matches!(
        preview(source(translation), true),
        Err(ReviewError::InvalidRequest(_))
    ));
    let mut translation = translated();
    translation.fragments[0].state = FragmentState::Unsupported;
    assert_eq!(
        verify(source(translation.clone())).verdict,
        Verdict::Inconclusive
    );
    assert!(matches!(
        preview(source(translation), false).unwrap(),
        PreviewResponse::Blocked { .. }
    ));
}
