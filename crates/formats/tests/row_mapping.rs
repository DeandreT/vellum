use expr::Bindings;
use formats::{CompileOptions, Imported, MigrationOrigin, OutputFormat, compile};
use ir::{Content, Dpi, Expr, Record, RevisionPackage, Template, Value, ValueType, Variable};

const LABEL: &[u8] = include_bytes!("../../../qualification/f03/order-lines.vellum");
const RECORD: &[u8] = include_bytes!("../../../qualification/f03/order-lines.json");

#[test]
fn simultaneous_swaps_preserve_row_scope_and_repacked_output() {
    let original = Template::from_json(LABEL).unwrap();
    let data: Record = serde_json::from_slice(RECORD).unwrap();
    let mut source = original.clone();
    source.variables.insert(
        "print_on_label".into(),
        source.variables["order_lines"].clone(),
    );
    for (name, text) in [("order_id", ""), ("description", "WRONG")] {
        source.variables.insert(
            name.into(),
            Variable {
                kind: ValueType::Text,
                default: Some(Value::Text(text.into())),
            },
        );
    }
    let Content::RepeatRows { layout } = &mut source.elements[1].content else {
        unreachable!()
    };
    let key = layout.columns[0].value.clone();
    layout.show_when = Some(Expr::Lookup {
        table: "print_on_label".into(),
        key: Box::new(key),
        column: "print_on_label".into(),
        column_type: ValueType::Boolean,
    });
    layout.columns[1].value = Expr::Concat(vec![
        Expr::Field("order_id".into()),
        layout.columns[1].value.clone(),
    ]);
    // The two tables have identical types but differ in order and visibility.
    let mut lines = data["order_lines"].clone();
    let Value::LookupTable(table) = &mut lines else {
        unreachable!()
    };
    table.rows[0].insert("print_on_label".into(), Value::Boolean(false));
    let mut flags = data["order_lines"].clone();
    let Value::LookupTable(table) = &mut flags else {
        unreachable!()
    };
    table.rows.reverse();
    let before = Record::from([
        ("order_lines".into(), lines.clone()),
        ("print_on_label".into(), flags.clone()),
    ]);
    let after = Record::from([
        ("print_on_label".into(), lines),
        ("order_lines".into(), flags),
    ]);
    let imported = Imported {
        template: source.clone(),
        diagnostics: vec![],
    };
    let mapped = imported
        .map_fields(
            &[
                ("order_lines".into(), "print_on_label".into()),
                ("print_on_label".into(), "order_lines".into()),
                ("order_id".into(), "description".into()),
                ("description".into(), "order_id".into()),
            ]
            .into(),
        )
        .unwrap();
    let report =
        serde_json::to_value(mapped.migration_report(MigrationOrigin::Editable, false)).unwrap();
    assert_eq!(
        report["objects"][1]["fields"],
        serde_json::json!(["description", "order_lines", "print_on_label"])
    );
    let bytes = serde_json::to_vec(&RevisionPackage::new(&mapped.template).unwrap()).unwrap();
    let reopened = serde_json::from_slice::<RevisionPackage>(&bytes)
        .unwrap()
        .verify()
        .unwrap();
    assert_eq!(reopened.fonts, original.fonts);
    assert_eq!(reopened.elements[2..], original.elements[2..]);
    let Content::RepeatRows { layout } = &reopened.elements[1].content else {
        unreachable!()
    };
    let bindings = Bindings::new(&reopened.variables, &after).unwrap();
    let rows = &bindings.table(&layout.table).unwrap().rows;
    let actual: Vec<_> = rows
        .iter()
        .map(|row| {
            let row = bindings.in_row(row);
            (
                row.evaluate(&layout.columns[0].value).unwrap(),
                row.evaluate(&layout.columns[1].value).unwrap(),
                row.evaluate_boolean(layout.show_when.as_ref().unwrap())
                    .unwrap(),
            )
        })
        .collect();
    assert_eq!(
        actual,
        [
            ("000042".into(), "A12 — Café".into(), true),
            ("000107".into(), "箱 0042".into(), true),
            ("000213".into(), "رقم 0042 — A12".into(), false),
        ]
    );
    for format in [
        OutputFormat::Svg,
        OutputFormat::Pdf,
        OutputFormat::Png,
        OutputFormat::Zpl,
    ] {
        let render = |template, record| {
            compile(
                template,
                record,
                format,
                CompileOptions {
                    dpi: Dpi::try_from(300).unwrap(),
                },
            )
            .unwrap()
            .bytes
        };
        let expected = render(&original, &data);
        assert_eq!(render(&source, &before), expected);
        assert_eq!(render(&reopened, &after), expected);
    }
}
