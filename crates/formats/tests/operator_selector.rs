use formats::{OutputFormat, compile};
use ir::{Record, Template, Value};

#[test]
fn form_only_required_text_must_be_supplied_before_printing() {
    let mut template = Template::from_json(
        br#"{
        "schema_version":1,"name":"Selector","stock":{"width":60,"height":30},
        "variables":{"tag":{"kind":"text"}},
        "operator_form":{"title":"Routing","fields":[{"variable":"tag","label":"Tag"}]},
        "elements":[{"id":"heading","bounds":{"x":1,"y":1,"width":40,"height":10},
            "content":{"kind":"text","text":"Ready","style":{"size":3}}}]
    }"#,
    )
    .unwrap();
    let render =
        |t: &Template, data: &Record| compile(t, data, OutputFormat::Zpl, Default::default());
    let mut data = Record::new();
    assert!(render(&template, &data).is_err());
    for text in ["", " \t"] {
        data.insert("tag".into(), Value::Text(text.into()));
        assert!(render(&template, &data).is_err());
    }
    data.insert("tag".into(), Value::Text("A".into()));
    render(&template, &data).unwrap();
    template.variables.get_mut("tag").unwrap().default = Some(Value::Text(String::new()));
    render(&template, &Record::new()).unwrap();
    template.operator_form = None;
    template.variables.get_mut("tag").unwrap().default = None;
    render(&template, &Record::new()).unwrap();
}
