use expr::Bindings;
use ir::{Expr, Filter, Record, RevisionPackage, Schema, Template, Value};

fn fixed(value: Expr, places: u8) -> Result<String, expr::BindingError> {
    Bindings::new(&Schema::new(), &Record::new())?.evaluate(&Expr::Format {
        input: Box::new(value),
        filters: vec![Filter::DutchFixed { places }],
    })
}

#[test]
fn only_zero_padding_or_exact_removal_is_allowed() {
    for (text, places, expected) in [
        ("0", 1, "0,0"),
        ("7.60", 1, "7,6"),
        ("12,000", 0, "12"),
        ("9007199254740993,70", 1, "9007199254740993,7"),
    ] {
        assert_eq!(fixed(Expr::Literal(text.into()), places).unwrap(), expected);
    }
    for (text, places) in [
        ("1.5", 0),
        ("2,01", 1),
        ("3.15", 1),
        ("4.70000000000000000001", 1),
        ("-1", 0),
        ("+1", 1),
        ("01", 1),
        ("00,0", 0),
        ("1 000", 0),
        ("1.000,0", 1),
        ("1,0,0", 1),
        ("", 0),
        (".5", 1),
        ("1.", 0),
        (" 1", 1),
        ("1e2", 0),
        ("1", 2),
    ] {
        assert!(
            fixed(Expr::Literal(text.into()), places).is_err(),
            "{text:?}"
        );
    }
    assert!(fixed(Expr::Integer(1), 0).is_err());
}

#[test]
fn reopened_field_changes_display_only() {
    let template = Template::from_json(
        br#"{
        "schema_version":1,"name":"Weight","stock":{"width":60,"height":30},
        "variables":{"mass":{"kind":"text"}},
        "elements":[{"id":"weight","bounds":{"x":1,"y":1,"width":40,"height":10},
            "content":{"kind":"field","style":{"size":3},"value":{"kind":"format","value":{
                "input":{"kind":"field","value":"mass"},
                "filters":[{"kind":"dutch_fixed","places":1}]
            }}}}]
    }"#,
    )
    .unwrap();
    let reopened = RevisionPackage::new(&template).unwrap().verify().unwrap();
    assert_eq!(reopened, template);
    let display = reopened.elements[0].content.expression().unwrap();
    for (input, expected) in [("8", "8,0"), ("8,200", "8,2"), ("8.30", "8,3")] {
        let row = Record::from([("mass".into(), Value::Text(input.into()))]);
        let bindings = Bindings::new(&reopened.variables, &row).unwrap();
        assert_eq!(bindings.evaluate(display).unwrap(), expected);
        assert_eq!(
            bindings.evaluate(&Expr::Field("mass".into())).unwrap(),
            input
        );
    }
}
