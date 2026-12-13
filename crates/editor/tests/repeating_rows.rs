use editor::studio::{Output, Property, Sample, Studio};
use formats::OutputFormat;
use ir::{Dpi, REPEATING_ROWS_SCHEMA_VERSION, TYPOGRAPHY_SCHEMA_VERSION, Template, Value};

const LABEL: &[u8] = include_bytes!("../../../qualification/f03/order-lines.vellum");
const RECORD: &[u8] = include_bytes!("../../../qualification/f03/order-lines.json");

#[test]
fn studio_edits_row_condition_without_saving_the_preview_record() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    studio
        .import("order-lines.vellum", LABEL, "", None)
        .unwrap();
    studio.load_preview_data(RECORD).unwrap();
    studio.editor.select(["detail"]).unwrap();
    assert!(!studio.save_defaults);
    let source_pdf = studio.render(OutputFormat::Pdf).unwrap();
    let source_svg = studio.preview(OutputFormat::Svg, Dpi::CSS).unwrap();
    assert!(
        source_svg
            .issues
            .iter()
            .any(|item| item.contains(r#"source row 3 ("000213")"#))
    );
    studio.output = Output::Package;
    let original_package = studio.artifact().unwrap();

    let condition = studio
        .properties()
        .into_iter()
        .find(|(property, _)| *property == Property::RepeatCondition)
        .unwrap()
        .1;
    studio.set_property(Property::RepeatCondition, "").unwrap();
    assert_ne!(
        studio.render(OutputFormat::Pdf).unwrap().bytes,
        source_pdf.bytes
    );
    assert!(
        !studio
            .preview(OutputFormat::Svg, Dpi::CSS)
            .unwrap()
            .issues
            .iter()
            .any(|item| item.contains("000213"))
    );
    assert_ne!(studio.artifact().unwrap().bytes, original_package.bytes);
    studio
        .set_property(Property::RepeatCondition, &condition)
        .unwrap();
    assert_eq!(
        studio.render(OutputFormat::Pdf).unwrap().bytes,
        source_pdf.bytes
    );

    studio
        .set_property(
            Property::RepeatCondition,
            r#"{"kind":"literal","value":"false"}"#,
        )
        .unwrap();
    let failure = studio.render(OutputFormat::Pdf).unwrap_err().to_string();
    assert!(failure.contains("must return a boolean"), "{failure}");
    studio.history(false).unwrap();
    let before = studio.artifact().unwrap();
    assert!(studio.set_property(Property::RepeatColumns, "[]").is_err());
    assert_eq!(studio.artifact().unwrap(), before);

    studio.set_variable("label_title", "PREVIEW ONLY").unwrap();
    assert_ne!(
        studio.render(OutputFormat::Pdf).unwrap().bytes,
        source_pdf.bytes
    );
    assert_eq!(studio.artifact().unwrap(), original_package);

    let mut reopened = Studio::new(Sample::Bin).unwrap();
    reopened
        .import(
            "relocated/order-lines.vpack",
            &original_package.bytes,
            "",
            None,
        )
        .unwrap();
    assert!(reopened.editor.preview_record().is_empty());
    let variables = &reopened.editor.template().variables;
    assert_eq!(
        variables["label_title"].default,
        Some(Value::Text("ORDER DETAIL".into()))
    );
    assert_eq!(variables["order_lines"].default, None);
    let without_data = reopened.render(OutputFormat::Pdf).unwrap_err().to_string();
    assert!(
        without_data.contains("missing variable order_lines"),
        "{without_data}"
    );
    reopened.load_preview_data(RECORD).unwrap();
    assert_eq!(
        reopened.render(OutputFormat::Pdf).unwrap().bytes,
        source_pdf.bytes
    );
    assert_eq!(
        reopened.preview(OutputFormat::Svg, Dpi::CSS).unwrap().bytes,
        source_svg.bytes
    );
}

#[test]
fn selecting_a_repeat_source_upgrades_one_layer_and_undo_restores_the_older_revision() {
    let mut earlier = Template::from_json(LABEL).unwrap();
    earlier.elements.retain(|el| el.id != "detail");
    earlier.schema_version = TYPOGRAPHY_SCHEMA_VERSION;
    let mut studio = Studio::new(Sample::Carton).unwrap();
    studio
        .import(
            "earlier.vellum",
            &earlier.canonical_json().unwrap(),
            "",
            None,
        )
        .unwrap();
    studio.editor.select(["heading"]).unwrap();
    assert!(
        studio
            .properties()
            .contains(&(Property::RepeatTable, String::new()))
    );
    assert!(
        studio
            .set_property(Property::RepeatTable, "label_title")
            .is_err()
    );
    assert_eq!(studio.editor.template(), &earlier);
    studio
        .set_property(Property::RepeatTable, "order_lines")
        .unwrap();
    assert_eq!(
        studio.editor.template().schema_version,
        REPEATING_ROWS_SCHEMA_VERSION
    );
    studio.history(false).unwrap();
    assert_eq!(studio.editor.template(), &earlier);
}
