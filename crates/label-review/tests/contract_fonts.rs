//! These controls also run with the SDK's contract-only dependency graph.
use ir::{FontIdentity, Sha256Digest};
use label_review::{InspectRequest, ReviewError, Source, TranslationDocument};
use serde_json::{Value, json};

const LINKED: &str = include_str!("../fixtures/inspect-linked.json");

#[test]
fn canonical_font_decisions_pin_the_document_and_normalize_optionals() {
    let input: Value = serde_json::from_str(LINKED).unwrap();
    let mut document: TranslationDocument =
        serde_json::from_value(input["source"].clone()).unwrap();
    let digest = document.sha256().unwrap();
    assert_eq!(
        digest.as_str(),
        "3d79c8db383cd0b2c0efb47a521f20eae0d87da7211ac779c2f4d8e968904271"
    );
    let normalized = json!(document);
    let uses = &normalized["template"]["font_uses"];
    for (index, field) in [(0, "symbol_slot"), (0, "meaning"), (1, "digest")] {
        assert_eq!(uses[index].get(field), Some(&Value::Null));
    }
    let TranslationDocument::Template { template } = &mut document else {
        unreachable!()
    };
    template.font_uses.reverse();
    assert_ne!(document.sha256().unwrap(), digest);
    let mut translated: InspectRequest =
        serde_json::from_str(include_str!("../fixtures/inspect-translation.json")).unwrap();
    let Source::Translation { translation } = &mut translated.source else {
        unreachable!()
    };
    translation.fragments.clear();
    translation.document = document;
    translation.document_sha256 = digest.clone();
    let expected = ReviewError::InvalidRequest("/source/translation/document_sha256");
    assert_eq!(translated.validate(), Err(expected));
    let mut changed = normalized;
    let fonts = changed["template"]["fonts"].as_object_mut().unwrap();
    fonts.values_mut().next().unwrap()["substitute"] = json!(true);
    let changed: TranslationDocument = serde_json::from_value(changed).unwrap();
    assert_ne!(changed.sha256().unwrap(), digest);

    let request: InspectRequest =
        serde_json::from_str(include_str!("../fixtures/inspect-badge.json")).unwrap();
    let normalized = json!(request);
    assert!(normalized["source"]["template"].get("font_uses").is_none());
}

#[test]
fn native_limits_distinguish_raw_uses_from_validated_face_identities() {
    let mut request: InspectRequest = serde_json::from_str(LINKED).unwrap();
    let Source::Template { template } = &mut request.source else {
        unreachable!()
    };
    let mut usage = template.font_uses[0].clone();
    usage.weight = u16::MAX;
    usage.symbol_slot = Some(u32::MAX);
    template.font_uses = vec![usage.clone(); 4096];
    template.validate().unwrap();
    template.font_uses.push(usage);
    assert!(template.validate().is_err());
    template.font_uses.clear();
    template.fonts.clear();
    for index in 0..33u8 {
        let bytes = vec![index];
        let identity = FontIdentity {
            family: "Fixture".into(),
            weight: 400,
            italic: false,
            sha256: Sha256Digest::of(&bytes),
        };
        let asset = ir::EmbeddedFont::linked(identity, false, bytes).unwrap();
        template.fonts.insert(asset.digest().clone(), asset);
        if index == 31 {
            template.validate().unwrap();
        }
    }
    assert_eq!(
        request.validate(),
        Err(ReviewError::InvalidRequest("/source/template"))
    );

    let mut input: Value = serde_json::from_str(LINKED).unwrap();
    let fonts = input["source"]["template"]["fonts"]
        .as_object_mut()
        .unwrap();
    fonts.values_mut().next().unwrap()["identity"]["sha256"] = json!(Sha256Digest::of(b"other"));
    let mismatched: InspectRequest = serde_json::from_value(input).unwrap();
    assert_eq!(
        mismatched.validate(),
        Err(ReviewError::InvalidRequest("/source/template"))
    );
}
