//! Single grade, two switch states. The original anchors are retained. The
//! replacement has tabular digits; cap each editable box at a measured run
//! that fits the blank space in *both* images, never shrink it to fit a row.
use super::*;
use ir::{DecimalOp, Filter, Template};

// Anchor (mils), point size and admitted run. These are layout constraints,
// not sample data, file names or a rule for other stock sizes.
const SLOTS: [(u16, u16, f64, &str); 4] = [
    (1710, 3150, 25., "0000"),
    (943, 3521, 14., "000"),
    (1762, 4037, 14., "000"),
    (576, 4035, 14., "000"),
];

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= 0.000002
}

pub(super) fn digits(obj: &Object, face: &Face) -> Option<&'static str> {
    if !face.replacement() || obj.anchor != 1 {
        return None;
    }
    SLOTS.iter().find_map(|&(x, y, pt, digits)| {
        (near(obj.x, f64::from(x) * MIL)
            && near(obj.y, f64::from(y) * MIL)
            && near(face.style.size.mm(), pt * 25.4 / 72.))
        .then_some(digits)
    })
}

// Keep the single-line format controls closed. In particular, do not infer
// auto fitting from a scale of 100%, or an adjustment from the editor box
// coordinates following the face. Adjustment and reverse ink are read by Face.
pub(super) fn known_settings(record: &[u8]) -> bool {
    let words = |bytes: &[u8], values: &[u32]| {
        bytes
            .chunks_exact(4)
            .eq(values.iter().map(|v| v.to_le_bytes()))
    };
    let face = &record[126..];
    words(&record[..24], &[0, 0, 0, 2000, 0, 500])
        && record[24] == 0
        && words(&record[25..33], &[750, 0])
        && record[33] == 0
        && words(&record[34..42], &[1, 0])
        && record[42..58] == [255; 16]
        && words(&record[58..78], &[1, 720, 0, 0, 0])
        && words(&record[78..98], &[500, 1000, 1000, 1, 1])
        && words(&record[98..126], &[0, 0, 0, 0, 0, 500, 0])
        && face[..4] == face[4..8]
        && face[8..20] == [0; 12]
        && face[27..32] == [0, 3, 2, 1, 34]
        && face[96..105] == [0; 9]
        && face[110..117] == [0; 7]
        && face[118..120] == [0; 2]
        && face[120] == u8::from(face[..4] != (-280i32).to_le_bytes())
        && words(&face[121..125], &[1])
        && face[129..134] == [0; 5]
        && face[134..138] == [255; 4]
        && face[138] == 0
        && face[143..151] == [0; 8]
        && face[151..153] == [255; 2]
        && face[153..161] == [0; 8]
        && face[169..] == [0; 12]
}

fn placed(arrow: &rules::Move, grade: &rules::Move, text: &Expr) -> bool {
    let Expr::DecimalCases {
        field,
        cases,
        fallback,
    } = text
    else {
        return false;
    };
    let Expr::DecimalCases {
        field: source,
        cases: bands,
        fallback: last,
    } = &arrow.y
    else {
        return false;
    };
    near(arrow.x, 47.1)
        && near(grade.x, 44.5)
        && arrow.offset == 0.
        && grade.offset == 0.
        && arrow.y == grade.y
        && field == source
        && cases.len() == 6
        && bands.len() == 6
        && fallback == "G"
        && last.parse::<f64>() == Ok(69.3)
        && cases
            .iter()
            .zip(bands)
            .zip(["A", "B", "C", "D", "E", "F"])
            .zip([44.6, 48.7, 52.8, 57., 61.1, 65.1])
            .all(|(((letter, band), expected), y)| {
                letter.op == DecimalOp::Lt
                    && band.op == letter.op
                    && letter.threshold == band.threshold
                    && letter.value == expected
                    && band.value.parse::<f64>() == Ok(y)
            })
}

// Project a conservative ink envelope to source pixels, with one extra
// pixel on every edge. JPEG white may contain small quantization errors.
fn clear(image: &Object, rect: [f64; 4]) -> bool {
    let [part] = image.parts.as_slice() else {
        return false;
    };
    let Content::RgbRaster {
        width: 709,
        height: 1417,
        rgb,
    } = &part.content
    else {
        return false;
    };
    let px = |x: f64| ((x - image.x) / part.width + 0.5) * 709.;
    let py = |y: f64| ((y - image.y) / part.height + 0.5) * 1417.;
    let [left, top, right, bottom] = rect;
    let x = px(left).floor() as usize;
    let y = py(top).floor() as usize;
    let end = px(right).ceil() as usize;
    let limit = py(bottom).ceil() as usize;
    x > 0
        && y > 0
        && end < 709
        && limit < 1417
        && (y - 1..=limit).all(|row| {
            rgb[(row * 709 + x - 1) * 3..(row * 709 + end + 1) * 3]
                .iter()
                .all(|&v| v >= 248)
        })
}

pub(in crate::btw::appliance) fn verified(
    template: &Template,
    objects: &Tree<u16, Object>,
    layers: &Tree<[u8; 16], Option<Expr>>,
    moves: &Map<rules::Move>,
) -> bool {
    let ordered: Vec<_> = objects.values().collect();
    let [on, off, arrow, a, b, c, d, grade] = ordered.as_slice() else {
        return false;
    };
    let visibility = |obj: &Object| layers.get(&obj.layer).and_then(Option::as_ref);
    let (
        Some(Expr::TextEquals { field, value }),
        Some(Expr::TextEquals {
            field: other,
            value: opposite,
        }),
    ) = (visibility(on), visibility(off))
    else {
        return false;
    };
    if field != other
        || value != "1"
        || opposite != "0"
        || !near(template.stock.width.mm(), 2362. * MIL)
        || !near(template.stock.height.mm(), 4724. * MIL)
        || ordered[2..].iter().any(|o| visibility(o).is_some())
        || ![(on, 1180.), (off, 1181.)].iter().all(|&(image, center)| {
            image.opaque_frame().is_some()
                && near(image.x, center * MIL)
                && near(image.y, 2362. * MIL)
                && near(image.parts[0].width, 2363. * MIL)
                && near(image.parts[0].height, 4723. * MIL)
                && clear(image, [38.99, 40.59, 55.21, 73.31])
        })
    {
        return false;
    }
    let ([shape], [caption], Some(am), Some(gm)) = (
        arrow.parts.as_slice(),
        grade.parts.as_slice(),
        moves.get(&arrow.name),
        moves.get(&grade.name),
    ) else {
        return false;
    };
    let Content::Vector { path, .. } = &shape.content else {
        return false;
    };
    let Content::ShapedText { value, style } = &caption.content else {
        return false;
    };
    if moves.len() != 2
        || arrow.anchor != 4
        || grade.anchor != 4
        || !near(shape.width, 638. * MIL)
        || !near(shape.height, 315. * MIL)
        || !matches!(path.get(1), Some(PathOp::Line { to }) if near(to.x.mm(), shape.width * 0.244408965))
        || caption.ink != Ink::White
        || !near(style.size.mm(), 15. * 25.4 / 72.)
        || !near(caption.height, style.size.mm() * 2500. / 2048.)
        || !near(caption.width, style.size.mm() * 1305. / 2048.)
        || !caption.replacement
        || !placed(am, gm, value)
    {
        return false;
    }
    [a, b, c, d]
        .into_iter()
        .zip(SLOTS)
        .all(|(obj, (x, y, pt, digits))| {
            let [part] = obj.parts.as_slice() else {
                return false;
            };
            let Content::ShapedText {
                value: Expr::Format { input, filters },
                style: numeric,
            } = &part.content
            else {
                return false;
            };
            // Independent outline metrics in the pinned face: all ten digits
            // advance 1038/2048 em; their ink spans [-15,1414] above baseline.
            let unit = numeric.size.mm() / 2048.;
            let half = part.width / 2.;
            let rect = [
                obj.x - half,
                obj.y + (1950. - 1414.) * unit,
                obj.x + half,
                obj.y + (1950. + 15.) * unit,
            ];
            obj.anchor == 1
                && near(obj.x, f64::from(x) * MIL)
                && near(obj.y, f64::from(y) * MIL)
                && part.ink == Ink::Black
                && part.replacement
                && numeric.font == style.font
                && near(numeric.size.mm(), pt * 25.4 / 72.)
                && near(part.width, digits.len() as f64 * 1038. * unit)
                && matches!(input.as_ref(), Expr::Field(_))
                && matches!(filters.as_slice(), [Filter::DutchFixed { places: 0 }])
                && clear(on, rect)
                && clear(off, rect)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grade_and_arrow_must_follow_the_same_bands() {
        let table = |values: [&str; 7]| Expr::DecimalCases {
            field: "reading".into(),
            cases: values[..6]
                .iter()
                .enumerate()
                .map(|(i, value)| ir::DecimalCase {
                    op: DecimalOp::Lt,
                    threshold: (i + 1).to_string(),
                    value: (*value).into(),
                })
                .collect(),
            fallback: values[6].into(),
        };
        let movement = |x| rules::Move {
            x,
            y: table(["44.6", "48.7", "52.8", "57", "61.1", "65.1", "69.3"]),
            offset: 0.,
        };
        let arrow = movement(47.1);
        let mut grade = movement(44.5);
        let text = table(["A", "B", "C", "D", "E", "F", "G"]);
        assert!(placed(&arrow, &grade, &text));
        grade.offset = 0.1;
        assert!(!placed(&arrow, &grade, &text));
        grade.offset = 0.;
        if let Expr::DecimalCases { cases, .. } = &mut grade.y {
            cases[3].threshold = "3.9".into();
        }
        assert!(!placed(&arrow, &grade, &text));
    }

    #[test]
    fn artwork_under_the_last_digit_prevents_clearance() {
        let mut picture = Object {
            name: "layer".into(),
            layer: [0; 16],
            x: 30.,
            y: 60.,
            anchor: 4,
            parts: vec![Part::new(
                Content::rgb_raster(709, 1417, vec![255; 709 * 1417 * 3]).unwrap(),
                60.,
                120.,
            )],
        };
        let slot = [34.5, 82., 52.4, 88.5];
        assert!(clear(&picture, slot));
        if let Content::RgbRaster { rgb, .. } = &mut picture.parts[0].content {
            rgb[(1000 * 709 + 615) * 3] = 0;
        }
        assert!(!clear(&picture, slot));
    }

    #[cfg(feature = "workstation")]
    #[test]
    fn explicit_bold_replacement_measures_slots_but_never_waives_adjustment() {
        use crate::{FontTarget, workstation};
        let id = workstation::carlito(700).unwrap();
        let bytes = workstation::resolve_substitute(&id).unwrap();
        let mut raw = [0; 155];
        raw[..4].copy_from_slice(&(-500i32).to_le_bytes());
        raw[20..24].copy_from_slice(&700u32.to_le_bytes());
        for (pair, c) in raw[32..96]
            .chunks_exact_mut(2)
            .zip("Calibri".encode_utf16())
        {
            pair.copy_from_slice(&c.to_le_bytes());
        }
        raw[105..109].copy_from_slice(&1000u32.to_le_bytes());
        raw[109] = 1;
        raw[125] = 255;
        raw[139..143].copy_from_slice(&1000u32.to_le_bytes());
        let mapped = |substitute, raw: &[u8]| {
            let mut b = Builder::new(InputFormat::Btw, "Generated", 60., 120.).unwrap();
            let font = ir::EmbeddedFont::linked(id.clone(), substitute, bytes.clone()).unwrap();
            let fonts = FontMap::from([("Calibri Bold".into(), FontTarget::Embedded(font))]);
            let face = Face::read(Reader(raw), &mut b, "Reading", &fonts).unwrap();
            (face, b)
        };
        assert!(mapped(false, &raw).1.template.fonts.is_empty());
        let (face, b) = mapped(true, &raw);
        assert!(face.replacement());
        let m = face.measure("0000").unwrap();
        let Content::ShapedText { style, .. } = face.content(Expr::Field("reading".into())) else {
            panic!()
        };
        let frame = bounds(0., 0., m.width, m.height).unwrap();
        let render = |text| {
            crate::typography::layout(
                text,
                "Reading",
                frame,
                &style,
                &b.template.fonts,
                &mut Vec::new(),
                |_| Ok(()),
            )
        };
        assert!(render("1234").is_ok());
        assert!(render("10000").is_err());
        raw[105..109].copy_from_slice(&840u32.to_le_bytes());
        raw[109] = 0;
        let (_, blocked) = mapped(true, &raw);
        assert!(
            blocked
                .diagnostics
                .iter()
                .any(|d| d.code == DYNAMIC_LAYOUT && d.location == "Reading")
        );
    }
}
