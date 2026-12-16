//! Exercise the same local adapter and synthetic inputs as the runnable example.

#[path = "../examples/wrapped_thermal/adapter/mod.rs"]
mod adapter;

use adapter::{Error, MAX_LAYOUT, MAX_MAPPING, Mapping, WrappedThermal};
use formats::OutputFormat;
use ir::{Content, Dpi, Expr, Sha256Digest, Template, Value, ValueType};
use label_review::{
    Binding, Channel, FragmentState, LabelTranslator, Role, Source, TranslationDocument,
    TranslationV1, VerificationSuite,
};

const OFF: &str = include_str!("../fixtures/label-review/ticket-disabled.xml");
const ON: &str = include_str!("../fixtures/label-review/ticket-enabled.xml");
const MAP: &str = include_str!("../fixtures/label-review/ticket.mapping.json");
const SUITE: &str = include_str!("../fixtures/label-review/ticket.suite.json");

fn translate(input: &str, rules: &str) -> Result<TranslationV1, Error> {
    WrappedThermal.translate(input.as_bytes(), &Mapping::parse(rules.as_bytes())?)
}

fn template(translation: &TranslationV1) -> &Template {
    let TranslationDocument::Template { template } = &translation.document else {
        panic!("a wrapped detail must produce an editable template");
    };
    template
}

#[test]
fn only_the_enabled_flag_changes_and_source_references_remain_addressable() {
    assert_eq!(ON.replace("enabled=\"true\"", "enabled=\"false\""), OFF);
    let off = translate(OFF, MAP).unwrap();
    let on = translate(ON, MAP).unwrap();
    assert_ne!(off.original_sha256, on.original_sha256);
    assert_ne!(off.document_sha256, on.document_sha256);
    assert_eq!(off.metadata.stream_sha256, on.metadata.stream_sha256);
    assert_eq!(off.fragments[1].bindings, on.fragments[1].bindings);
    for (xml, translated, state) in [
        (OFF, &off, FragmentState::Inactive),
        (ON, &on, FragmentState::Active),
    ] {
        assert_eq!(translated.original_sha256, Sha256Digest::of(xml.as_bytes()));
        assert_eq!(translated.mapping_sha256, Sha256Digest::of(MAP.as_bytes()));
        assert_eq!(
            translated.document_sha256,
            translated.document.sha256().unwrap()
        );
        let stream = xml
            .split_once("<zpl>")
            .unwrap()
            .1
            .split_once("</zpl>")
            .unwrap()
            .0;
        assert_eq!(
            translated.metadata.stream_sha256,
            Some(Sha256Digest::of(stream.as_bytes()))
        );
        let stock = translated.metadata.stock.as_ref().unwrap();
        assert_eq!(stock.source_dpi, Some(Dpi::THERMAL));
        assert_eq!(stock.effective_mm, stock.supplied_mm);
        let base = &translated.fragments[0];
        assert_eq!(base.element_ids, ["element-1", "element-2"]);
        assert_eq!(base.bindings.len(), 1);
        assert_eq!(
            base.bindings[0].binding,
            Binding::Field {
                field: "event".into()
            }
        );
        let detail = &translated.fragments[1];
        assert_eq!(detail.id, "details");
        assert_eq!(detail.state, state);
        assert_eq!(detail.element_ids, ["details"]);
        let original = &xml[detail.span.start as usize..detail.span.end as usize];
        assert!(original.starts_with("<detail ") && original.ends_with("/>"));
        assert_eq!(detail.bindings.len(), 2);
        assert_eq!(detail.bindings[0].role, Role::Condition);
        assert_eq!(detail.bindings[0].channel, None);
        let seat = &detail.bindings[1];
        assert!(seat.is_row_field);
        assert_eq!(seat.role, Role::Value);
        assert_eq!(seat.channel, Some(Channel::Text));
        assert_eq!(
            seat.binding,
            Binding::Column {
                table: "tickets".into(),
                column: "seat".into()
            }
        );
        let template = template(translated);
        assert_eq!(template.variables["tickets"].kind, ValueType::LookupTable);
        assert!(template.variables.values().all(|v| v.default.is_none()));
        assert!(
            matches!(&template.elements[0].content, Content::Text { text, .. } if text == "Seat B7")
        );
        let source = Source::Translation {
            translation: Box::new(translated.clone()),
        };
        let bytes = serde_json::to_vec(&source).unwrap();
        assert!(bytes.len() < label_review::MAX_REQUEST_BYTES);
        serde_json::from_slice::<Source>(&bytes).unwrap();
    }
    assert_eq!(template(&off).elements.len(), 2);
    assert!(template(&off).fonts.is_empty());
    assert_eq!(template(&on).elements.len(), 3);
    let Content::RepeatRows { layout } = &template(&on).elements[2].content else {
        panic!("must preserve repeated cells, not a flattened string");
    };
    assert_eq!(layout.table, "tickets");
    assert_eq!(
        layout.show_when,
        Some(Expr::RowField {
            column: "assigned".into(),
            column_type: ValueType::Boolean
        })
    );
    assert_eq!(
        layout.columns[0].value,
        Expr::RowField {
            column: "seat".into(),
            column_type: ValueType::Text
        }
    );
    assert!(
        template(&on)
            .fonts
            .contains_key(&layout.columns[0].style.font)
    );
}

#[test]
fn same_case_compiles_twice_and_each_enabled_cell_consumes_its_own_row() {
    let suite: VerificationSuite = serde_json::from_str(SUITE).unwrap();
    let data = suite.cases[0].data.record().unwrap();
    let compiled = |label: &Template, record: &ir::Record| {
        formats::compile(label, record, OutputFormat::Zpl, Default::default())
            .unwrap()
            .sha256
    };
    let off = translate(OFF, MAP).unwrap();
    let on = translate(ON, MAP).unwrap();
    let disabled = compiled(template(&off), data);
    let enabled = compiled(template(&on), data);
    assert_ne!(disabled, enabled);
    for index in 0..2 {
        let mut changed = data.clone();
        let Value::LookupTable(rows) = changed.get_mut("tickets").unwrap() else {
            panic!("expected typed table");
        };
        rows.rows[index].insert("seat".into(), Value::Text("C4".into()));
        assert_eq!(compiled(template(&off), &changed), disabled);
        assert_ne!(compiled(template(&on), &changed), enabled);
    }
}

#[test]
fn same_portable_suite_requires_both_rows_and_the_correct_text_binding() {
    use label_review::{
        InspectRequest, Outcome, PreviewRequest, PreviewResponse, RenderStatus, Verdict,
        VerifyRequest, inspect_label, preview_label, verify_label,
    };

    let suite: VerificationSuite = serde_json::from_str(SUITE).unwrap();
    for (xml, verdict) in [(OFF, Verdict::Fail), (ON, Verdict::Pass)] {
        let source = Source::Translation {
            translation: Box::new(translate(xml, MAP).unwrap()),
        };
        let inspection = inspect_label(&InspectRequest {
            source: source.clone(),
            strict: true,
        })
        .unwrap();
        assert_eq!(inspection.fragments.len(), 2);
        assert_eq!(
            inspection
                .layers
                .iter()
                .any(|layer| layer.element_id == "details"),
            xml == ON
        );
        let preview = preview_label(&PreviewRequest {
            source: source.clone(),
            data: suite.cases[0].data.record().unwrap().clone(),
            target: suite.target,
            strict: true,
        })
        .unwrap();
        let PreviewResponse::Rendered {
            preview, output, ..
        } = preview
        else {
            panic!("both translated designs should render");
        };
        assert!(preview.decode().unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
        let request = VerifyRequest {
            source,
            suite: suite.clone(),
        };
        let wire = serde_json::to_vec(&request).unwrap();
        let portable: VerifyRequest = serde_json::from_slice(&wire).unwrap();
        let report = verify_label(&portable).unwrap();
        assert_eq!(report.verdict, verdict);
        let case = &report.cases[0];
        assert_eq!(case.render_status, RenderStatus::Rendered);
        assert_eq!(case.output.as_ref(), Some(&output));
        assert_eq!(case.checks.len(), 2);
        for (index, check) in case.checks.iter().enumerate() {
            let row = Some(index + 1);
            assert_eq!(check.location.source_row, row);
            assert_eq!(check.location.element_id.as_deref(), Some("details"));
            assert_eq!(check.verdict, verdict);
            if xml == OFF {
                assert_eq!(check.code, "required_output_missing");
                assert_eq!(check.reason.as_deref(), Some("inactive_source"));
            } else {
                assert!(case.evidence.iter().any(|e| {
                    e.element_id == "details"
                        && e.source_row == row
                        && e.output_row == row
                        && e.outcome == Outcome::Emitted
                        && e.channel == Some(Channel::Text)
                        && e.binding
                            == Some(Binding::Column {
                                table: "tickets".into(),
                                column: "seat".into(),
                            })
                }));
            }
        }
    }
}

#[test]
fn hiding_the_first_row_does_not_renumber_the_second_source_row() {
    use label_review::{CaseData, Verdict, VerifyRequest, verify_label};

    let mut suite: VerificationSuite = serde_json::from_str(SUITE).unwrap();
    let CaseData::Record(data) = &mut suite.cases[0].data else {
        panic!("expected a valid sample");
    };
    let Value::LookupTable(rows) = data.get_mut("tickets").unwrap() else {
        panic!("expected a typed table");
    };
    rows.rows[0].insert("assigned".into(), Value::Boolean(false));
    let source = Source::Translation {
        translation: Box::new(translate(ON, MAP).unwrap()),
    };
    let report = verify_label(&VerifyRequest { source, suite }).unwrap();
    let checks = &report.cases[0].checks;
    assert_eq!(report.verdict, Verdict::Fail);
    assert_eq!(checks[0].verdict, Verdict::Fail);
    assert_eq!(checks[0].location.source_row, Some(1));
    assert_eq!(checks[1].verdict, Verdict::Pass);
    assert_eq!(checks[1].location.source_row, Some(2));
    assert!(report.cases[0].evidence.iter().any(|entry| {
        entry.element_id == "details"
            && entry.channel == Some(Channel::Text)
            && entry.source_row == Some(2)
            && entry.output_row == Some(1)
    }));
}

#[test]
fn a_complete_stream_keeps_exact_bytes_and_digest_includes_tokens() {
    let input = format!("{}</layout>", ON.split_once("<detail").unwrap().0);
    let rules = r#"{"tokens":[{"token":"[[Event]]","field":"event"}]}"#;
    let original = translate(&input, rules).unwrap();
    let TranslationDocument::Thermal(body) = &original.document else {
        panic!("a complete stream should not be converted to a template");
    };
    assert_eq!(body.tokens["[[Event]]"], "event");
    assert_eq!(
        Some(Sha256Digest::of(&body.decode().unwrap())),
        original.metadata.stream_sha256
    );
    let changed = translate(&input, &rules.replace("event", "program")).unwrap();
    assert_ne!(changed.document_sha256, original.document_sha256);
    let spaced = translate(&input, &format!("{rules}\n")).unwrap();
    assert_ne!(spaced.mapping_sha256, original.mapping_sha256);
    assert_eq!(spaced.document_sha256, original.document_sha256);
}

#[test]
fn dimensions_resolve_independently_at_source_dpi_without_guessed_stock() {
    let xml = ON
        .replace("203", "300")
        .replace("^PW812^LL406", "^PW1200")
        .replace("50.8", "51.5");
    let document = translate(&xml, MAP).unwrap();
    let stock = document.metadata.stock.as_ref().unwrap();
    let dpi = stock.source_dpi.unwrap();
    assert_eq!(dpi.get(), 300);
    assert_eq!(stock.declared_width_mm.unwrap().dots(dpi), 1200);
    assert_eq!(stock.declared_height_mm, None);
    assert_eq!(template(&document).stock.height.mm(), 51.5);
    assert_eq!(template(&document).elements[0].bounds.x.dots(dpi), 32);
    let rounded = translate(&ON.replace("101.6", "101.61"), MAP).unwrap();
    assert_eq!(template(&rounded).stock.width.mm(), 101.6);
    assert!(matches!(
        translate(&ON.replace("^PW812", "^PW813"), MAP),
        Err(Error::StockConflict)
    ));
    assert!(matches!(
        translate(&ON.replace("[[Event]]", "Concert"), MAP),
        Err(Error::UnusedToken)
    ));
}

#[test]
fn refuses_ambiguous_unsupported_and_oversized_inputs_even_in_inactive_sections() {
    for invalid in [
        format!("<!DOCTYPE layout SYSTEM 'file:///unused'>{OFF}"),
        format!("<?run script?>{OFF}"),
        OFF.replace("<layout ", "<layout xmlns='example' "),
        OFF.replace("<zpl>", "<zpl href='file:///unused'>"),
        OFF.replace("<detail ", "<detail script='run' "),
        OFF.replace("<detail ", "<zpl>^XA^XZ</zpl><detail "),
        OFF.replace("</layout>", "<detail/></layout>"),
        OFF.replace("/>", "><script/></detail>"),
        OFF.replace("false", "0"),
        OFF.replace("Passes", "Other"),
        OFF.replace("[[Place]]", "[[place]]"),
        OFF.replace("[[Event]]", "[[event]]"),
        OFF.replace("[[Event]]", "Event: [[Event]]"),
        OFF.replace("Seat B7", "Seat ~control"),
        OFF.replace("^PW812", "^PW812^PW812"),
        OFF.replace("^XZ", "^XZ^XA^XZ"),
        OFF.replace("^XZ", "^PQ2^XZ"),
        OFF.replace("32,20", "32,31"),
        OFF.replace("203", "96"),
        OFF.replace("50.8", "NaN"),
        OFF.replace("row-mm=\"11\"", "row-mm=\"0\""),
    ] {
        assert!(translate(&invalid, MAP).is_err());
    }
    let mapping = Mapping::parse(MAP.as_bytes()).unwrap();
    assert!(WrappedThermal.translate(&[0xff], &mapping).is_err());
    assert!(
        WrappedThermal
            .translate(&vec![b' '; MAX_LAYOUT + 1], &mapping)
            .is_err()
    );
    assert!(Mapping::parse(&vec![b' '; MAX_MAPPING + 1]).is_err());
    for invalid in [
        MAP.replace("event", "tickets"),
        MAP.replace("[[Place]]", "[[Assigned]]"),
        MAP.replace("\"seat\"", "\"assigned\""),
        MAP.replace(
            "\"tokens\": [",
            "\"tokens\": [{\"token\":\"[[Event]]\",\"field\":\"another\"},",
        ),
        MAP.replace("\"table\":", "\"table\":\"other\",\"table\":"),
        MAP.replace("\"table\":", "\"script\":true,\"table\":"),
    ] {
        assert!(Mapping::parse(invalid.as_bytes()).is_err());
    }
}
