#![cfg(feature = "engine")]

use ir::{Content, EmbeddedFont, Expr, Sha256Digest, Template, Value, ValueType};
use label_review::*;
use serde_json::json;

fn seats() -> VerifyRequest {
    serde_json::from_str(include_str!("../fixtures/verify-disabled-seats.json")).unwrap()
}

fn enable(template: &mut Template) {
    let font = EmbeddedFont::new(
        "fixture-latin".into(),
        include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf").to_vec(),
    )
    .unwrap();
    let details = json!({
        "id":"details","bounds":{"x":4,"y":20,"width":72,"height":25},
        "content":{"kind":"repeat_rows","layout":{
            "table":"tickets", "row_height":10,
            "columns":[{"x":0,"width":60,
                "value":{"kind":"row_field","value":{"column":"seat","column_type":"text"}},
                "style":{"size":4,"align":"left","direction":"ltr","overflow":"error",
                         "font":font.digest(),"fallback":[]}
            }]
        }}
    });
    template.fonts.insert(font.digest().clone(), font);
    template
        .elements
        .push(serde_json::from_value(details).unwrap());
}

fn translated(enabled: bool) -> VerifyRequest {
    let mut request = seats();
    let Source::Template { mut template } = request.source else {
        unreachable!()
    };
    enable(&mut template);
    let details = &template.elements[1];
    let fragment = SourceFragment {
        id: "detail-block".into(),
        span: SourceSpan { start: 40, end: 55 },
        state: if enabled {
            FragmentState::Active
        } else {
            FragmentState::Inactive
        },
        bindings: details.dependencies().into_iter().map(Into::into).collect(),
        element_ids: vec![details.id.clone()],
        diagnostics: Vec::new(),
    };
    if !enabled {
        template.elements.pop();
        template.fonts.clear();
    }
    let document = TranslationDocument::Template { template };
    let translation = TranslationV1 {
        schema: TranslationSchema::V1,
        translator: Translator {
            name: "fixture".into(),
            version: "1".into(),
        },
        original_sha256: Sha256Digest::of(b"external source"),
        mapping_sha256: Sha256Digest::of(b"mapping"),
        document_sha256: document.sha256().unwrap(),
        document,
        metadata: Default::default(),
        fragments: vec![fragment],
        diagnostics: vec![],
    };
    request.source = Source::Translation {
        translation: Box::new(translation),
    };
    request
}

#[test]
fn the_same_suite_rejects_the_inactive_fragment_and_accepts_both_real_rows() {
    let off = translated(false);
    let on = translated(true);
    assert_eq!(
        canonical_sha256(&off.suite).unwrap(),
        canonical_sha256(&on.suite).unwrap()
    );
    let info = inspect_label(&InspectRequest {
        source: off.source.clone(),
        strict: true,
    })
    .unwrap();
    assert_eq!(info.status, InspectStatus::Ready);
    assert_eq!(info.layers.len(), 1);
    assert_eq!(info.fragments[0].state, FragmentState::Inactive);
    assert!(info.identity.translation.unwrap().adapter_reported);
    let disabled = verify_label(&off).unwrap();
    let case = &disabled.cases[0];
    assert_eq!(case.render_status, RenderStatus::Rendered);
    assert_eq!(case.checks.len(), 2);
    for (index, result) in case.checks.iter().enumerate() {
        assert_eq!(result.verdict, Verdict::Fail);
        assert_eq!(result.code, "required_output_missing");
        assert_eq!(result.reason.as_deref(), Some("inactive_source"));
        assert_eq!(result.location.source_row, Some(index + 1));
        assert_eq!(result.location.element_id.as_deref(), Some("details"));
        assert_eq!(result.location.fragment_id.as_deref(), Some("detail-block"));
    }
    let enabled = verify_label(&on).unwrap();
    assert_eq!(enabled.verdict, Verdict::Pass);
    let case = &enabled.cases[0];
    assert_eq!(case.output.as_ref().unwrap().mode, OutputMode::Raster);
    assert_eq!(case.checks.len(), 2);
    for (index, result) in case.checks.iter().enumerate() {
        assert_eq!(result.location.source_row, Some(index + 1));
        assert_eq!(result.location.output_row, Some(index + 1));
    }
    let wire = serde_json::to_string(&enabled).unwrap();
    assert!(!wire.contains("B7") && !wire.contains("B8"));
}

#[test]
fn a_lookup_that_copies_the_first_row_cannot_pass_even_with_identical_text() {
    let mut request = seats();
    let Source::Template { template } = &mut request.source else {
        unreachable!()
    };
    enable(template);
    let Content::RepeatRows { layout } = &mut template.elements[1].content else {
        unreachable!()
    };
    layout.columns[0].value = Expr::Lookup {
        table: "tickets".into(),
        key: Box::new(Expr::Literal("01".into())),
        column: "seat".into(),
        column_type: ValueType::Text,
    };
    let CaseData::Record(record) = &mut request.suite.cases[0].data else {
        unreachable!()
    };
    let Some(Value::LookupTable(table)) = record.get_mut("tickets") else {
        unreachable!()
    };
    table.rows[1].insert("seat".into(), Value::Text("B7".into()));
    let case = verify_label(&request).unwrap().cases.remove(0);
    assert_eq!(case.checks[0].verdict, Verdict::Pass);
    assert_eq!(case.checks[1].code, "row_mismatch");
    assert_eq!(case.checks[1].location.source_row, Some(2));
}

fn visibility(flags: &[bool]) -> VerifyRequest {
    let mut request = seats();
    let Source::Template { template } = &mut request.source else {
        unreachable!()
    };
    enable(template);
    let Content::RepeatRows { layout } = &mut template.elements[1].content else {
        unreachable!()
    };
    layout.show_when = Some(Expr::RowField {
        column: "show".into(),
        column_type: ValueType::Boolean,
    });
    let CaseData::Record(record) = &mut request.suite.cases[0].data else {
        unreachable!()
    };
    let Some(Value::LookupTable(table)) = record.get_mut("tickets") else {
        unreachable!()
    };
    table.columns.insert("show".into(), ValueType::Boolean);
    table.rows.truncate(flags.len());
    for (row, &flag) in table.rows.iter_mut().zip(flags) {
        row.insert("show".into(), Value::Boolean(flag));
    }
    request
}

#[test]
fn filtered_rows_stay_in_the_original_input_and_expected_value_order() {
    let mut request = visibility(&[false, true]);
    request.suite.requirements.push(
        serde_json::from_value(json!({
            "id":"supplied","check":"provided","binding":{"table":"tickets","column":"seat"}
        }))
        .unwrap(),
    );
    request.suite.cases[0]
        .expected
        .insert("seat-line".into(), vec!["B7".into(), "B8".into()]);
    let case = verify_label(&request).unwrap().cases.remove(0);
    assert_eq!(case.checks.len(), 4);
    assert_eq!(case.checks[0].reason.as_deref(), Some("row_filtered"));
    assert_eq!(case.checks[1].location.source_row, Some(2));
    assert_eq!(case.checks[1].location.output_row, Some(1));
    assert!(case.checks[1..].iter().all(|c| c.verdict == Verdict::Pass));
    assert!(case.evidence.iter().any(|entry| {
        entry.outcome == Outcome::Filtered
            && entry.role == Role::Value
            && entry.source_row == Some(1)
    }));
    let expected = request.suite.cases[0]
        .expected
        .get_mut("seat-line")
        .unwrap();
    expected.pop();
    assert!(matches!(
        verify_label(&request),
        Err(ReviewError::InvalidRequest(_))
    ));
}

#[test]
fn no_rows_or_only_filtered_rows_do_not_prove_absence() {
    for mut request in [visibility(&[]), visibility(&[false, false])] {
        assert_eq!(verify_label(&request).unwrap().verdict, Verdict::Fail);
        request.suite.requirements[0].check = Check::Absent;
        let result = verify_label(&request).unwrap();
        assert_eq!(result.verdict, Verdict::Inconclusive);
        assert_eq!(result.cases[0].checks.len(), 1);
    }
}

#[test]
fn binding_limits_abort_the_request_for_fields_cells_and_visibility_conditions() {
    // Same over-limit expression input, well below the encoded request limit.
    // A successful first case must not turn the limit into a partial report.
    let mut base = seats();
    let Source::Template { template } = &mut base.source else {
        unreachable!()
    };
    enable(template);
    template.variables.insert(
        "guest".into(),
        ir::Variable {
            kind: ValueType::Text,
            default: None,
        },
    );
    let requirement = &mut base.suite.requirements[0];
    requirement.check = Check::Provided;
    requirement.channel = None;
    requirement.element_id = None;
    let first = &mut base.suite.cases[0];
    let CaseData::Record(record) = &mut first.data else {
        unreachable!()
    };
    record.insert("guest".into(), Value::Text("Ada".into()));
    let mut second = first.clone();
    second.id = "over-limit".into();
    let CaseData::Record(record) = &mut second.data else {
        unreachable!()
    };
    record.insert("guest".into(), Value::Text("x".repeat(1_000_001)));
    base.suite.cases.push(second);

    let check = |site: &str, configure: fn(&mut Template)| {
        let mut request = base.clone();
        let Source::Template { template } = &mut request.source else {
            unreachable!()
        };
        configure(template);
        request.validate().unwrap();
        let expected = Some(ReviewError::LimitExceeded("binding"));
        assert_eq!(verify_label(&request).err(), expected, "verify: {site}");
        let preview = PreviewRequest {
            source: request.source,
            data: request.suite.cases[1].data.record().unwrap().clone(),
            target: request.suite.target,
            strict: true,
        };
        assert_eq!(preview_label(&preview).err(), expected, "preview: {site}");
    };
    check("scalar", |template| {
        let heading = &mut template.elements[0];
        let Content::Text { style, .. } = &heading.content else {
            unreachable!()
        };
        heading.content = Content::Field {
            value: Expr::Field("guest".into()),
            style: *style,
        };
    });
    check("layer condition", |template| {
        template.elements[0].show_when = Some(Expr::Present("guest".into()));
    });
    check("repeating cell", |template| {
        let Content::RepeatRows { layout } = &mut template.elements[1].content else {
            unreachable!()
        };
        layout.columns[0].value = Expr::Field("guest".into());
    });
    check("row condition", |template| {
        let Content::RepeatRows { layout } = &mut template.elements[1].content else {
            unreachable!()
        };
        layout.show_when = Some(Expr::Present("guest".into()));
    });
}

#[test]
fn duplicate_row_key_errors_identify_the_row_without_its_contents() {
    let mut request = visibility(&[true, true]);
    let CaseData::Record(record) = &mut request.suite.cases[0].data else {
        unreachable!()
    };
    let Some(Value::LookupTable(table)) = record.get_mut("tickets") else {
        unreachable!()
    };
    for row in &mut table.rows {
        row.insert("id".into(), Value::Text("secret-row-key".into()));
    }
    let report = verify_label(&request).unwrap();
    assert_eq!(report.cases[0].render_status, RenderStatus::Failed);
    assert_eq!(report.cases[0].diagnostics[0].location.source_row, Some(2));
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("secret-row-key")
    );
}
