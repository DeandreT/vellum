//! Generated reader records and geometric test marks, not production artwork.
use super::super::*;
use crate::{OutputFormat, SymbolMapping, compile, ingest::point};
use ir::{PathOp, Record, Template};

const FAMILY: &str = "Test marks";

fn mark(i: u8) -> SymbolMapping {
    SymbolMapping {
        object: format!("Mark {i}"),
        slot: u32::from(b'A' + i),
        meaning: format!("Test drawing {i}"),
        confirmed: true,
        path: vec![
            PathOp::Move {
                to: point(0., 0.).unwrap(),
            },
            PathOp::Line {
                to: point(1., 0.).unwrap(),
            },
            PathOp::Line {
                to: point(0.1 * f64::from(i), 1.).unwrap(),
            },
            PathOp::Close,
        ],
    }
}

fn marks(target: FontTarget, charset: u8, weight: u32) -> Result<Builder> {
    let fonts = FontMap::from([(FAMILY.into(), target)]);
    let mut mappings = symbols::Mappings::new(&fonts)?;
    let mut b = Builder::new(InputFormat::Btw, "Marks", 80., 50.)?;
    let mut bytes = vec![0; 374];
    bytes[126..130].copy_from_slice(&(-240i32).to_le_bytes());
    bytes[146..150].copy_from_slice(&weight.to_le_bytes());
    bytes[153] = charset;
    for (i, byte) in FAMILY.bytes().enumerate() {
        bytes[158 + i * 2] = byte;
    }
    bytes.extend([255, 254, 255, 0]);
    bytes.extend(crate::btw::objects::GUID);
    bytes.extend([255, 255, 0, 0, 0, 0, 255, 255, 255, 255]);
    for i in 0..7 {
        text(
            &mut Reader(&bytes),
            &mut b,
            &mut mappings,
            &Position {
                name: format!("Mark {i}"),
                x: 5. + 10. * f64::from(i),
                y: 6.,
                anchor: 4,
                condition: None,
            },
            vec![Expr::Literal(char::from(b'A' + i).to_string())],
            false,
        )?;
    }
    mappings.finish()?;
    Ok(b)
}

#[test]
fn reviewed_marks_and_live_matrix() {
    let mut b = marks(
        FontTarget::Symbols((0..7).rev().map(mark).collect()),
        2,
        400,
    )
    .unwrap();
    assert_eq!(
        b.diagnostics
            .iter()
            .filter(|d| d.code == "btw_symbol_replaced")
            .count(),
        7
    );
    assert!(b.template.fonts.is_empty());
    for i in 0..7 {
        let e = &b.template.elements[i];
        let source = &b.template.font_uses[i];
        let expected = mark(i as u8);
        assert_eq!(source.requested, FAMILY);
        assert_eq!(source.object, e.name);
        assert_eq!(source.symbol_slot, Some(expected.slot));
        assert_eq!(source.meaning, Some(expected.meaning));
        assert!(source.specialized && !source.monospace && source.digest.is_none());
        assert!(
            (e.bounds.x.mm() + e.bounds.width.mm() / 2. - (5. + 10. * i as f64)).abs() < 0.000002
        );
        assert!((e.bounds.y.mm() + e.bounds.height.mm() / 2. - 6.).abs() < 0.000002);
        let Content::Vector { path, .. } = &e.content else {
            panic!()
        };
        let PathOp::Line { to } = &path[2] else {
            panic!()
        };
        assert!((to.x.mm() - e.bounds.width.mm() * 0.1 * i as f64).abs() < 0.000002);
    }
    b.template.variables.insert(
        "item".into(),
        Variable {
            kind: ValueType::Text,
            default: Some(Value::Text("ABC".into())),
        },
    );
    let mut options = vec![0; 3302];
    options[..4].copy_from_slice(&2500i32.to_le_bytes());
    options[6..10].copy_from_slice(&600i32.to_le_bytes());
    options[14..20].copy_from_slice(&[2, 0, 0, 0, 1, 0]);
    options[24..28].copy_from_slice(&1500i32.to_le_bytes());
    options[1544..1548].copy_from_slice(&(-240i32).to_le_bytes());
    options[3258..3267].copy_from_slice(&[255, 255, 1, 0, 1, 0, 0, 0, 1]);
    options[3279] = 26;
    options[3300..].fill(255);
    matrix(
        &mut Reader(&options),
        &mut b,
        Position {
            name: "Code".into(),
            x: 20.,
            y: 24.,
            anchor: 4,
            condition: None,
        },
        vec![
            Expr::Literal("A123".into()),
            Expr::Field("item".into()),
            Expr::Literal("1".into()),
        ],
        false,
    )
    .unwrap();
    let imported = b.finish();
    imported.require_resolved().unwrap();
    let mut t = imported.template;
    t.elements[0].content.translate_vertices(0.9, 0.9).unwrap();
    let reopened = Template::from_json(&t.canonical_json().unwrap()).unwrap();
    assert_eq!(reopened, t);
    let record = |s: &str| Record::from([("item".into(), Value::Text(s.into()))]);
    let a = record("ABC");
    let z = record("XYZ");
    for (input, expected) in [(&a, "+A123ABC15"), (&z, "+A123XYZ1V")] {
        let live = expr::Bindings::new(&reopened.variables, input).unwrap();
        for e in &reopened.elements[7..] {
            assert_eq!(
                live.evaluate(e.content.expression().unwrap()).unwrap(),
                expected
            );
        }
    }
    for format in [OutputFormat::Svg, OutputFormat::Png, OutputFormat::Zpl] {
        let output = |r| compile(&reopened, r, format, Default::default()).map(|c| c.bytes);
        assert_ne!(output(&a).unwrap(), output(&z).unwrap());
        assert!(output(&record("bad")).is_err());
    }
}

#[test]
fn unresolved_or_wrong_marks_stay_blocked() {
    let entries = || (0..7).map(mark).collect::<Vec<_>>();
    for target in [
        FontTarget::Monospace,
        FontTarget::Symbols(vec![mark(0)]),
        FontTarget::Embedded(ir::EmbeddedFont::new(FAMILY.into(), vec![1]).unwrap()),
    ] {
        let draft = marks(target, 2, 400).unwrap().finish();
        assert!(draft.require_resolved().is_err());
        assert_eq!(draft.template.font_uses[6].symbol_slot, Some(71));
        assert!(draft.template.font_uses[6].meaning.is_none());
    }
    for (charset, weight) in [(0, 400), (2, 700)] {
        assert!(marks(FontTarget::Symbols(entries()), charset, weight).is_err());
    }
    for change in [
        (|m: &mut SymbolMapping| m.confirmed = false) as fn(&mut SymbolMapping),
        |m| m.slot += 1,
        |m| m.object.push('!'),
        |m| m.meaning.clear(),
    ] {
        let mut mappings = entries();
        change(&mut mappings[6]);
        assert!(marks(FontTarget::Symbols(mappings), 2, 400).is_err());
    }
    let mut duplicate = entries();
    duplicate.push(mark(0));
    assert!(marks(FontTarget::Symbols(duplicate), 2, 400).is_err());
    assert_eq!(symbols::literal_slot(2, &Expr::Field("A".into())), None);
    assert_eq!(symbols::literal_slot(2, &Expr::Literal("AB".into())), None);
    assert_eq!(
        symbols::literal_slot(2, &Expr::Literal("\u{f041}".into())),
        Some(0xf041)
    );
}

#[test]
fn unsafe_or_empty_drawings_fail() {
    let mut entry = mark(0);
    let line = PathOp::Line {
        to: point(1., 0.).unwrap(),
    };
    let start = entry.path[0].clone();
    for path in [
        vec![],
        vec![line.clone(); 4097],
        entry.path[..3].to_vec(),
        vec![start.clone(), line.clone(), line.clone(), PathOp::Close],
        vec![
            start.clone(),
            line.clone(),
            PathOp::Line {
                to: point(-0.1, 1.).unwrap(),
            },
            PathOp::Close,
        ],
        vec![
            start,
            line,
            PathOp::Cubic {
                control1: point(1., 2.).unwrap(),
                control2: point(1., 1.).unwrap(),
                to: point(0., 1.).unwrap(),
            },
            PathOp::Close,
        ],
    ] {
        entry.path = path;
        assert!(symbols::artwork(&entry, 4.).is_err());
    }
    assert!(
        serde_json::from_str::<SymbolMapping>(
            r#"{"object":"mark","meaning":"test","slot":65,"confirmed":true,"path":[],"svg":"x"}"#
        )
        .is_err()
    );
}
