use formats::{Diagnostic, Imported, OutputFormat, Severity, compile};
use ir::{
    Content, DecimalCase, DecimalOp, Expr, Length, Position, Record, RevisionPackage, Template,
    Unit, Value,
};

fn rule(field: &str, op: DecimalOp, threshold: &str, yes: &str, no: &str) -> Expr {
    Expr::DecimalCases {
        field: field.into(),
        cases: vec![DecimalCase {
            op,
            threshold: threshold.into(),
            value: yes.into(),
        }],
        fallback: no.into(),
    }
}

fn design() -> Imported {
    let mut t = Template::from_json(br#"{
        "schema_version":1,"name":"Scale","stock":{"width":70,"height":40},
        "variables":{"a.score":{"kind":"text"},"b.offset":{"kind":"text"},"c.switch":{"kind":"text"}},
        "elements":[
          {"id":"grade","bounds":{"x":1,"y":2,"width":22,"height":7},
           "content":{"kind":"field","value":{"kind":"literal","value":""},"style":{"size":3}}},
          {"id":"mark","bounds":{"x":50,"y":2,"width":10,"height":8},
           "content":{"kind":"rectangle","style":{"fill":true,"stroke":0}}}
        ]
    }"#).unwrap();
    let Content::Field { value, .. } = &mut t.elements[0].content else {
        unreachable!()
    };
    *value = Expr::Concat(vec![
        Expr::Literal("G".into()),
        rule("a.score", DecimalOp::Lt, "0.10", "A", "B"),
    ]);
    t.elements[0].position = Some(Position {
        x: Some(rule("b.offset", DecimalOp::Ge, "-2.5", "10.5", "4")),
        y: Some(rule("a.score", DecimalOp::Le, "0.2", "3", "20")),
    });
    t.elements[1].show_when = Some(Expr::TextEquals {
        field: "c.switch".into(),
        value: "1".into(),
    });
    Imported {
        template: t,
        diagnostics: vec![Diagnostic {
            severity: Severity::Unsupported,
            code: "migration_external_merge".into(),
            location: "source".into(),
            message: "map fields".into(),
        }],
    }
}

fn mapped() -> Template {
    let mut map = std::collections::BTreeMap::from([
        ("a.score".into(), "score".into()),
        ("c.switch".into(), "switch".into()),
    ]);
    assert!(
        design()
            .map_fields(&map)
            .unwrap()
            .require_conversion(true)
            .is_err()
    );
    map.insert("b.offset".into(), "offset".into());
    let imported = design().map_fields(&map).unwrap();
    imported.require_conversion(true).unwrap();
    let package = RevisionPackage::new(&imported.template).unwrap();
    let reopened = package.verify().unwrap();
    assert_eq!(reopened, imported.template);
    reopened
}

fn row(score: &str, offset: &str, switch: &str) -> Record {
    Record::from([
        ("score".into(), Value::Text(score.into())),
        ("offset".into(), Value::Text(offset.into())),
        ("switch".into(), Value::Text(switch.into())),
    ])
}

#[test]
fn mapped_grade_position_and_switch_match_static_outputs_per_row() {
    let t = mapped();
    for (score, offset, switch, grade, x, y) in [
        ("0.09999999999999999999", "-2.501", "0", "GA", 4., 3.),
        ("0,100", "-2.50", "1", "GB", 10.5, 3.),
        ("0.20", "-2.6", "1", "GB", 4., 3.),
        ("0.20000000000000000001", "0", "0", "GB", 10.5, 20.),
    ] {
        let data = row(score, offset, switch);
        let mut reference = t.clone();
        let el = &mut reference.elements[0];
        el.position = None;
        el.bounds.x = Length::new(x, Unit::Mm).unwrap();
        el.bounds.y = Length::new(y, Unit::Mm).unwrap();
        let Content::Field { value, .. } = &mut el.content else {
            unreachable!()
        };
        *value = Expr::Literal(grade.into());
        if switch == "0" {
            reference.elements.pop();
        } else {
            reference.elements[1].show_when = None;
        }
        for format in [OutputFormat::Svg, OutputFormat::Zpl, OutputFormat::Png] {
            let output = |template: &Template| {
                compile(template, &data, format, Default::default())
                    .unwrap()
                    .bytes
            };
            assert_eq!(output(&t), output(&reference));
        }
    }
}

#[test]
fn invalid_inputs_and_unprintable_positions_fail_closed() {
    let mut t = mapped();
    let fails = |t: &Template, data: &Record| {
        compile(t, data, OutputFormat::Svg, Default::default()).is_err()
    };
    for data in [
        Record::new(),
        row("NaN", "1", "0"),
        row("0,1.2", "2", "0"),
        row("1", "", "0"),
        row("1", "1", "01"),
    ] {
        assert!(fails(&t, &data));
    }
    let mut data = row("1", "1", "1");
    data.remove("offset");
    assert!(fails(&t, &data));
    data.insert("offset".into(), Value::Decimal(1.));
    assert!(fails(&t, &data));
    for invalid in ["NaN", "100001"] {
        t.elements[0].position.as_mut().unwrap().y =
            Some(rule("score", DecimalOp::Gt, "1", "2", invalid));
        assert!(t.validate().is_err());
    }
    t.elements[0].position.as_mut().unwrap().y = Some(rule("score", DecimalOp::Gt, "1", "38", "3"));
    assert!(fails(&t, &row("2", "1", "1")));
    assert!(!fails(&t, &row("1", "1", "1")));
}

#[test]
fn ordered_cases_select_only_the_first_matching_layer() {
    let mut t = mapped();
    t.elements[1].show_when = Some(Expr::DecimalCases {
        field: "score".into(),
        cases: vec![
            DecimalCase {
                op: DecimalOp::Gt,
                threshold: "2".into(),
                value: "false".into(),
            },
            DecimalCase {
                op: DecimalOp::Gt,
                threshold: "1".into(),
                value: "true".into(),
            },
        ],
        fallback: "false".into(),
    });
    for (score, shown) in [("1", false), ("2", true), ("3", false)] {
        let out = compile(
            &t,
            &row(score, "1", "0"),
            OutputFormat::Svg,
            Default::default(),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out.bytes)
                .unwrap()
                .contains("data-vellum-id=\"mark\""),
            shown
        );
    }
}
