use editor::studio::{Output, Property, Sample, Studio, StudioError};
use formats::{CompileOptions, OutputFormat};
use ir::{Record, Template, Value};
use serde_json::{Value as Json, json};

const LABEL: &[u8] = include_bytes!("../../../qualification/fixtures/author-carton.vellum");
const RECORD: &[u8] = include_bytes!("../../../qualification/fixtures/author-carton-record.json");

fn open() -> Studio {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    studio
        .import("author-carton.vellum", LABEL, "", None)
        .unwrap();
    studio.load_preview_data(RECORD).unwrap();
    studio
}

fn svg(studio: &Studio) -> String {
    String::from_utf8(studio.render(OutputFormat::Svg).unwrap().bytes).unwrap()
}

fn row<'a>(record: &'a mut Json, table: &str) -> &'a mut Json {
    &mut record[table]["value"]["rows"][0]
}

#[test]
fn f04_joins_typed_sources_and_keeps_preview_out_of_saved_and_production_inputs() {
    let mut studio = open();
    assert!(!studio.save_defaults);
    let original_svg = svg(&studio);
    for expected in ["000042", "Café", "250 g", "WO-0107", "2026-02-03"] {
        assert!(original_svg.contains(expected), "missing {expected}");
    }
    assert_eq!(
        studio.editor.preview_value("case-code").unwrap().as_deref(),
        Some("(00)000123456789012343")
    );
    studio.output = Output::Template;
    let original_template = studio.artifact().unwrap();
    studio.output = Output::Package;
    let original_package = studio.artifact().unwrap();

    let mut preview: Json = serde_json::from_slice(RECORD).unwrap();
    row(&mut preview, "wms_cartons")["qty"]["value"] = json!(3);
    row(&mut preview, "erp_items")["title"]["value"] = json!("Only in preview");
    studio
        .load_preview_data(&serde_json::to_vec(&preview).unwrap())
        .unwrap();
    let draft = svg(&studio);
    assert!(draft.contains("Only in preview"));
    assert!(draft.contains("375 g"));
    assert!(matches!(
        studio.render_for_print(OutputFormat::Zpl),
        Err(StudioError::PreviewOnlyPrint)
    ));
    assert_eq!(studio.artifact().unwrap(), original_package);
    studio.output = Output::Template;
    assert_eq!(studio.artifact().unwrap(), original_template);

    let approved: Record = serde_json::from_slice(RECORD).unwrap();
    let template = Template::from_json(&original_template.bytes).unwrap();
    assert!(
        formats::compile(
            &template,
            &Record::new(),
            OutputFormat::Svg,
            CompileOptions::default(),
        )
        .is_err()
    );
    let production = formats::compile(
        &template,
        &approved,
        OutputFormat::Svg,
        CompileOptions::default(),
    )
    .unwrap();
    assert_eq!(production.bytes, original_svg.as_bytes());
    assert_eq!(approved["carton"], Value::Text("CARTON-0042".into()));
    assert!(
        studio
            .editor
            .set_variable_default("erp_items", Some(approved["erp_items"].clone()))
            .is_err()
    );
    assert_eq!(studio.artifact().unwrap(), original_template);

    // Bulk load retires edits from the old preview record, without undoing
    // actual changes to the document.
    studio.editor.select(["due"]).unwrap();
    studio.set_property(Property::Name, "Due date").unwrap();
    studio.set_variable("carton", "old-preview").unwrap();
    studio.load_preview_data(RECORD).unwrap();
    studio.history(false).unwrap();
    assert_eq!(studio.editor.preview_record()["carton"], approved["carton"]);
    assert!(studio.selected().unwrap().name.is_empty());
}

#[test]
fn f04_bad_source_rows_are_actionable_and_cannot_render() {
    let fixture = || serde_json::from_slice::<Json>(RECORD).unwrap();
    let mut studio = open();
    let good = svg(&studio);
    let mut duplicate = fixture();
    let same = row(&mut duplicate, "erp_items").clone();
    duplicate["erp_items"]["value"]["rows"]
        .as_array_mut()
        .unwrap()
        .push(same);
    let mut bad_date = fixture();
    row(&mut bad_date, "mes_orders")["due"]["value"] = json!("2026-02-30");
    for (record, expected) in [(duplicate, "duplicate text key"), (bad_date, "column due")] {
        let message = studio
            .load_preview_data(&serde_json::to_vec(&record).unwrap())
            .unwrap_err()
            .to_string();
        assert!(message.contains(expected), "{message}");
        assert_eq!(svg(&studio), good);
    }
    assert!(studio.load_preview_data(b"{invalid").is_err());
    assert_eq!(svg(&studio), good);

    let mut missing = fixture();
    row(&mut missing, "wms_cartons")["item_id"]["value"] = json!("009999");
    let mut zero = fixture();
    row(&mut zero, "wms_cartons")["qty"]["value"] = json!(0);
    let mut too_many = fixture();
    row(&mut too_many, "wms_cartons")["qty"]["value"] = json!(11);
    let mut forged = fixture();
    row(&mut forged, "wms_cartons")["sscc"]["value"] = json!("000123456789012344");
    let mut overflow = fixture();
    row(&mut overflow, "erp_items")["weight_grams"]["value"] = json!(i64::MAX);
    let mut wrong_type = fixture();
    wrong_type["erp_items"]["value"]["columns"]["weight_grams"] = json!("text");
    row(&mut wrong_type, "erp_items")["weight_grams"] = json!({"type": "text", "value": "125"});
    for (record, expected) in [
        (missing, "no row with key \"009999\""),
        (zero, "IntegerRange"),
        (too_many, "IntegerRange"),
        (forged, "incorrect check digit"),
        (overflow, "integer arithmetic overflow"),
        (wrong_type, "column weight_grams as Integer"),
    ] {
        studio
            .load_preview_data(&serde_json::to_vec(&record).unwrap())
            .unwrap();
        let message = studio.render(OutputFormat::Svg).unwrap_err().to_string();
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn duplicate_lookup_json_members_are_rejected_before_replacing_preview_data() {
    let mut studio = open();
    let original = svg(&studio);
    let raw = std::str::from_utf8(RECORD).unwrap();
    for (from, to, expected) in [
        (
            r#""item_id": { "type": "text", "value": "000042" }"#,
            r#""item_id": {"type": "text", "value": "000107"}, "item_id": {"type": "text", "value": "000042"}"#,
            r#"duplicate member "item_id" in lookup row 1"#,
        ),
        (
            r#""qty": { "type": "integer", "value": 2 }"#,
            r#""qty": {"type": "integer", "value": 3}, "qty": {"type": "integer", "value": 2}"#,
            r#"duplicate member "qty" in lookup row 1"#,
        ),
        (
            r#""qty": "integer""#,
            r#""qty": "text", "qty": "integer""#,
            r#"duplicate member "qty" in lookup columns"#,
        ),
    ] {
        let duplicate = raw.replacen(from, to, 1);
        assert_ne!(duplicate, raw);
        let message = studio
            .load_preview_data(duplicate.as_bytes())
            .unwrap_err()
            .to_string();
        assert!(message.contains(expected), "{message}");
        assert_eq!(svg(&studio), original);
    }
}

#[test]
fn author_expression_edits_use_the_normal_inspector_and_revision() {
    let mut studio = open();
    studio.editor.select(["due"]).unwrap();
    let expression = studio
        .properties()
        .into_iter()
        .find(|(key, _)| *key == Property::Expression)
        .unwrap()
        .1;
    let before = studio.revision().unwrap();
    let expression = expression.replace("YYYY-MM-DD", "DD/MM/YYYY");
    studio
        .set_property(Property::Expression, &expression)
        .unwrap();
    assert!(svg(&studio).contains("03/02/2026"));
    let changed = studio.revision().unwrap();
    assert_ne!(changed.manifest(), before.manifest());

    // A malformed or unbound expression leaves the selected layer unchanged.
    assert!(studio.set_property(Property::Expression, "{").is_err());
    assert!(
        studio
            .set_property(
                Property::Expression,
                r#"{"kind":"field","value":"missing"}"#
            )
            .is_err()
    );
    assert_eq!(studio.revision().unwrap().manifest(), changed.manifest());

    studio.editor.select(["case-code"]).unwrap();
    studio.set_property(
        Property::Expression,
        r#"{"kind":"gs1","value":[{"ai":"00","input":{"kind":"format","value":{"input":{"kind":"literal","value":"00012345678901234"},"filters":[{"kind":"gs1_check_digit"}]}}}]}"#,
    ).unwrap();
    assert_eq!(
        studio.editor.preview_value("case-code").unwrap().as_deref(),
        Some("(00)000123456789012343")
    );

    let mut defaults = Studio::new(Sample::Carton).unwrap();
    defaults.save_defaults = false;
    assert!(defaults.render_for_print(OutputFormat::Zpl).is_ok());
}
