use expr::BindingError;
use formats::{
    EvidenceError, Evidenced, FormatError, OutputFormat, compile, compile_with_evidence,
    evidence::{Evidence, Fidelity, Outcome},
};
use ir::{BindingPath, BindingRole, Content, Expr, Record, Template, Value, ValueType};

fn orders() -> (Template, Record) {
    let template = Template::from_json(include_bytes!(
        "../../../qualification/f03/order-lines.vellum"
    ))
    .unwrap();
    let data = serde_json::from_slice(include_bytes!(
        "../../../qualification/f03/order-lines.json"
    ))
    .unwrap();
    (template, data)
}

fn column<'a>(report: &'a Evidenced, name: &str) -> Vec<&'a Evidence> {
    let path = BindingPath::Column {
        table: "order_lines".into(),
        column: name.into(),
    };
    report
        .evidence
        .iter()
        .filter(|e| e.binding.as_ref() == Some(&path))
        .collect()
}

#[test]
fn compaction_and_font_diagnostics_are_scoped_to_the_original_cell() {
    let (template, mut data) = orders();
    let Some(Value::LookupTable(table)) = data.get_mut("order_lines") else {
        unreachable!()
    };
    table.rows.swap(1, 2);
    let format = OutputFormat::Zpl;
    let report = compile_with_evidence(&template, &data, format, Default::default()).unwrap();
    let plain = compile(&template, &data, format, Default::default()).unwrap();
    assert_eq!(report.mode, formats::evidence::OutputMode::Raster);
    assert_eq!(report.compiled.bytes, plain.bytes);
    let order_ids = column(&report, "order_id");
    let rows: Vec<_> = order_ids
        .iter()
        .map(|e| (e.source_row, e.output_row, e.outcome, e.value()))
        .collect();
    assert_eq!(
        rows,
        [
            (Some(1), Some(1), Outcome::Emitted, Some("000042")),
            (Some(2), None, Outcome::Filtered, None),
            (Some(3), Some(2), Outcome::Emitted, Some("000107")),
        ]
    );
    let descriptions = column(&report, "description");
    let has = |entry: &Evidence, code: &str| {
        entry
            .diagnostic_indices
            .iter()
            .any(|&i| report.compiled.diagnostics[i].code == code)
    };
    assert_eq!(order_ids[2].fidelity, Fidelity::Exact);
    assert_eq!(descriptions[2].fidelity, Fidelity::Substituted);
    assert!(has(descriptions[2], "font_substitution"));
    assert!(!has(order_ids[2], "font_substitution"));
    assert!(!has(descriptions[0], "font_substitution"));
    assert!(has(order_ids[1], "row_hidden"));
    assert!(!has(order_ids[1], "font_used"));
    assert!(!has(order_ids[0], "row_hidden"));
    assert!(order_ids[0].bounds.unwrap().width.mm() < 20.);
    assert!(order_ids[2].bounds.unwrap().y > order_ids[0].bounds.unwrap().y);
    assert!(
        report
            .compiled
            .diagnostics
            .iter()
            .all(|d| !d.message.contains("000213"))
    );
}

#[test]
fn grid_and_underline_contours_do_not_supply_or_enlarge_text_masks() {
    let (mut template, mut data) = orders();
    let mm = |n| ir::Length::new(n, ir::Unit::Mm).unwrap();
    template.schema_version = ir::RICH_TEXT_SCHEMA_VERSION;
    template.stock_profile = Some(ir::StockProfile {
        offset: ir::Point {
            x: mm(2.),
            y: mm(1.),
        },
        ..Default::default()
    });
    let Content::ShapedText { style, .. } = &template.elements[0].content else {
        unreachable!()
    };
    template.elements[0].content = Content::RichText {
        style: style.clone(),
        spans: vec![ir::TextSpan {
            text: "B7".into(),
            font: None,
            underline: false,
        }],
    };
    let Content::RepeatRows { layout } = &mut template.elements[1].content else {
        unreachable!()
    };
    layout.columns[0].x = mm(1.);
    layout.columns[1].width = mm(33.);
    let Some(Value::LookupTable(table)) = data.get_mut("order_lines") else {
        unreachable!()
    };
    table.rows[0].insert("description".into(), Value::Text(String::new()));
    let mut decorated = template.clone();
    let Content::RichText { spans, .. } = &mut decorated.elements[0].content else {
        unreachable!()
    };
    spans[0].underline = true;
    let Content::RepeatRows { layout } = &mut decorated.elements[1].content else {
        unreachable!()
    };
    layout.grid_inset = Some(mm(1.));
    for format in [OutputFormat::Png, OutputFormat::Zpl] {
        let before = compile_with_evidence(&template, &data, format, Default::default()).unwrap();
        let after = compile_with_evidence(&decorated, &data, format, Default::default()).unwrap();
        let plain = compile(&decorated, &data, format, Default::default()).unwrap();
        assert_eq!(after.compiled.bytes, plain.bytes);
        assert_ne!(after.compiled.bytes, before.compiled.bytes);
        assert_eq!(after.raster_pixels, before.raster_pixels);
        assert_eq!(after.evidence[0].bounds, before.evidence[0].bounds);
        assert_eq!(after.evidence[0].outcome, Outcome::Emitted);
        let ids = column(&after, "order_id");
        assert!(ids[0].bounds.unwrap().x.mm() > 10.);
        assert_eq!(ids[1].bounds, column(&before, "order_id")[1].bounds);
        let empty = column(&after, "description")[0];
        assert_eq!(empty.outcome, Outcome::Omitted);
        assert_eq!(empty.bounds, None);
    }
}

#[cfg(feature = "workstation")]
#[test]
fn linked_and_embedded_contours_share_raster_ink_but_not_cell_ownership() {
    let (template, data) = orders();
    let mut linked = template.clone();
    let Content::ShapedText { style, .. } = &template.elements[0].content else {
        unreachable!()
    };
    let latin = linked.fonts.get_mut(&style.font).unwrap();
    let bytes = latin.bytes().to_vec();
    let identity = formats::workstation::register(bytes.clone()).unwrap();
    *latin = ir::EmbeddedFont::linked(identity, false, bytes).unwrap();
    latin.discard_local_bytes(); // Require output-time resolution for both the heading and cells.

    let mut covered = linked.clone();
    let cover = &mut covered.elements[2];
    let mm = |n| ir::Length::new(n, ir::Unit::Mm).unwrap();
    cover.ink = ir::Ink::White;
    cover.bounds = ir::Bounds {
        x: mm(7.),
        y: mm(9.),
        width: mm(18.),
        height: mm(8.),
    };
    let mut duplicate = covered.elements[0].clone();
    duplicate.id = "duplicate".into();
    covered.elements.push(duplicate);
    for format in [OutputFormat::Png, OutputFormat::Zpl] {
        let embedded = compile_with_evidence(&template, &data, format, Default::default()).unwrap();
        let report = compile_with_evidence(&linked, &data, format, Default::default()).unwrap();
        assert_eq!(report.compiled.bytes, embedded.compiled.bytes);
        assert_eq!(report.raster_pixels, embedded.raster_pixels);
        assert_eq!(report.evidence[0].outcome, Outcome::Emitted);
        let ids = column(&report, "order_id");
        assert_eq!(ids[0].fidelity, Fidelity::Exact);
        assert_eq!(ids[2].outcome, Outcome::Filtered);
        let mixed = column(&report, "description")[1];
        assert_eq!(mixed.bounds, column(&embedded, "description")[1].bounds);
        assert_eq!(mixed.fidelity, Fidelity::Substituted);
        let erased = compile_with_evidence(&covered, &data, format, Default::default()).unwrap();
        // Two identical linked headings cannot establish which one supplied the ink.
        assert_eq!(erased.evidence[0].outcome, Outcome::Unknown);
        assert_eq!(erased.evidence.last().unwrap().outcome, Outcome::Unknown);
        let ids = column(&erased, "order_id");
        assert_eq!(ids[0].fidelity, Fidelity::Occluded);
        assert_eq!(ids[1].fidelity, Fidelity::Exact);
        assert_eq!(column(&erased, "description")[0].fidelity, Fidelity::Exact);
    }

    // Only the embedded Han glyph stays a path. Linked Latin glyphs in
    // both layers are represented by masks, never exported as curves.
    let svg = compile(&linked, &data, OutputFormat::Svg, Default::default()).unwrap();
    let svg = std::str::from_utf8(&svg.bytes).unwrap();
    assert_eq!(svg.matches("<image ").count(), 2);
    assert_eq!(svg.matches("<path ").count(), 1);
    let pdf = compile(&linked, &data, OutputFormat::Pdf, Default::default()).unwrap();
    let pdf = String::from_utf8_lossy(&pdf.bytes);
    assert!(pdf.contains("/SMask"));
    assert!(!pdf.contains("/FontFile"));
    formats::workstation::clear();
}

#[test]
fn identical_text_copied_from_row_one_keeps_both_indices_and_never_selects_a_filtered_row() {
    let (mut template, mut data) = orders();
    let Some(Value::LookupTable(table)) = data.get_mut("order_lines") else {
        unreachable!()
    };
    for row in &mut table.rows {
        row.insert("description".into(), Value::Text("B7".into()));
    }
    let Content::RepeatRows { layout } = &mut template.elements[1].content else {
        unreachable!()
    };
    layout.columns.truncate(1);
    layout.columns[0].value = Expr::Lookup {
        table: "order_lines".into(),
        key: Box::new(Expr::Literal("000042".into())),
        column: "description".into(),
        column_type: ValueType::Text,
    };
    let output =
        compile_with_evidence(&template, &data, OutputFormat::Png, Default::default()).unwrap();
    let rows = column(&output, "description");
    assert_eq!(rows[0].value(), Some("B7"));
    assert_eq!(rows[1].value(), rows[0].value());
    assert_eq!(rows[1].repeat_row, Some(2));
    assert_eq!(rows[1].output_row, Some(2));
    assert_eq!(rows[1].source_row, Some(1));
    assert_eq!(rows[2].outcome, Outcome::Filtered);
    assert_eq!(rows[2].source_row, None);
    assert_eq!(rows[2].repeat_row, Some(3));
}

#[test]
fn selector_and_result_keep_different_scopes_and_roles() {
    let (mut template, data) = orders();
    let Content::RepeatRows { layout } = &mut template.elements[1].content else {
        unreachable!()
    };
    let key = layout.columns[0].value.clone();
    layout.columns.truncate(1);
    layout.columns[0].value = Expr::Lookup {
        table: "order_lines".into(),
        key: Box::new(key),
        column: "order_id".into(),
        column_type: ValueType::Text,
    };
    let deps = template.elements[1].dependencies();
    assert_eq!(deps[0].role, BindingRole::Condition);
    assert_eq!(deps[1].role, BindingRole::Selector);
    assert!(deps[1].is_row_field && deps[1].channel.is_none());
    assert_eq!(deps[2].role, BindingRole::Value);
    assert!(!deps[2].is_row_field);
    let result =
        compile_with_evidence(&template, &data, OutputFormat::Png, Default::default()).unwrap();
    let reads = column(&result, "order_id");
    assert_eq!(reads[2].role, BindingRole::Selector);
    assert_eq!(reads[2].value(), None);
    assert_eq!(reads[3].source_row, Some(2));
    assert_eq!(reads[3].value(), Some("000107"));
}

#[test]
fn scalar_visibility_row_condition_and_cell_share_typed_binding_refusal() {
    let (mut template, mut data) = orders();
    data.insert("label_title".into(), Value::Text("X".repeat(1_000_001)));
    let refuse = |template: &Template| {
        assert!(matches!(
            compile_with_evidence(template, &data, OutputFormat::Png, Default::default()),
            Err(EvidenceError::Format(FormatError::Binding {
                source: BindingError::Limit,
                ..
            }))
        ));
    };
    refuse(&template);
    template.elements[0].show_when = Some(Expr::Present("label_title".into()));
    refuse(&template);
    template.elements.remove(0);
    let Content::RepeatRows { layout } = &mut template.elements[0].content else {
        unreachable!()
    };
    layout.show_when = Some(Expr::Present("label_title".into()));
    refuse(&template);
    let Content::RepeatRows { layout } = &mut template.elements[0].content else {
        unreachable!()
    };
    layout.show_when = None;
    layout.columns[0].value = Expr::Field("label_title".into());
    refuse(&template);
    assert!(matches!(
        compile(&template, &data, OutputFormat::Png, Default::default()),
        Err(FormatError::Render { .. })
    ));
}
