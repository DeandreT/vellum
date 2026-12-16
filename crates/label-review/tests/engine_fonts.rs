#![cfg(feature = "engine")]

use ir::{EmbeddedFont, RevisionPackage, Sha256Digest, Template};
use label_review::*;
use serde_json::json;
use uuid::Uuid;

const LATIN: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf");

fn linked() -> Template {
    let request: InspectRequest =
        serde_json::from_str(include_str!("../fixtures/inspect-linked.json")).unwrap();
    let Source::Template { template } = request.source else {
        unreachable!()
    };
    *template
}

fn preview(source: Source, strict: bool) -> PreviewRequest {
    let mut request: PreviewRequest =
        serde_json::from_str(include_str!("../fixtures/preview-badge.json")).unwrap();
    request.source = source;
    request.strict = strict;
    request
}

fn verification(source: Source) -> VerifyRequest {
    let mut request: VerifyRequest =
        serde_json::from_str(include_str!("../fixtures/verify-badge.json")).unwrap();
    request.source = source;
    request.suite.cases.truncate(1);
    request.suite.cases[0].data =
        ir::Record::from([("guest".into(), ir::Value::Text("B7".into()))]).into();
    request
}

fn stored(package: &RevisionPackage) -> (StoredVersion, Vec<u8>) {
    let bytes = serde_json::to_vec(package).unwrap();
    let pin = StoredVersion {
        label_id: Uuid::from_u128(7),
        revision_number: 1,
        package_sha256: Sha256Digest::of(&bytes),
    };
    (pin, bytes)
}

fn blocked(report: &VerifyResponse, code: &str, pointer: &str) {
    assert_eq!(report.verdict, Verdict::Inconclusive);
    assert_eq!(report.diagnostics.len(), 1);
    let issue = &report.diagnostics[0];
    assert_eq!(issue.code, code);
    assert_eq!(issue.pointer, pointer);
    assert_eq!(issue.stage, Stage::Source);
    assert_eq!(issue.severity, Severity::Error);
    assert_eq!(issue.location, Location::default());
    let case = &report.cases[0];
    assert_eq!(case.render_status, RenderStatus::Blocked);
    assert!(case.output.is_none() && case.evidence.is_empty());
    assert_eq!(case.checks[0].verdict, Verdict::Inconclusive);
    assert_eq!(case.checks[0].reason.as_deref(), Some("source_blocked"));
}

#[test]
fn unused_links_with_transient_bytes_never_render_or_prove_output() {
    let identity = formats::workstation::identify(LATIN).unwrap();
    for substitute in [false, true] {
        let mut template = linked();
        template.fonts.clear();
        template.font_uses.clear();
        let face = EmbeddedFont::linked(identity.clone(), substitute, LATIN.to_vec()).unwrap();
        template.fonts.insert(identity.sha256.clone(), face);
        let canonical = template.canonical_json().unwrap();
        let reopened = Template::from_json(&canonical).unwrap();
        assert!(reopened.fonts[&identity.sha256].bytes().is_empty());
        let live = verification(template.into());
        let wire = verification(reopened.into());
        let context = ReviewContext::new(None, &|| false);
        let report = verify_label_with(&live, &context).unwrap();
        blocked(&report, "linked_font", "/source/template/fonts");
        assert_eq!(json!(report), json!(verify_label(&wire).unwrap()));
        let text = serde_json::to_string(&report).unwrap();
        assert!(!text.contains(&identity.family));
        assert!(!text.contains(identity.sha256.as_str()));
        for format in [TargetFormat::Png, TargetFormat::Zpl] {
            let mut request = preview(live.source.clone(), false);
            request.target.format = format;
            assert!(matches!(
                preview_label_with(&request, &context).unwrap(),
                PreviewResponse::Blocked { .. }
            ));
        }
    }
}

#[test]
fn valid_local_packages_are_rejected_even_with_the_correct_pin() {
    let mut template = linked();
    for with_form in [true, false] {
        if !with_form {
            template.operator_form = None;
        }
        let package = RevisionPackage::new(&template).unwrap();
        let (pin, bytes) = stored(&package);
        assert!(RevisionPackage::reopen(&bytes, &pin.package_sha256).is_ok());
        assert!(matches!(
            ResolvedVersion::reopen(&pin, Uuid::from_u128(8), &bytes),
            Err(ReviewError::InvalidSnapshot)
        ));
        let source = Source::from(package);
        let expected = ReviewError::InvalidRequest("/source/package");
        assert_eq!(
            preview_label(&preview(source.clone(), false)).unwrap_err(),
            expected
        );
        assert_eq!(verify_label(&verification(source)).unwrap_err(), expected);
    }
}

#[test]
fn portable_face_identity_comes_from_the_bytes_and_survives_reopening() {
    let mut template = linked();
    let identity = formats::workstation::identify(LATIN).unwrap();
    let font = EmbeddedFont::new("Fixture alias".into(), LATIN.to_vec()).unwrap();
    template.fonts.clear();
    template.fonts.insert(identity.sha256.clone(), font);
    template.font_uses.truncate(1);
    let usage = &mut template.font_uses[0];
    usage.requested = identity.family;
    usage.weight = identity.weight;
    usage.italic = identity.italic;
    usage.digest = Some(identity.sha256.clone());
    template.elements[0].content = serde_json::from_value(json!({
        "kind": "shaped_text", "value": {"kind": "field", "value": "guest"},
        "style": {"size": 4, "align": "left", "direction": "ltr", "overflow": "error",
                  "font": identity.sha256, "fallback": []}
    }))
    .unwrap();
    let package = RevisionPackage::new(&template).unwrap();
    let (pin, bytes) = stored(&package);
    let snapshot = ResolvedVersion::reopen(&pin, Uuid::from_u128(8), &bytes).unwrap();
    let context = ReviewContext::new(Some(&snapshot), &|| false);
    let inline = verify_label(&verification(template.clone().into())).unwrap();
    assert_eq!(inline.verdict, Verdict::Pass);
    for source in [Source::from(package), Source::StoredVersion(pin)] {
        let report = verify_label_with(&verification(source), &context).unwrap();
        assert_eq!(report.verdict, Verdict::Pass);
        assert_eq!(
            report.identity.template_sha256,
            inline.identity.template_sha256
        );
        assert_eq!(report.cases[0].output, inline.cases[0].output);
    }
    let mut exploratory = InspectRequest {
        source: template.clone().into(),
        strict: false,
    };
    let info = inspect_label(&exploratory).unwrap();
    assert_eq!(info.status, InspectStatus::Ready);
    assert!(info.diagnostics.is_empty());

    template.font_uses[0].requested = "Fixture alias".into();
    exploratory.source = template.into();
    let report = verify_label(&verification(exploratory.source.clone())).unwrap();
    blocked(&report, "font_substitution", "/source/template/font_uses/0");
    let info = inspect_label(&exploratory).unwrap();
    assert_eq!(info.status, InspectStatus::Ready);
    assert_eq!(info.diagnostics.len(), 1);
    assert_eq!(info.diagnostics[0].code, "font_substitution");
    assert_eq!(info.diagnostics[0].severity, Severity::Warning);
}

#[test]
fn an_alias_and_valid_digest_do_not_identify_unreadable_embedded_bytes() {
    let mut template = linked();
    let bytes = b"local-only test face".to_vec();
    let font = EmbeddedFont::new("Sample Face".into(), bytes).unwrap();
    assert!(template.fonts.insert(font.digest().clone(), font).is_some());
    let package = RevisionPackage::new(&template).unwrap();
    let (pin, bytes) = stored(&package);
    let snapshot = ResolvedVersion::reopen(&pin, Uuid::from_u128(8), &bytes).unwrap();
    let context = ReviewContext::new(Some(&snapshot), &|| false);
    for (source, pointer) in [
        (Source::from(template), "/source/template/font_uses/0"),
        (Source::from(package), "/source/package/template"),
        (Source::StoredVersion(pin), "/source"),
    ] {
        let report = verify_label_with(&verification(source), &context).unwrap();
        blocked(&report, "unresolved_font", pointer);
    }
}

#[test]
fn portable_approximations_require_opt_in_and_never_hide_missing_faces() {
    let mut template = linked();
    template.fonts.clear();
    template.schema_version = ir::SCHEMA_VERSION;
    // The first use now has a dangling digest; the second has mapped artwork.
    template.font_uses.swap(0, 1);
    let source = Source::from(template.clone());
    let report = verify_label(&verification(source.clone())).unwrap();
    blocked(&report, "unresolved_font", "/source/template/font_uses/1");
    assert!(matches!(
        preview_label(&preview(source, false)).unwrap(),
        PreviewResponse::Blocked { .. }
    ));
    let usage = &mut template.font_uses[1];
    usage.digest = None;
    usage.monospace = true;
    for usage in std::mem::take(&mut template.font_uses) {
        template.font_uses = vec![usage];
        let source = Source::from(template.clone());
        let report = verify_label(&verification(source.clone())).unwrap();
        blocked(&report, "font_substitution", "/source/template/font_uses/0");
        let PreviewResponse::Rendered { diagnostics, .. } =
            preview_label(&preview(source, false)).unwrap()
        else {
            panic!("a portable approximation should be available for exploration");
        };
        assert_eq!(diagnostics[0].code, "font_substitution");
        assert_eq!(diagnostics[0].severity, Severity::Warning);
    }
}
