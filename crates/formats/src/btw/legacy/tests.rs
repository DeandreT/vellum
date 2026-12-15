use super::*;
use expr::Bindings;
use ir::{Content, Record};

#[test]
fn square_grid_uses_saved_pitch_and_height() {
    fn grid(pitch: i32, height: i32) -> Result<u16> {
        let mut record = pitch.to_le_bytes().to_vec();
        record.extend([0, 0]);
        record.extend(height.to_le_bytes());
        objects::square_grid(&mut Reader(&record)).map(|(_, side)| side)
    }
    assert_eq!(grid(2000, 394).unwrap(), 20);
    assert_eq!(grid(1250, 404).unwrap(), 32);
    assert!(grid(2000, 390).is_err()); // exactly between grid sizes
    assert!(grid(2000, 380).is_err()); // not an ECC 200 square
    assert!(grid(0, 400).is_err());
    assert!(grid(1, i32::MAX).is_err());
}

#[test]
fn printer_length_disambiguates_repeated_settings_headers() {
    let header = b"\xff\xff\x10\0\x0a\0\x01\0\0\0\0\x01\x08\0\x0a\0";
    let mut body = b"\xff\xfe\xff\x01P\0\x01".to_vec();
    body.extend((header.len() as u32).to_le_bytes());
    body.extend(header);
    body.extend(b"\xff\xfe\xff\x01M\0\xff\xfe\xff\x01L\0");
    body.extend([0, 0, 255, 255]);
    body.extend([0; 6]);
    body.extend(b"\xff\xfe\xff\x01.\0\0\xff\xff\0\x01\0\0\0");
    body.extend(header);
    body.extend([0; 26]);
    body.extend([255, 255, 0, 0, 0, 0, 1, 0, 0, 0]);
    body.extend(b"\xff\xfe\xff\x01Q\0");
    body.extend(header);
    let mut r = Reader(&body);
    assert_eq!(database_setup(&mut r).unwrap(), "Q");
    assert_eq!(r.0, header);
    body[7..11].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(database_setup(&mut Reader(&body)).is_err());
}

#[test]
fn conditional_matrix_binds_serial_and_checks_gtin() {
    let parts = [
        Expr::Literal("01".into()),
        Expr::Literal("0950600013435".into()),
        Expr::Literal("21".into()),
        Expr::Field("unit".into()),
    ];
    let expr = objects::gs1(&parts, "unit").unwrap();
    let schema = ir::Schema::from([(
        "unit".into(),
        Variable {
            kind: ValueType::Text,
            default: Some(Value::Text(String::new())),
        },
    )]);
    let shown = Expr::Present("unit".into());
    let empty = Record::new();
    assert!(
        !Bindings::new(&schema, &empty)
            .unwrap()
            .evaluate_boolean(&shown)
            .unwrap()
    );
    let data = Record::from([("unit".into(), Value::Text("C5".into()))]);
    let live = Bindings::new(&schema, &data).unwrap();
    assert!(live.evaluate_boolean(&shown).unwrap());
    assert_eq!(live.evaluate(&expr).unwrap(), "(01)09506000134352(21)C5");
    assert!(objects::gs1(&parts, "other").is_err());
    assert!(objects::gs1(&parts[..3], "unit").is_err());
}

#[test]
fn group_order_tracks_source_objects_not_generated_layers() {
    let mut b = Builder::new(InputFormat::Btw, "Group", 60., 30.).unwrap();
    for text in ["A", "B", "C", "D"] {
        b.push(
            crate::ingest::bounds(1., 2., 5., 5.).unwrap(),
            Content::Text {
                text: text.into(),
                style: crate::ingest::text_style(2.).unwrap(),
            },
        );
    }
    let mut list = vec![2, 0, 255, 255, 0, 0, 15, 0];
    list.extend_from_slice(b"ObjectDataGroup");
    list.extend_from_slice(&[2, 0, 35, 0, 10, 0, 255, 255, 20, 0]);
    objects::order(&mut Reader(&list), &mut b, &[0..1, 1..2, 2..4]).unwrap();
    let ids = b
        .template
        .elements
        .iter()
        .map(|e| e.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["element-3", "element-4", "element-1", "element-2"]);
    assert_eq!(b.template.groups["Group 1"].len(), 3);
}

#[test]
fn serial_prompt_rejects_changed_frequency_and_ambiguous_links() {
    let id = [42; 16];
    let mut control = id.to_vec();
    control.extend([0; 9]);
    control.extend(2u32.to_le_bytes());
    control.extend(1u32.to_le_bytes());
    sources::frequency(&control, id, 2).unwrap();
    assert!(sources::frequency(&control, id, 1).is_err());
    control.extend(id);
    assert!(sources::frequency(&control, id, 2).is_err());
}

#[test]
fn direct_count_read_only() {
    fn wide(bytes: &mut Vec<u8>, value: &str) {
        bytes.extend([255, 254, 255, value.len() as u8]);
        bytes.extend(value.encode_utf16().flat_map(u16::to_le_bytes));
    }
    let mut bytes = 13u16.to_le_bytes().to_vec();
    for name in [
        "OnFillList",
        "OnSerialize",
        "OnPrintEnd",
        "OnPrintStart",
        "OnScreenUpdate",
        "OnAutoSelectedEvent",
        "OnPrePrompt",
        "OnAutoSelectedExpression",
        "OnPrintCancel",
        "OnPostPrompt",
        "OnNewRecord",
        "Functions and Subs",
        "OnIdenticalCopies",
    ] {
        wide(&mut bytes, name);
        bytes.extend([5, 128]);
        wide(
            &mut bytes,
            match name {
                "OnFillList" => "Value = \"Value 1\" + vbCr + \"Value 2\"",
                "OnAutoSelectedEvent" | "OnPostPrompt" => {
                    "' total\r\nValue = Format.NumberSerializedLabels"
                }
                "OnAutoSelectedExpression" => "\"Sample Text\"",
                "OnPrintCancel" => "Call OnPrintEnd",
                _ => "",
            },
        );
        bytes.extend([255; 2]);
    }
    bytes.extend([255; 2]);
    wide(&mut bytes, "OnPostPrompt");
    wide(&mut bytes, "7");
    bytes.extend(2u32.to_le_bytes());
    bytes.extend([0; 5]);
    sources::serial_total(&mut Reader(&bytes), 0x8005).unwrap();
    let at = bytes.windows(6).position(|v| v == b"F\0o\0r\0").unwrap();
    bytes[at] = b'X';
    assert!(sources::serial_total(&mut Reader(&bytes), 0x8005).is_err());
}
