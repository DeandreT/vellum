use editor::studio::{
    InsertKind, Property, Sample, Studio,
    batch::batch_artifact,
    list::{Cell, ListError, RecordList, affected_layers},
};
use formats::OutputFormat;
use ir::{Record, Unit, Value, ValueType};
use std::io::{Cursor, Write};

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

fn workbook(data: &str, shared: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut part = |path: &str, xml: &str| {
        zip.start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    };
    part(
        "[Content_Types].xml",
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
    );
    part(
        "_rels/.rels",
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="workbook" Target="xl/workbook.xml" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"/></Relationships>"#,
    );
    part(
        "xl/workbook.xml",
        r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="List" sheetId="1" r:id="sheet"/></sheets></workbook>"#,
    );
    part(
        "xl/_rels/workbook.xml.rels",
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="sheet" Target="worksheets/sheet1.xml" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet"/></Relationships>"#,
    );
    part(
        "xl/styles.xml",
        r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs></styleSheet>"#,
    );
    part("xl/sharedStrings.xml", shared);
    part(
        "xl/worksheets/sheet1.xml",
        &format!(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{data}</sheetData></worksheet>"#
        ),
    );
    zip.finish().unwrap().into_inner()
}

const STRINGS: &str = r#"<sst uniqueCount="1"><si><t>000042</t></si></sst>"#;
const SHEET: &str = r#"<row r="1">
<c r="A1" t="inlineStr"><is><t>item_id</t></is></c>
<c r="B1" t="inlineStr"><is><t>title</t></is></c>
<c r="C1" t="inlineStr"><is><t>units</t></is></c>
<c r="D1" t="inlineStr"><is><t>due</t></is></c>
<c r="E1" t="inlineStr"><is><t>active</t></is></c></row>
<row r="2"><c r="A2" t="s"><v>0</v></c>
<c r="B2" t="inlineStr"><is><t>Café &amp; 箱</t></is></c>
<c r="C2"><v>2</v></c><c r="D2" s="1"><v>46056</v></c><c r="E2" t="b"><v>1</v></c></row>"#;

#[test]
fn portable_lists_map_the_same_typed_record_and_round_trip() {
    let mut studio = carton();
    for (name, kind) in [
        ("units", ValueType::Integer),
        ("due", ValueType::Date),
        ("active", ValueType::Boolean),
    ] {
        studio.add_variable(name, kind).unwrap();
    }
    let csv = "item_id,title,units,due,active\r\n000042,Café & 箱,2,2026-02-03,true";
    let tsv = csv.replace(',', "\t");
    let xlsx = workbook(SHEET, STRINGS);
    let expected = Record::from([
        ("order".into(), Value::Text("000042".into())),
        ("destination".into(), Value::Text("Café & 箱".into())),
        ("units".into(), Value::Integer(2)),
        ("due".into(), Value::Date("2026-02-03".into())),
        ("active".into(), Value::Boolean(true)),
    ]);
    let before = studio.revision().unwrap();
    for (name,bytes) in [
        ("a.CSV",csv.as_bytes()),("a.TsV",tsv.as_bytes()),("a.XLSX",&xlsx[..]),
        ("a.Xml","<records><record><item_id>000042</item_id><title>Café &amp; 箱</title><units>2</units><due>2026-02-03</due><active>true</active></record></records>".as_bytes()),
        ("a.JSON",r#"[{"item_id":"000042","title":"Café & 箱","units":2,"due":"2026-02-03","active":true}]"#.as_bytes()),
    ] {
        let mut list=RecordList::from_file(name,bytes).unwrap_or_else(|e|panic!("{name}: {e}"));
        list.map_column("order","item_id").unwrap();
        list.map_column("destination","title").unwrap();
        list.preview(&mut studio,1).unwrap();
        assert_eq!(*studio.editor.preview_record(),expected,"{name}");
        let template=studio.editor.template();
        let saved=list.export_json(template,&[1]).unwrap();
        let copy=RecordList::from_file("copy.json",&saved).unwrap();
        assert_eq!(copy.record(template,1).unwrap(),expected);
    }
    assert_eq!(before.manifest(), studio.revision().unwrap().manifest());
}

#[test]
fn reject_ambiguous_or_unsafe_list_structures() {
    for (ext, input) in [
        ("json", r#"[{"a":1,"\u0061":2}]"#),
        ("json", r#"[{"a":{"type":"text","value":"x","value":"y"}}]"#),
        ("json", r#"[{"a":null}]"#),
        ("json", r#"[{"a":[1]}]"#),
        ("json", r#"[{"a":9223372036854775808}]"#),
        (
            "xml",
            "<records><record><a>1</a><a>2</a></record></records>",
        ),
        ("xml", "<records><record><a><b/></a></record></records>"),
        ("xml", "<records><record a='1'/></records>"),
        (
            "xml",
            "<!DOCTYPE records [<!ENTITY a 'A'>]><records><record><a>&a;</a></record></records>",
        ),
        ("csv", "a,a\n1,2"),
        ("tsv", "a\t a \n1\t2"),
        ("tsv", "a\tb\n\"bad\"\t\"open"),
        ("tsv", "a\tb\n1\t2\t3"),
        ("txt", "a\n1"),
    ] {
        assert!(
            RecordList::from_file(&format!("list.{ext}"), input.as_bytes()).is_err(),
            "{input}"
        );
    }
    assert!(RecordList::from_file("a.tsv", b"a\n\xff").is_err());
    assert!(RecordList::from_file("a.tsv", "a\n".repeat(4098).as_bytes()).is_err());
}

#[test]
fn worksheet_rejects_cached_formulas_bad_positions_and_expansion() {
    for (old, new) in [
        ("<v>2</v>", "<f>1+1</f><v>2</v>"),
        ("A2", "A3"),
        ("B2", "A2"),
        ("<v>0</v>", "<v>oops</v>"),
        ("<v>1</v>", "<v>maybe</v>"),
        ("title", "item_id"),
        ("<v>46056</v>", "<v>46056.5</v>"),
        ("<v>2</v>", "<v>2</v><v>3</v>"),
        ("E2", "F2"),
        ("<row r=\"2\">", "<row r=\"1\">"),
    ] {
        assert!(
            RecordList::from_file("a.xlsx", &workbook(&SHEET.replace(old, new), STRINGS)).is_err(),
            "{new}"
        );
    }
    assert!(
        RecordList::from_file(
            "a.xlsx",
            &workbook(SHEET, r#"<sst uniqueCount="1000000000000"/>"#)
        )
        .is_err()
    );
    let shared = STRINGS.replace("000042", &"x".repeat(65536));
    let rows = (3..=70)
        .map(|n| format!(r#"<row r="{n}"><c r="A{n}" t="s"><v>0</v></c></row>"#))
        .collect::<String>();
    let error =
        RecordList::from_file("a.xlsx", &workbook(&format!("{SHEET}{rows}"), &shared)).unwrap_err();
    assert!(error.to_string().contains("4 MiB"), "{error}");
}

#[test]
fn missing_fields_and_native_identity_errors_are_repairable() {
    let mut studio = carton();
    for (name, source) in [
        (
            "a.tsv",
            "\u{feff}order\tdestination\n000042\t\"West\tDock\"\n000042",
        ),
        (
            "a.xml",
            "<records><record><order>000042</order><destination>West</destination></record><record><order>000042</order></record></records>",
        ),
        (
            "a.json",
            r#"[{"order":"000042","destination":"West"},{"order":"000042"}]"#,
        ),
    ] {
        let mut list = RecordList::from_file(name, source.as_bytes()).unwrap();
        list.preview(&mut studio, 1).unwrap();
        assert!(
            matches!(list.preview(&mut studio,2),Err(ListError::Cell{row:2,field,..}) if field=="destination")
        );
        assert_eq!(studio.variable_text("destination"), "");
        list.correct(2, "destination", "East").unwrap();
        list.preview(&mut studio, 2).unwrap();
        assert_eq!(studio.variable_text("order"), "000042");
    }
    let sheet = SHEET.replace("t=\"s\"><v>0", "t=\"n\"><v>42");
    let mut list = RecordList::from_file("a.xlsx", &workbook(&sheet, STRINGS)).unwrap();
    list.map_column("order", "item_id").unwrap();
    list.map_column("destination", "title").unwrap();
    assert!(
        matches!(list.preview(&mut studio,1),Err(ListError::Cell{row:1,field,..}) if field=="order")
    );
    list.correct(1, "item_id", "000042").unwrap();
    list.preview(&mut studio, 1).unwrap();
    assert_eq!(studio.variable_text("order"), "000042");
}
