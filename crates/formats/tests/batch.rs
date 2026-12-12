use formats::{BatchPages, compile_batch_pdf};
use ir::{Content, Expr, Length, Record, Template, TextStyle, Unit, Value, ValueType, Variable};
use lopdf::Document;

fn label(name: &str, expression: Expr) -> Template {
    let sample =
        Template::from_json(include_bytes!("../../../examples/bin-location.vellum")).unwrap();
    let mut template = Template::new(name, sample.stock);
    let mut element = sample.elements[0].clone();
    element.content = Content::Field {
        value: expression,
        style: TextStyle {
            size: Length::new(3.0, Unit::Mm).unwrap(),
            align: Default::default(),
            bold: false,
        },
    };
    template.elements.push(element);
    template
}

fn face(name: &str) -> Template {
    let mut template = label(name, Expr::Field(name.into()));
    template.variables.insert(
        name.into(),
        Variable {
            kind: ValueType::Text,
            default: None,
        },
    );
    template
}

#[test]
fn batch_pdf_pairs_front_and_back_after_a_leading_separator() {
    let front = face("front");
    let back = face("back");
    let separator = label("separator", Expr::Literal("SEPARATOR".into()));
    let records = [1, 2].map(|index| {
        Record::from([
            ("front".into(), Value::Text(format!("F{index:03}"))),
            ("back".into(), Value::Text(format!("B{index:03}"))),
        ])
    });
    let artifact = compile_batch_pdf(
        &front,
        &records,
        BatchPages {
            back: Some(&back),
            separator: Some(&separator),
        },
    )
    .unwrap();
    let pdf = Document::load_mem(&artifact.bytes).unwrap();
    assert_eq!(pdf.get_pages().len(), 6);
    for (index, text) in ["SEPARATOR", "", "F001", "B001", "F002", "B002"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(pdf.extract_text(&[index as u32 + 1]).unwrap().trim(), text);
    }

    let mut other = back;
    other.stock.height = Length::new(48.0, Unit::Mm).unwrap();
    let Err(error) = compile_batch_pdf(
        &front,
        &records,
        BatchPages {
            back: Some(&other),
            separator: None,
        },
    ) else {
        panic!("different stock cannot form a front/back pair");
    };
    assert!(error.to_string().contains("same oriented stock dimensions"));
}
