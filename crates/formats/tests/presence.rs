use formats::{Imported, OutputFormat, compile};
use ir::{Content, Expr, Filter, Record, Template, Value};

fn label() -> Template {
    Template::from_json(
        br#"{
        "schema_version":1, "name":"Optional code", "stock":{"width":90,"height":28},
        "variables":{
            "serial":{"kind":"text","default":{"type":"text","value":""}},
            "item":{"kind":"text"}, "date":{"kind":"text"},
            "flag":{"kind":"boolean","default":{"type":"boolean","value":false}}
        },
        "elements":[{
            "id":"code","bounds":{"x":2,"y":2,"width":85,"height":24},
            "show_when":{"kind":"present","value":"serial"},
            "content":{"kind":"barcode","value":{"kind":"gs1","value":[
                {"ai":"01","input":{"kind":"field","value":"item"}},
                {"ai":"17","input":{"kind":"field","value":"date"}},
                {"ai":"21","input":{"kind":"field","value":"serial"}}
            ]},"style":{"symbology":"gs1_data_matrix","module":0.48,"human_readable":true}}
        }]
    }"#,
    )
    .unwrap()
}

fn record() -> Record {
    Record::from([
        ("item".into(), Value::Text("00012345600012".into())),
        ("date".into(), Value::Text("280229".into())),
    ])
}

fn render(t: &Template, data: &Record) -> Result<Vec<u8>, formats::FormatError> {
    compile(t, data, OutputFormat::Svg, Default::default()).map(|out| out.bytes)
}

#[test]
fn optional_symbol_and_caption_follow_text_presence() {
    let t = Template::from_json(&label().canonical_json().unwrap()).unwrap();
    let mut data = record();
    for format in [OutputFormat::Svg, OutputFormat::Zpl] {
        let output = |template: &Template, data: &Record| {
            compile(template, data, format, Default::default())
                .unwrap()
                .bytes
        };
        let mut reference = t.clone();
        reference.elements.clear();
        data.remove("serial");
        assert_eq!(output(&t, &data), output(&reference, &data));
        data.insert("serial".into(), Value::Text(String::new()));
        assert_eq!(output(&t, &data), output(&reference, &data));
        data.insert("serial".into(), Value::Text("0007".into()));
        assert_ne!(output(&t, &data), output(&reference, &data));
        reference = t.clone();
        reference.elements[0].show_when = None;
        assert_eq!(output(&t, &data), output(&reference, &data));
    }
    let mapped = Imported {
        template: t,
        diagnostics: vec![],
    }
    .map_fields(&[("serial".into(), "unit".into())].into())
    .unwrap()
    .template;
    assert_eq!(
        mapped.elements[0].show_when,
        Some(Expr::Present("unit".into()))
    );
    data.remove("serial");
    render(&mapped, &data).unwrap();
}

#[test]
fn separately_placed_gs1_caption_tracks_the_symbol() {
    let mut t = label();
    let Content::Barcode { style, .. } = &mut t.elements[0].content else {
        unreachable!()
    };
    style.human_readable = false;
    let mut caption = t.elements[0].clone();
    caption.id = "caption".into();
    caption.content = Content::Field {
        value: caption.content.expression().unwrap().clone(),
        style: serde_json::from_str(r#"{"size":2}"#).unwrap(),
    };
    t.elements.push(caption);
    let mut data = record();
    let mut blank = t.clone();
    blank.elements.clear();
    assert_eq!(render(&t, &data).unwrap(), render(&blank, &data).unwrap());
    data.insert("serial".into(), Value::Text("ABC".into()));
    let svg = String::from_utf8(render(&t, &data).unwrap()).unwrap();
    assert!(svg.contains("data-vellum-id=\"caption\"") && svg.contains("(21)ABC"));
}

#[test]
fn hidden_design_and_visible_gs1_still_fail_closed() {
    let mut t = label();
    for (key, value) in [
        ("item", "00012345600013"),
        ("date", "270229"),
        ("serial", " "),
    ] {
        let mut data = record();
        data.insert("serial".into(), Value::Text("A".into()));
        data.insert(key.into(), Value::Text(value.into()));
        assert!(render(&t, &data).is_err());
        data.remove("serial");
        render(&t, &data).unwrap();
    }
    assert!(render(&t, &Record::new()).is_err());
    for field in ["flag", "unknown"] {
        t.elements[0].show_when = Some(Expr::Present(field.into()));
        assert!(t.validate().is_err());
    }
    t.elements[0].show_when = Some(Expr::Field("flag".into()));
    assert!(render(&t, &record()).is_err());
    t.elements[0].show_when = Some(Expr::Present("serial".into()));
    let fields = |t: &mut Template| {
        let Content::Barcode {
            value: Expr::Gs1(fields),
            ..
        } = &mut t.elements[0].content
        else {
            unreachable!()
        };
        fields[0].input = Expr::Format {
            input: Box::new(Expr::Literal("0001234560001".into())),
            filters: vec![Filter::Gs1CheckDigit],
        };
    };
    fields(&mut t);
    render(&t, &record()).unwrap();
    let mut visible = record();
    visible.insert("serial".into(), Value::Text("A".into()));
    render(&t, &visible).unwrap();
    for invalid in [
        Expr::Field("unknown".into()),
        Expr::Format {
            input: Box::new(Expr::Literal("bad".into())),
            filters: vec![Filter::Gs1CheckDigit],
        },
    ] {
        let Content::Barcode {
            value: Expr::Gs1(fields),
            ..
        } = &mut t.elements[0].content
        else {
            unreachable!()
        };
        fields[0].input = invalid;
        assert!(render(&t, &record()).is_err());
    }
    fields(&mut t);
    let Content::Barcode {
        value: Expr::Gs1(fields),
        ..
    } = &mut t.elements[0].content
    else {
        unreachable!()
    };
    fields[1].ai = "01".into();
    assert!(render(&t, &record()).is_err());
}
