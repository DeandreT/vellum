use editor::studio::{InsertKind, Output, Property, Sample, Studio};
use formats::{CompileOptions, OutputFormat, compile};
use ir::{Expr, Record, Unit, ValueType};

const ON: &[u8] =
    br#"{"item":{"type":"text","value":"000042"},"fragile":{"type":"boolean","value":true}}"#;
const OFF: &[u8] =
    br#"{"item":{"type":"text","value":"000107"},"fragile":{"type":"boolean","value":false}}"#;

fn label() -> Studio {
    let mut s = Studio::new(Sample::Carton).unwrap();
    s.create_blank("Handling", "90", "55", Unit::Mm).unwrap();
    s.add_variable("fragile", ValueType::Boolean).unwrap();
    s.add_variable("item", ValueType::Text).unwrap();
    s.insert(InsertKind::Rectangle).unwrap();
    s.set_property(Property::Width, "15").unwrap();
    s.set_property(Property::ShowWhen, "fragile").unwrap();
    s.insert(InsertKind::Line).unwrap();
    s.insert(InsertKind::Barcode).unwrap();
    s.set_property(Property::Binding, "item").unwrap();
    s
}

#[test]
fn conditional_mark_reopens_and_keeps_reference_and_bound_barcode_in_place() {
    let mut source = label();
    source.load_preview_data(ON).unwrap();
    let design = source.editor.template().clone();
    assert_eq!(design.schema_version, ir::SCHEMA_VERSION);
    for (output, name) in [
        (Output::Template, "moved/mark.vellum"),
        (Output::Package, "moved/mark.vpack"),
    ] {
        source.output = output;
        let saved = source.artifact().unwrap().bytes;
        let mut s = Studio::new(Sample::Bin).unwrap();
        s.import(name, &saved, "", None).unwrap();
        assert!(s.editor.preview_record().is_empty());
        for (data, visible) in [(ON, true), (OFF, false)] {
            s.load_preview_data(data).unwrap();
            assert_eq!(s.editor.template(), &design);
            let mut reference = design.clone();
            if visible {
                reference.elements[0].show_when = None;
            } else {
                reference.elements.remove(0);
            }
            assert_eq!(s.hidden_layers().contains("rectangle"), !visible);
            let record: Record = serde_json::from_slice(data).unwrap();
            for format in [
                OutputFormat::Svg,
                OutputFormat::Png,
                OutputFormat::Pdf,
                OutputFormat::Zpl,
                OutputFormat::Epl,
                OutputFormat::Tspl,
                OutputFormat::Cpcl,
            ] {
                let expected =
                    compile(&reference, &record, format, CompileOptions { dpi: s.dpi }).unwrap();
                assert_eq!(
                    s.render(format).unwrap().bytes,
                    expected.bytes,
                    "{format:?}"
                );
                if format == OutputFormat::Svg {
                    assert_eq!(s.preview(format, s.dpi).unwrap().bytes, expected.bytes);
                }
            }
        }
    }
}

#[test]
fn hidden_layer_can_be_selected_copied_rebound_and_cleared_without_bypassing_locks() {
    let mut s = label();
    s.add_variable("gift", ValueType::Boolean).unwrap();
    s.load_preview_data(OFF).unwrap();
    s.editor.choose_layer(Some("rectangle"), false).unwrap();
    s.editor.set_selection_locked(true).unwrap();
    let locked = s.revision().unwrap();
    assert!(s.set_property(Property::ShowWhen, "").is_err());
    assert_eq!(s.revision().unwrap(), locked);
    s.editor.duplicate_selection().unwrap();
    assert_eq!(
        s.selected().unwrap().show_when,
        Some(Expr::Field("fragile".into()))
    );
    s.nudge(1.0, 0.0).unwrap();
    let copied = s.revision().unwrap();
    s.set_property(Property::ShowWhen, "gift").unwrap();
    assert!(
        s.render(OutputFormat::Pdf)
            .unwrap_err()
            .to_string()
            .contains("missing variable gift")
    );
    s.history(false).unwrap();
    for bad in ["item", "unknown", r#"{"kind":"literal","value":"true"}"#] {
        assert!(s.set_property(Property::ShowWhen, bad).is_err());
        assert_eq!(s.revision().unwrap(), copied);
    }
    s.history(true).unwrap();
    assert_eq!(
        s.selected().unwrap().show_when,
        Some(Expr::Field("gift".into()))
    );
    s.set_property(Property::ShowWhen, "").unwrap();
    assert!(s.selected().unwrap().show_when.is_none());
    assert_eq!(
        s.editor.template().elements[0].show_when,
        Some(Expr::Field("fragile".into()))
    );
    s.render(OutputFormat::Pdf).unwrap();
}

#[test]
fn conditions_fail_visibly_and_remap_once_without_becoming_print_bindings() {
    let mut s = label();
    s.add_variable("gift", ValueType::Boolean).unwrap();
    s.load_preview_data(br#"{"item":{"type":"text","value":"000042"}}"#)
        .unwrap();
    assert!(
        s.preview(OutputFormat::Svg, s.dpi)
            .unwrap()
            .issues
            .iter()
            .any(|issue| issue.contains("missing variable fragile"))
    );
    assert!(s.render(OutputFormat::Zpl).is_err());
    assert!(
        s.load_preview_data(br#"{"fragile":{"type":"text","value":"false"}}"#)
            .is_err()
    );
    s.output = Output::Package;
    let bytes = s.artifact().unwrap().bytes;
    s.import_with_mappings(
        "swap.vpack",
        &bytes,
        "",
        None,
        Some(br#"{"fields":{"fragile":"gift","gift":"fragile"}}"#),
        None,
    )
    .unwrap();
    let mark = &s.editor.template().elements[0];
    assert_eq!(mark.show_when, Some(Expr::Field("gift".into())));
    assert!(mark.content.expression().is_none());
    let imported = formats::Imported {
        template: s.editor.template().clone(),
        diagnostics: vec![],
    };
    let report =
        serde_json::to_value(imported.migration_report(formats::MigrationOrigin::Editable, true))
            .unwrap();
    assert_eq!(report["objects"][0]["fields"], serde_json::json!(["gift"]));
    let mut external = imported;
    external.diagnostics.push(formats::Diagnostic {
        severity: formats::Severity::Unsupported,
        code: "migration_external_merge".into(),
        location: "label".into(),
        message: "External fields".into(),
    });
    let mut mapping = std::collections::BTreeMap::from([("item".into(), "sku".into())]);
    assert!(
        external
            .clone()
            .map_fields(&mapping)
            .unwrap()
            .require_resolved()
            .is_err()
    );
    mapping.insert("gift".into(), "wrapped".into());
    external
        .map_fields(&mapping)
        .unwrap()
        .require_resolved()
        .unwrap();
}

#[test]
fn layer_lookup_is_independent_of_row_filter_and_prevents_lossy_conversion() {
    let mut s = Studio::new(Sample::Bin).unwrap();
    s.import(
        "lines.vellum",
        include_bytes!("../../../qualification/f03/order-lines.vellum"),
        "",
        None,
    )
    .unwrap();
    s.load_preview_data(include_bytes!(
        "../../../qualification/f03/order-lines.json"
    ))
    .unwrap();
    let original = s.revision().unwrap();
    let rows = s.editor.template().elements[1].clone();
    s.editor.select(["heading"]).unwrap();
    let condition = Expr::Lookup {
        table: "order_lines".into(),
        key: Box::new(Expr::Literal("000213".into())),
        column: "print_on_label".into(),
        column_type: ValueType::Boolean,
    };
    s.set_property(
        Property::ShowWhen,
        &serde_json::to_string(&condition).unwrap(),
    )
    .unwrap();
    assert!(s.hidden_layers().contains("heading"));
    let conditional = s.revision().unwrap();
    assert!(
        s.set_property(Property::RepeatTable, "order_lines")
            .is_err()
    );
    assert_eq!(s.revision().unwrap(), conditional);
    let svg = String::from_utf8(s.render(OutputFormat::Svg).unwrap().bytes).unwrap();
    assert!(!svg.contains("data-vellum-id=\"heading\""));
    assert!(svg.contains("data-vellum-id=\"detail\""));
    assert_eq!(s.editor.template().elements[1], rows);
    s.set_property(Property::ShowWhen, "").unwrap();
    assert_eq!(s.revision().unwrap(), original);
}

#[test]
fn stored_forms_refuse_conditions_before_placeholder_or_inventory_processing() {
    use formats::{LineResident, ResidentDialect, ThermalOutput, ThermalProfile, ZplResident};
    let s = label();
    let record: Record = serde_json::from_slice(OFF).unwrap();
    for (format, output) in [
        (
            OutputFormat::Zpl,
            ThermalOutput::ZplRecall(ZplResident {
                form: "R:MARK.ZPL".into(),
                font: None,
                graphics: Default::default(),
            }),
        ),
        (
            OutputFormat::Epl,
            ThermalOutput::ResidentRecall(LineResident {
                form: "MARK".into(),
                dialect: ResidentDialect::Epl2PageMode,
                field_widths: Default::default(),
                graphics: Default::default(),
            }),
        ),
    ] {
        let profile = ThermalProfile {
            format,
            dpi: ir::Dpi::THERMAL,
            output,
            media: None,
        };
        let template = s.editor.template();
        let Err(error) = profile.provision(template, None) else {
            panic!("stored conditional form")
        };
        assert!(error.to_string().contains("conditional layers"), "{error}");
        let error = profile
            .compile(template, &record, format, CompileOptions::default(), None)
            .unwrap_err();
        assert!(error.to_string().contains("conditional layers"), "{error}");
    }
}
