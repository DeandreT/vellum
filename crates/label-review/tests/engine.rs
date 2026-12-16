#![cfg(feature = "engine")]

use ir::{Dpi, RevisionPackage, Sha256Digest};
use label_review::*;
use serde_json::Value;
use uuid::Uuid;

fn projection(actual: &Value, expected: &Value) {
    match expected {
        Value::Object(fields) => {
            for (key, value) in fields {
                projection(&actual[key.as_str()], value);
            }
        }
        Value::Array(values) => {
            let array = actual.as_array().unwrap();
            assert_eq!(array.len(), values.len());
            for (item, expected) in array.iter().zip(values) {
                projection(item, expected);
            }
        }
        scalar => assert_eq!(actual, scalar),
    }
}

#[test]
fn frozen_requests_match_projections_and_do_not_echo_records() {
    let expected: Value = serde_json::from_str(include_str!("../fixtures/expected.json")).unwrap();
    let inspect: InspectRequest =
        serde_json::from_str(include_str!("../fixtures/inspect-badge.json")).unwrap();
    let info = inspect_label(&inspect).unwrap();
    projection(
        &serde_json::to_value(&info).unwrap(),
        &expected["inspect-badge.json"],
    );
    assert_eq!(info.layers[0].bindings[0].role, Role::Value);
    assert_eq!(info.layers[0].bindings[0].channel, Some(Channel::Text));
    let linked: InspectRequest =
        serde_json::from_str(include_str!("../fixtures/inspect-linked.json")).unwrap();
    let report = inspect_label(&linked).unwrap();
    projection(
        &serde_json::to_value(&report).unwrap(),
        &expected["inspect-linked.json"],
    );
    let wire = serde_json::to_string(&report).unwrap();
    for private in [
        "Sample Face",
        "Sample Symbols",
        "Title",
        "square",
        "c6d82d2b",
    ] {
        assert!(!wire.contains(private));
    }
    for (name, raw) in [
        (
            "inspect-thermal.json",
            include_str!("../fixtures/inspect-thermal.json"),
        ),
        (
            "inspect-translation.json",
            include_str!("../fixtures/inspect-translation.json"),
        ),
    ] {
        let request: InspectRequest = serde_json::from_str(raw).unwrap();
        let report = inspect_label(&request).unwrap();
        assert_eq!(report.status, InspectStatus::Ready);
        projection(&serde_json::to_value(report).unwrap(), &expected[name]);
    }

    let preview: PreviewRequest =
        serde_json::from_str(include_str!("../fixtures/preview-badge.json")).unwrap();
    let rendered = preview_label(&preview).unwrap();
    projection(
        &serde_json::to_value(&rendered).unwrap(),
        &expected["preview-badge.json"],
    );
    let PreviewResponse::Rendered {
        preview: image,
        output,
        identity,
        ..
    } = rendered
    else {
        panic!("fixture preview must render");
    };
    let bytes = image.decode().unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(
        output,
        OutputReceipt::from_bytes(&bytes, OutputMode::Png).unwrap()
    );
    assert_eq!(identity.template_sha256, info.identity.template_sha256);
    assert_eq!(identity.input_sha256, canonical_sha256(&preview).unwrap());
    assert_ne!(identity.input_sha256, info.identity.input_sha256);

    for (name, raw) in [
        (
            "verify-badge.json",
            include_str!("../fixtures/verify-badge.json"),
        ),
        (
            "verify-disabled-seats.json",
            include_str!("../fixtures/verify-disabled-seats.json"),
        ),
    ] {
        let request: VerifyRequest = serde_json::from_str(raw).unwrap();
        let response = verify_label(&request).unwrap();
        projection(&serde_json::to_value(&response).unwrap(), &expected[name]);
        let wire = serde_json::to_string(&response).unwrap();
        assert!(!wire.contains("bytes_base64"));
        for value in ["Zoë", "Sam", "Seat B7", "B8"] {
            assert!(!wire.contains(value));
        }
        for case in response.cases {
            for entry in case.evidence {
                assert!(
                    entry
                        .diagnostic_indices
                        .iter()
                        .all(|&i| i < case.diagnostics.len())
                );
            }
        }
    }
}

#[test]
fn zpl_receipts_are_for_the_real_target_not_the_design_png() {
    let mut request: PreviewRequest =
        serde_json::from_str(include_str!("../fixtures/preview-badge.json")).unwrap();
    request.target = Target {
        format: TargetFormat::Zpl,
        dpi: Dpi::try_from(300).unwrap(),
    };
    let Source::Template { template } = &request.source else {
        unreachable!()
    };
    for (name, mode) in [("Plain", OutputMode::Native), ("Zoë", OutputMode::Raster)] {
        request
            .data
            .insert("guest".into(), ir::Value::Text(name.into()));
        let PreviewResponse::Rendered {
            output,
            preview,
            evidence,
            diagnostics,
            ..
        } = preview_label(&request).unwrap()
        else {
            panic!("expected both targets");
        };
        let options = formats::CompileOptions {
            dpi: request.target.dpi,
        };
        let actual =
            formats::compile(template, &request.data, formats::OutputFormat::Zpl, options).unwrap();
        let png =
            formats::compile(template, &request.data, formats::OutputFormat::Png, options).unwrap();
        assert_eq!(
            output,
            OutputReceipt::from_bytes(&actual.bytes, mode).unwrap()
        );
        assert_eq!(preview.decode().unwrap(), png.bytes);
        assert_ne!(preview.content_sha256, output.content_sha256);
        assert_eq!(evidence[0].outcome, Outcome::Emitted);
        let code = if mode == OutputMode::Native {
            "device_font"
        } else {
            "thermal_raster"
        };
        assert!(diagnostics.iter().any(|d| d.code == code));
    }
}

#[test]
fn inline_package_and_authorized_snapshot_have_separate_template_and_package_digests() {
    let mut request: InspectRequest =
        serde_json::from_str(include_str!("../fixtures/inspect-badge.json")).unwrap();
    let Source::Template { template } = &mut request.source else {
        unreachable!()
    };
    template.stock.orientation = ir::Orientation::Landscape;
    let package = RevisionPackage::new(template).unwrap();
    let bytes = serde_json::to_vec(&package).unwrap();
    let outer = Sha256Digest::of(&bytes);
    let inner = Sha256Digest::of(&template.canonical_json().unwrap());
    assert_ne!(outer, inner);
    let stock = inspect_label(&request).unwrap().stock_mm.unwrap();
    assert_eq!((stock.width.mm(), stock.height.mm()), (35.0, 80.0));
    request.source = package.into();
    let packed = inspect_label(&request).unwrap();
    assert_eq!(packed.identity.template_sha256, Some(inner.clone()));
    assert_eq!(packed.identity.package_sha256, Some(outer.clone()));
    let mut invalid = serde_json::to_value(&request).unwrap();
    invalid["source"]["package"]["manifest"]["template_bytes"] = Value::from(0);
    assert!(matches!(
        inspect_label(&serde_json::from_value(invalid).unwrap()),
        Err(ReviewError::InvalidRequest(_))
    ));

    let mut stored: InspectRequest =
        serde_json::from_str(include_str!("../fixtures/inspect-stored.json")).unwrap();
    assert_eq!(
        inspect_label(&stored).unwrap_err(),
        ReviewError::StoredVersionRequired
    );
    let Source::StoredVersion(pin) = &mut stored.source else {
        unreachable!()
    };
    let revision = Uuid::from_u128(9);
    assert!(ResolvedVersion::reopen(pin, revision, &bytes).is_err());
    pin.package_sha256 = outer.clone();
    let snapshot = ResolvedVersion::reopen(pin, revision, &bytes).unwrap();
    let context = ReviewContext::new(Some(&snapshot), &|| false);
    let reopened = inspect_label_with(&stored, &context).unwrap();
    assert_eq!(reopened.identity.package_sha256, Some(outer));
    assert_eq!(reopened.identity.template_sha256, Some(inner));
    assert_eq!(reopened.identity.source_kind, SourceKind::StoredVersion);
    let Source::StoredVersion(pin) = &mut stored.source else {
        unreachable!()
    };
    pin.revision_number += 1;
    assert_eq!(
        inspect_label_with(&stored, &context).unwrap_err(),
        ReviewError::VersionMismatch
    );
}

#[test]
fn cancellation_and_raster_budget_abort_without_a_partial_result() {
    let mut request: PreviewRequest =
        serde_json::from_str(include_str!("../fixtures/preview-badge.json")).unwrap();
    let cancelled = ReviewContext::new(None, &|| true);
    assert_eq!(
        preview_label_with(&request, &cancelled).unwrap_err(),
        ReviewError::Cancelled
    );
    let context = ReviewContext::default();
    context.charge_raster(4000, 4000).unwrap();
    context.charge_raster(4000, 4000).unwrap();
    request.target.format = TargetFormat::Zpl;
    request
        .data
        .insert("guest".into(), ir::Value::Text("Sam".into()));
    // A native ZPL target still needs a PNG. No target-only success may escape.
    assert!(matches!(
        preview_label_with(&request, &context),
        Err(ReviewError::LimitExceeded(_))
    ));
}
