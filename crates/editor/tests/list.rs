use editor::studio::{
    InsertKind, Property, Sample, Studio,
    batch::batch_artifact,
    list::{Cell, ListError, RecordList, affected_layers},
};
use formats::OutputFormat;
use ir::{Record, Unit, Value, ValueType};

fn carton() -> Studio {
    let mut studio = Studio::new(Sample::Bin).unwrap();
    studio
        .create_blank("Carton", "100", "75", Unit::Mm)
        .unwrap();
    studio.add_variable("order", ValueType::Text).unwrap();
    studio.add_variable("destination", ValueType::Text).unwrap();
    for (kind, field) in [
        (InsertKind::Text, "order"),
        (InsertKind::Barcode, "order"),
        (InsertKind::Text, "destination"),
    ] {
        studio.insert(kind).unwrap();
        studio.set_property(Property::Binding, field).unwrap();
    }
    studio.set_property(Property::Y, "27").unwrap();
    studio
}

#[test]
fn repair_replaces_only_the_selected_preview_and_exports_the_chosen_order() {
    let source = b"Order ID,Ship to,Lane\r\n000042,RNO DC-04,NV12\r\n000107,,CA07\r\n000213,SLC DC-02,UT03\r\n";
    let mut list = RecordList::from_csv(source).unwrap();
    let mut studio = carton();
    let before = studio.revision().unwrap();
    assert_eq!(list.row_count(), 3);
    assert!(matches!(list.cell(2, "Order ID"), Some(Cell::Input(s)) if s == "000107"));
    list.map_column("order", "Order ID").unwrap();
    list.map_column("destination", "Ship to").unwrap();
    list.preview(&mut studio, 1).unwrap();
    assert_eq!(studio.variable_text("destination"), "RNO DC-04");
    assert!(matches!(
        list.preview(&mut studio, 2),
        Err(ListError::Cell {row: 2, field, ..}) if field == "destination"
    ));
    assert_eq!(studio.variable_text("destination"), "");
    assert!(studio.render(OutputFormat::Svg).is_err());
    assert!(
        list.export_json(studio.editor.template(), &[1, 2, 3])
            .is_err()
    );
    assert!(list.export_json(studio.editor.template(), &[1, 3]).is_ok());
    let layers = affected_layers(studio.editor.template(), "order");
    assert_eq!(layers.len(), 2);
    for id in layers {
        assert_eq!(
            studio.editor.preview_value(id).unwrap().as_deref(),
            Some("000107")
        );
    }

    list.correct(2, "Ship to", "OAK DC-03").unwrap();
    list.preview(&mut studio, 2).unwrap();
    assert!(!studio.save_defaults);
    assert!(studio.variable_error("destination").is_none());
    let svg = String::from_utf8(studio.render(OutputFormat::Svg).unwrap().bytes).unwrap();
    assert!(svg.contains("OAK DC-03") && svg.contains("000107"));
    let template = studio.editor.template();
    let bytes = list.export_json(template, &[2, 1]).unwrap();
    let rows: Vec<Record> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], *studio.editor.preview_record());
    assert_eq!(rows[1]["order"], Value::Text("000042".into()));
    let pdf = batch_artifact(template, &bytes, None, None).unwrap();
    let text = String::from_utf8_lossy(&pdf.bytes);
    assert!(text.find("(000107) Tj").unwrap() < text.find("(000042) Tj").unwrap());
    assert!(!text.contains("000213"));
    assert_eq!(before.manifest(), studio.revision().unwrap().manifest());
    assert!(
        RecordList::from_csv(source)
            .unwrap()
            .cell(2, "Ship to")
            .is_some_and(|cell| matches!(cell, Cell::Input(s) if s.is_empty()))
    );
}

#[test]
fn typed_mismatch_is_not_coerced_and_missing_cells_cannot_inherit_defaults() {
    let mut studio = carton();
    studio.set_variable("destination", "Saved").unwrap();
    let before = studio.revision().unwrap();
    let mut list = RecordList::from_json(
        br#"[
        {"order":{"type":"text","value":"000042"},"destination":{"type":"text","value":"A"}},
        {"order":{"type":"integer","value":107},"destination":{"type":"text","value":"B"}},
        {"order":{"type":"text","value":"000213"}}
    ]"#,
    )
    .unwrap();
    list.preview(&mut studio, 1).unwrap();
    assert!(
        matches!(list.preview(&mut studio, 2), Err(ListError::Cell {row:2, field,..}) if field=="order")
    );
    assert!(!studio.editor.preview_record().contains_key("order"));
    list.correct(2, "order", "000107").unwrap();
    list.preview(&mut studio, 2).unwrap();
    assert_eq!(studio.variable_text("order"), "000107");
    assert!(
        matches!(list.preview(&mut studio, 3), Err(ListError::Cell {row:3, field,..}) if field=="destination")
    );
    assert!(studio.render(OutputFormat::Pdf).is_err());
    list.correct(3, "destination", "C").unwrap();
    list.preview(&mut studio, 3).unwrap();
    assert_eq!(studio.variable_text("destination"), "C");
    assert_eq!(before.manifest(), studio.revision().unwrap().manifest());
}

#[test]
fn csv_values_use_the_labels_types_and_a_failed_edit_cannot_export_the_old_value() {
    let mut studio = carton();
    studio.add_variable("units", ValueType::Integer).unwrap();
    studio.add_variable("due", ValueType::Date).unwrap();
    let mut list =
        RecordList::from_csv(b"order,destination,units,due\n000042,RNO,24,2026-02-29").unwrap();
    assert!(matches!(
        list.preview(&mut studio, 1),
        Err(ListError::Cell { row: 1, field, .. }) if field == "due"
    ));
    list.correct(1, "due", "2026-02-28").unwrap();
    list.preview(&mut studio, 1).unwrap();
    assert_eq!(studio.editor.preview_record()["units"], Value::Integer(24));
    assert_eq!(
        studio.editor.preview_record()["order"],
        Value::Text("000042".into())
    );
    list.correct(1, "units", "two").unwrap();
    assert!(list.preview(&mut studio, 1).is_err());
    assert!(!studio.editor.preview_record().contains_key("units"));
    assert!(list.export_json(studio.editor.template(), &[1]).is_err());
}

#[test]
fn quoted_spreadsheet_cells_preserve_text_and_logical_row_numbers() {
    let mut list = RecordList::from_csv(
        b"\xef\xbb\xbf\"Order ID\",\"Ship to\",\"Memo, optional\"\r\n\
        \"000042\",\"Reno, NV\",\"Door \"\"B\"\"\r\nWest\"\r\n\
        \r\n\
        \"000107\",\"Oakland, CA\",ok\r\n",
    )
    .unwrap();
    assert_eq!(list.row_count(), 3);
    assert!(
        matches!(list.cell(1, "Memo, optional"), Some(Cell::Input(s)) if s == "Door \"B\"\r\nWest")
    );
    list.map_column("order", "Order ID").unwrap();
    list.map_column("destination", "Ship to").unwrap();
    let studio = carton();
    let template = studio.editor.template();
    assert!(matches!(
        list.export_json(template, &[1, 2, 3]),
        Err(ListError::Cell { row: 2, .. })
    ));
    let rows: Vec<Record> =
        serde_json::from_slice(&list.export_json(template, &[3, 1]).unwrap()).unwrap();
    assert_eq!(rows[0]["order"], Value::Text("000107".into()));
    assert_eq!(rows[1]["order"], Value::Text("000042".into()));
    assert_eq!(rows[1]["destination"], Value::Text("Reno, NV".into()));
}

#[test]
fn shipping_carton_never_proofs_or_exports_saved_values_for_bad_list_cells() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    let before = studio.revision().unwrap();
    assert_eq!(studio.variable_text("destination"), "RNO DC-04");
    assert_eq!(studio.variable_text("units"), "24");
    let mut list =
        RecordList::from_csv(b"order,destination,units\n000042,DEN HUB,17\n000107,,two\n").unwrap();
    list.preview(&mut studio, 1).unwrap();
    assert_eq!(studio.variable_text("destination"), "DEN HUB");
    assert!(studio.preview(OutputFormat::Svg, studio.dpi).is_ok());

    let errors = list.row_errors(studio.editor.template(), 2);
    assert_eq!(errors.len(), 2);
    for name in ["destination", "units"] {
        assert!(
            errors
                .iter()
                .any(|error| matches!(error, ListError::Cell {row: 2, field,..} if field == name))
        );
        assert_eq!(affected_layers(studio.editor.template(), name), [name]);
    }
    assert_eq!(studio.variable_text("order"), "000042");
    assert!(list.preview(&mut studio, 2).is_err());
    assert_eq!(studio.variable_text("order"), "000107");
    for field in ["destination", "units"] {
        assert_eq!(studio.variable_text(field), "");
        assert!(studio.variable_error(field).unwrap().contains("Row 2"));
    }
    for format in [OutputFormat::Svg, OutputFormat::Png] {
        assert!(studio.preview(format, studio.dpi).is_err());
    }
    assert!(studio.artifact().is_err());
    assert!(studio.render(OutputFormat::Pdf).is_err());
    assert!(list.export_json(studio.editor.template(), &[2, 1]).is_err());

    list.correct(2, "destination", "OAK DC-03").unwrap();
    assert!(
        matches!(list.preview(&mut studio, 2), Err(ListError::Cell {row:2, field,..}) if field=="units")
    );
    assert!(studio.variable_error("destination").is_none());
    assert!(studio.preview(OutputFormat::Svg, studio.dpi).is_err());
    assert!(list.export_json(studio.editor.template(), &[1, 2]).is_err());

    list.correct(2, "units", "31").unwrap();
    list.preview(&mut studio, 2).unwrap();
    let svg =
        String::from_utf8(studio.preview(OutputFormat::Svg, studio.dpi).unwrap().bytes).unwrap();
    assert!(svg.contains("OAK DC-03") && svg.contains("UNITS 31"));
    assert!(!svg.contains("DEN HUB") && !svg.contains("RNO DC-04"));
    let rows: Vec<Record> =
        serde_json::from_slice(&list.export_json(studio.editor.template(), &[2, 1]).unwrap())
            .unwrap();
    assert_eq!(rows[0], *studio.editor.preview_record());
    assert_eq!(rows[0]["units"], Value::Integer(31));
    assert_eq!(rows[1]["destination"], Value::Text("DEN HUB".into()));
    assert!(!studio.save_defaults);
    assert_eq!(studio.revision().unwrap().manifest(), before.manifest());
}

#[test]
fn malformed_lists_and_invalid_selections_never_shift_or_drop_rows() {
    for bad in [
        "a,a\n1,2",
        "a,b\n1,2,3",
        "\"a\",a\n1,2",
        "a,b\n",
        "\"a,b\n1,2",
    ] {
        assert!(RecordList::from_csv(bad.as_bytes()).is_err());
    }
    for bad in ["\"Reno, NV", "Re\"no", "\"Reno\"oops"] {
        let csv = format!("order,destination\n000042,A\n\n000107,{bad}\n");
        assert!(matches!(
            RecordList::from_csv(csv.as_bytes()),
            Err(ListError::Cell { row: 3, .. })
        ));
    }
    let list = RecordList::from_csv(b"order,destination\n000042,A\n\n000107,B").unwrap();
    let studio = carton();
    assert_eq!(list.row_count(), 3);
    for rows in [&[][..], &[0], &[4], &[1, 1], &[1, 2, 3]] {
        assert!(list.export_json(studio.editor.template(), rows).is_err());
    }
}
