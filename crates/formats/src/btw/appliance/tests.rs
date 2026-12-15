use super::*;
use expr::Bindings;
use ir::{Record, Schema, Value};

fn fields() -> Map<String> {
    Map::from([("Reading".into(), "Old table.Amount".into())])
}

fn row(raw: &str) -> (Schema, Record) {
    let key = "Old table.Amount".to_owned();
    (
        Schema::from([(
            key.clone(),
            Variable {
                kind: ValueType::Text,
                default: None,
            },
        )]),
        Record::from([(key, Value::Text(raw.into()))]),
    )
}

const LETTER: &str = r#"n = Format.NamedSubStrings("Reading").Value
If n < 5.25 Then
Value = "first"
ElseIf n >= 5.25 Then
Value = "second"
End If"#;

#[test]
fn independent_record_edges_and_offsets() {
    let fields = fields();
    let grade = rules::text(LETTER, &fields).unwrap();
    let layout = r#"Set caption = Objects("Caption")
n = Format.NamedSubStrings("Reading").Value
caption.X = 15.2
offset = 1.25
Dim ypos
If n < 4.5 Then
ypos = 10
Else
ypos = 20
End If
caption.Y = ypos - offset"#;
    let moves = rules::placement(&layout.replace('\n', "\r"), &fields).unwrap();
    let position = &moves["Caption"];
    assert_eq!(position.x, 15.2);
    for (raw, expected, top) in [
        ("4.49", "first", 8.75),
        ("4,5", "first", 18.75),
        ("5.250", "second", 18.75),
    ] {
        let (schema, record) = row(raw);
        let bindings = Bindings::new(&schema, &record).unwrap();
        assert_eq!(bindings.evaluate(&grade).unwrap(), expected);
        let y = bindings
            .evaluate(&position.y)
            .unwrap()
            .parse::<f64>()
            .unwrap();
        assert_eq!(y - position.offset, top);
    }
    assert!(rules::placement(&layout.replace("caption.Y", "unknown.Y"), &fields).is_err());
}

#[test]
fn descending_interior_run_has_empty_outer_ranges() {
    let source = r#"n = Format.NamedSubStrings("Reading").Value
If n <= 9 And n > 6 Then
Value = "left"
ElseIf n <= 6 And n > 2 Then
Value = "right"
Else
Value = ""
End If"#;
    let expr = rules::text(source, &fields()).unwrap();
    for (raw, expected) in [("10", ""), ("9", "left"), ("6", "right"), ("2", "")] {
        let (schema, record) = row(raw);
        assert_eq!(
            Bindings::new(&schema, &record)
                .unwrap()
                .evaluate(&expr)
                .unwrap(),
            expected
        );
    }
    assert!(rules::text(&source.replace("<= 6", "<= 5"), &fields()).is_err());
}

#[test]
fn reject_incomplete_or_active_rules() {
    for bad in [
        LETTER.replace(">= 5.25", ">= 5.26"),
        LETTER.replace("Reading", "reading"),
        LETTER.replace("\"second\"", "Other()"),
        format!("{LETTER}\rCall Other"),
        LETTER.replace("End If", ""),
        LETTER.replace("5.25", "5e2"),
    ] {
        assert!(rules::text(&bad, &fields()).is_err());
    }
    assert!(rules::inactive("' ignored\r\n  ' comment"));
    assert!(!rules::inactive("' ignored\rCall Other"));
    assert!(!rules::editor_only(
        "OnPrintEnd",
        "Value = \"x\"\rCall Other"
    ));
    assert!(!rules::cancel("Call OnPrintJobEnd: Call Other"));
}

#[test]
fn switch_keeps_exact_qualified_reference() {
    let on = data::switch("[Reading] = '1'", &fields()).unwrap();
    let off = data::switch("[Reading] = '0'", &fields()).unwrap();
    for (raw, state) in [("0", false), ("1", true)] {
        let (schema, record) = row(raw);
        let b = Bindings::new(&schema, &record).unwrap();
        assert_eq!(b.evaluate_boolean(&on).unwrap(), state);
        assert_eq!(b.evaluate_boolean(&off).unwrap(), !state);
    }
    let (schema, record) = row("01");
    assert!(
        Bindings::new(&schema, &record)
            .unwrap()
            .evaluate_boolean(&on)
            .is_err()
    );
    assert!(data::switch("[Amount] = '1'", &fields()).is_err());
    assert!(data::switch("[Reading] = '1' Or True", &fields()).is_err());
}

#[test]
fn nested_group_is_bounded_by_object_count() {
    let mut bytes = vec![2, 0, 9, 0, 255, 255, 0, 0, 15, 0];
    bytes.extend(b"ObjectDataGroup");
    bytes.extend([2, 0, 3, 0, 7, 0, 255, 255]);
    bytes.extend([255; 6]);
    bytes.extend([0; 26]);
    assert_eq!(
        order(&mut Reader(&bytes), 3).unwrap(),
        (vec![9, 3, 7], vec![vec![3, 7]])
    );
    assert!(order(&mut Reader(&bytes), 2).is_err());
    assert!(order(&mut Reader(&bytes[..bytes.len() - 1]), 3).is_err());
}
