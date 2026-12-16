use super::*;
use crate::{
    FontTarget,
    ingest::{bounds, mm, text_style, text_width},
    migration::REQUIRED_FONT,
};
use ir::{AiField, BarcodeStyle, Content, Filter, Symbology};
use std::collections::BTreeSet;

mod symbols;

struct Position {
    name: String,
    x: f64,
    y: f64,
    anchor: u8,
    condition: Option<String>,
}

impl Position {
    fn read(r: &mut Reader<'_>, b: &Builder) -> Result<Self> {
        let (mut x, mut y) = (r.mils()?, r.mils()?);
        let (w, h) = b.template.stock.page_size();
        match (r.dword()?, r.dword()?) {
            (0, 0) => (),
            (1, 1) => {
                x += w.mm() / 2.;
                y += h.mm() / 2.;
            }
            _ => return Err(invalid()),
        }
        require(r.dword()? == 0)?;
        r.string()?;
        require(r.string()?.is_empty() && r.byte()? == 1 && r.string()?.is_empty())?;
        let condition = match (r.dword()?, r.string()?) {
            (0, s) if s.is_empty() => None,
            (2, s) => Some(
                s.strip_prefix('[')
                    .and_then(|s| s.strip_suffix("] Is Not Null"))
                    .ok_or_else(invalid)?
                    .to_owned(),
            ),
            _ => return Err(invalid()),
        };
        r.expect(&[0, 1])?;
        let anchor = r.byte()?;
        require(anchor <= 8)?;
        r.take(21)?;
        let name = r.string()?;
        r.expect(super::super::objects::GUID)?;
        r.expect(&[255; 2])?;
        Ok(Self {
            name,
            x,
            y,
            anchor,
            condition,
        })
    }

    fn add(&self, b: &mut Builder, w: f64, h: f64, content: Content) -> Result<()> {
        let x = self.x - f64::from(self.anchor % 3) * w / 2.;
        let y = self.y - f64::from(self.anchor / 3) * h / 2.;
        let e = b.push(bounds(x, y, w, h)?, content);
        e.name.clone_from(&self.name);
        e.show_when = self.condition.clone().map(Expr::Present);
        Ok(())
    }
}

fn box_options(r: &mut Reader<'_>) -> Result<Option<f64>> {
    r.string()?;
    r.expect(super::super::objects::GUID)?;
    r.expect(&[255; 2])?;
    let visible = r.dword()?;
    require(visible <= 1)?;
    let frame = if visible == 1 {
        for _ in 0..4 {
            require(r.dword()? == 1)?;
        }
        require(r.dword()? == 0)?;
        let stroke = r.mils()?;
        require(stroke > 0.)?;
        r.take(63)?;
        Some(stroke)
    } else {
        None
    };
    r.expect(&[255; 4])?;
    Ok(frame)
}

fn text(
    r: &mut Reader<'_>,
    b: &mut Builder,
    mappings: &mut symbols::Mappings<'_>,
    pos: &Position,
    mut parts: Vec<Expr>,
    job_numbering: bool,
) -> Result<()> {
    let wrap = r.dword()?;
    require(wrap <= 1)?;
    r.take(8)?;
    let width = r.mils()?;
    r.take(110)?;
    let size = -f64::from(r.dword()? as i32) * 25.4 / 1440.;
    require(size > 0.)?;
    r.take(16)?;
    let weight = r.dword()?;
    r.expect(&[0; 3])?;
    let charset = r.byte()?;
    r.take(4)?;
    let face = super::super::utf16(r.take(64)?)?;
    let family = face.split('\0').next().ok_or_else(invalid)?;
    require(!family.trim().is_empty())?;
    r.take(152)?;
    let frame = box_options(r)?;
    let value = if parts.len() == 1 {
        parts.pop().ok_or_else(invalid)?
    } else {
        Expr::Concat(parts)
    };
    let sample = measure(&value, b);
    let symbol =
        charset == 2 || family.contains(": Medical Devices") || family.contains(": Packaging");
    let lines = sample.split('\n').count() as f64;
    let mut size = size;
    let mut w = text_width(&sample, size);
    if symbol {
        w = size;
    } else if wrap == 1 && width > 0. && w > width {
        size *= width / w;
        w = width;
    }
    // Reserve the full four-digit range around the actual source anchor.
    // Align each resolved string inside that frame, not the placeholder.
    let align = if job_numbering {
        let right = b.template.stock.page_size().0.mm() - pos.x;
        let (align, available) = match pos.anchor % 3 {
            0 => (ir::Align::Left, right),
            1 => (ir::Align::Center, 2. * pos.x.min(right)),
            _ => (ir::Align::Right, pos.x),
        };
        if available <= 0. {
            return Err(super::super::unsupported(
                &pos.name,
                "Move the numbering anchor inside the stock.",
            ));
        }
        if w > available {
            size *= available / w;
            w = available;
            b.warn("btw_number_fit", &pos.name, "Reduced the numbering size to keep four-digit values on the stock. Review legibility.");
        }
        align
    } else {
        ir::Align::Left
    };
    let weight = u16::try_from(weight).map_err(|_| invalid())?;
    let fonts = mappings.fonts;
    let slot = symbols::literal_slot(charset, &value);
    let replacement = if symbol && weight == 400 {
        mappings.replacement(family, &pos.name, slot, size)?
    } else {
        None
    };
    let key = super::super::face_key(fonts, family, !symbol && weight == 700);
    let target = fonts.get(key).filter(|target| match target {
        FontTarget::Embedded(font) if symbol => {
            charset == 2
                && weight == 400
                && matches!(&value, Expr::Literal(_))
                && symbols::original(font, family, &sample)
        }
        FontTarget::Symbols(_) => replacement.is_some(),
        FontTarget::Monospace => !symbol,
        FontTarget::Embedded(_) => true,
        _ => false, // unresolved links
    });
    b.font_use(&pos.name, family, weight, false, target, symbol);
    if let Some(slot) = slot {
        b.symbol_use(slot, replacement.as_ref().map(|(meaning, _)| *meaning));
    }
    let content = if let Some((meaning, artwork)) = replacement {
        b.warn(
            "btw_symbol_replaced",
            &pos.name,
            format!("Replaced {family:?} slot U+{:04X} with user-confirmed vector artwork {meaning:?}. Review the mark and placement; this is not the original glyph.", slot.ok_or_else(invalid)?),
        );
        artwork
    } else {
        match target {
            Some(FontTarget::Embedded(_)) => {
                let font = super::super::embedded_font(b, fonts, key)?;
                Content::ShapedText {
                    value,
                    style: ir::TypographyStyle {
                        size: mm(size)?,
                        align,
                        direction: ir::TextDirection::Auto,
                        overflow: ir::TextOverflow::Shrink,
                        font,
                        fallback: vec![],
                    },
                }
            }
            target => {
                if symbol || !matches!(target, Some(FontTarget::Monospace)) {
                    let mapping = if let (Some(slot), 400) = (slot, weight) {
                        format!(
                            "the original regular Windows symbol face with matching family and glyph outlines or explicitly confirm artwork for slot U+{slot:04X} ({slot})"
                        )
                    } else if symbol {
                        "the original regular Windows symbol face with matching family and glyph outlines".into()
                    } else {
                        "an embedded face or monospace".into()
                    };
                    b.migration_blocker(
                        REQUIRED_FONT,
                        &pos.name,
                        format!("Map {family:?} to {mapping}."),
                    );
                } else {
                    b.warn(
                        "migration_font_mapped",
                        &pos.name,
                        format!("Mapped {family:?} to monospace. Review line breaks and spacing."),
                    );
                }
                let mut style = text_style(size)?;
                style.align = align;
                style.bold = weight >= 700;
                match value {
                    Expr::Literal(text) => Content::Text { text, style },
                    value => Content::Field { value, style },
                }
            }
        }
    };
    let height = lines * size * 1.2;
    pos.add(b, w, height, content)?;
    if let Some(stroke) = frame {
        pos.add(
            b,
            w,
            height,
            Content::Rectangle {
                style: ir::ShapeStyle {
                    fill: false,
                    stroke: mm(stroke)?,
                },
            },
        )?;
        b.template
            .elements
            .last_mut()
            .ok_or_else(invalid)?
            .name
            .push_str(" frame");
    }
    Ok(())
}

// SYMBOL_CHARSET stores character slots, not Unicode pictogram identities.
// Check the actual font metadata, not the user-supplied mapping key. Follow
// the shaper's Windows symbol cmap lookup, including low-byte aliases.
fn symbol_face(bytes: &[u8], family: &str, sample: &str) -> bool {
    use ttf_parser::{Face, PlatformId, name_id};
    let Ok(face) = Face::parse(bytes, 0) else {
        return false;
    };
    if face.tables().os2.is_none()
        || !face.is_regular()
        || face.is_bold()
        || face.is_italic()
        || face.weight().to_number() != 400
        || !face.names().into_iter().any(|n| {
            matches!(n.name_id, name_id::FAMILY | name_id::TYPOGRAPHIC_FAMILY)
                && n.to_string().as_deref() == Some(family)
        })
    {
        return false;
    }
    let Some(map) = face.tables().cmap.and_then(|cmap| {
        cmap.subtables
            .into_iter()
            .find(|s| s.platform_id == PlatformId::Windows && s.encoding_id == 0)
    }) else {
        return false;
    };
    !sample.is_empty()
        && sample.chars().all(|ch| {
            let slot = u32::from(ch);
            let glyph = map.glyph_index(slot).or_else(|| {
                if slot <= 0xff {
                    map.glyph_index(0xf000 + slot)
                } else {
                    None
                }
            });
            glyph
                .filter(|id| id.0 != 0)
                .and_then(|id| face.glyph_bounding_box(id))
                .is_some_and(|bbox| bbox.x_min < bbox.x_max && bbox.y_min < bbox.y_max)
        })
}

fn measure(expr: &Expr, b: &Builder) -> String {
    match expr {
        Expr::Literal(s) => s.clone(),
        Expr::Concat(parts) => parts.iter().map(|e| measure(e, b)).collect(),
        Expr::Field(key) => match b
            .template
            .variables
            .get(key)
            .and_then(|v| v.default.as_ref())
        {
            Some(Value::Text(s)) => s.clone(),
            _ => "0000".into(),
        },
        _ => "0000-00-00".into(),
    }
}

fn picture(r: &mut Reader<'_>, b: &mut Builder, pos: &Position) -> Result<()> {
    r.take(69)?;
    r.string()?; // saved path, never opened
    require(r.string()? == "jpg")?;
    r.take(32)?;
    let (h, w) = (r.mils()?, r.mils()?);
    r.take(13)?;
    if r.0.starts_with(&[255; 2]) {
        require(r.class()? == b"ImageHandle" && r.class()? == b"ImageHandleRef")?;
    } else {
        require(r.word()? == 0x80c5 && r.word()? == 0x80c7)?;
    }
    require(r.dword()? == 1 && r.byte()? == 0)?;
    r.string()?;
    require(r.string()? == "jpg")?;
    let image = super::super::jpeg(r.blob()?, b, &pos.name)?;
    r.take(109)?;
    require(box_options(r)?.is_none())?;
    pos.add(b, w, h, image)
}

pub(super) fn gs1(parts: &[Expr], condition: &str) -> Result<Expr> {
    let [
        Expr::Literal(ai),
        Expr::Literal(gtin),
        Expr::Literal(ai_serial),
        Expr::Field(serial),
    ] = parts
    else {
        return Err(invalid());
    };
    require(
        ai == "01"
            && gtin.len() == 13
            && gtin.bytes().all(|x| x.is_ascii_digit())
            && ai_serial == "21"
            && serial == condition,
    )?;
    Ok(Expr::Gs1(vec![
        AiField {
            ai: ai.clone(),
            input: Expr::Format {
                input: Box::new(Expr::Literal(gtin.clone())),
                filters: vec![Filter::Gs1CheckDigit],
            },
        },
        AiField {
            ai: ai_serial.clone(),
            input: Expr::Field(serial.clone()),
        },
    ]))
}

// This generation saves the module pitch (hundredths of a mil) and ink
// height (mils), not a row/column pair. Reject ambiguous or invalid sides.
pub(super) fn square_grid(r: &mut Reader<'_>) -> Result<(f64, u16)> {
    let pitch = r.dword()? as i32;
    require(pitch > 0 && r.word()? == 0)?;
    let height = i64::from(r.dword()? as i32) * 100;
    let step = i64::from(pitch);
    require(height > 0 && (height % step) * 2 != step)?;
    let side = u16::try_from((height + step / 2) / step).map_err(|_| invalid())?;
    require(Symbology::valid_square_grid(side))?;
    Ok((f64::from(pitch) * MIL / 100., side))
}

fn matrix(
    r: &mut Reader<'_>,
    b: &mut Builder,
    mut pos: Position,
    mut parts: Vec<Expr>,
    is_gs1: bool,
) -> Result<()> {
    let (module, side) = square_grid(r)?;
    let modules = f64::from(side);
    r.take(4)?;
    let mode = r.dword()?;
    require(r.byte()? == 1 && r.byte()? == u8::from(is_gs1))?;
    let (caption_x, caption_y) = (r.mils()?, r.mils()?);
    r.take(1516)?;
    let size = -f64::from(r.dword()? as i32) * 25.4 / 1440.;
    require(size > 0.)?;
    r.take(1710)?;
    r.expect(&[255, 255, 1, 0, 1, 0, 0, 0])?;
    let check = r.byte()?;
    r.take(12)?;
    require(r.word()? == 26 && r.word()? == 0 && r.byte()? == u8::from(is_gs1))?;
    r.take(16)?;
    r.expect(&[255; 2])?;
    let (symbology, value, caption_chars) = if is_gs1 {
        require(mode == 3 && check == 0 && pos.anchor == 0)?;
        let key = pos.condition.as_deref().ok_or_else(invalid)?;
        let expr = gs1(&parts, key)?;
        // Two parenthesized AIs, checked GTIN, and the saved serial's
        // display width. The saved serial itself is never a live default.
        let chars = 22 + measure(&parts[3], b).chars().count();
        b.template
            .variables
            .get_mut(key)
            .ok_or_else(invalid)?
            .default = Some(Value::Text(String::new()));
        sources::prompt(b, vec![(key, "Serial number (optional)")]);
        (Symbology::Gs1DataMatrixSquare(side), expr, chars)
    } else {
        require(mode == 2 && check == 1 && pos.anchor == 4 && pos.condition.is_none())?;
        parts.insert(0, Expr::Literal("+".into()));
        let input = Expr::Concat(parts);
        let chars = measure(&input, b).chars().count() + 1;
        let expr = Expr::Format {
            input: Box::new(input),
            filters: vec![Filter::Mod43CheckDigit],
        };
        (Symbology::DataMatrixSquare(side), expr, chars)
    };
    let extent = [203., 300., 600.].into_iter().fold(module, |w, dpi| {
        w.max((module * dpi / 25.4).round() * 25.4 / dpi)
    });
    let edge = extent * (modules + 2.);
    if pos.anchor == 4 {
        pos.x -= module * modules / 2.;
        pos.y -= module * modules / 2.;
        pos.anchor = 0;
    }
    pos.x -= module;
    pos.y -= module;
    pos.add(
        b,
        edge,
        edge,
        Content::Barcode {
            value: value.clone(),
            style: BarcodeStyle {
                symbology,
                module: mm(module)?,
                human_readable: false,
            },
        },
    )?;
    let w = b.template.stock.width.mm() - caption_x;
    // The saved caption may start immediately below the ink. Preserve the
    // symbol's origin and full quiet zone, plus one thermal dot for rounding.
    let below = is_gs1 || caption_y >= pos.y + edge / 2.;
    let clear_y = pos.y + edge + 25.4 / f64::from(ir::Dpi::THERMAL.get());
    let caption_y = if below && caption_y < clear_y {
        b.warn(
            "btw_caption_shift",
            &pos.name,
            format!(
                "Moved the caption down {:.2} mm to clear the symbol's bottom quiet zone. Check the fitted text size.",
                clear_y - caption_y
            ),
        );
        clear_y
    } else {
        caption_y
    };
    let height = b.template.stock.height.mm() - caption_y;
    require(w > 0. && height > 0.)?;
    let size = size
        .min(height / 1.2)
        .min(w / (0.62 * caption_chars as f64));
    let e = b.push(
        bounds(caption_x, caption_y, w, size * 1.2)?,
        Content::Field {
            value,
            style: text_style(size)?,
        },
    );
    e.name = format!("{} caption", pos.name);
    e.show_when = pos.condition.map(Expr::Present);
    b.warn(
        "btw_matrix",
        pos.name,
        format!("Fixed the symbol to the saved {side}×{side} square grid from its height and module pitch. Values that exceed its capacity will fail. Review caption spacing and quiet zones."),
    );
    Ok(())
}

#[test]
fn caption_clears_rounded_matrix_without_moving_ink() {
    let mut b = Builder::new(InputFormat::Btw, "Caption", 80., 20.).unwrap();
    b.template.variables.insert(
        "unit".into(),
        Variable {
            kind: ValueType::Text,
            default: Some(Value::Text("C5".into())),
        },
    );
    let mut options = vec![0; 3302];
    options[..4].copy_from_slice(&2500i32.to_le_bytes());
    options[6..10].copy_from_slice(&500i32.to_le_bytes());
    options[14..20].copy_from_slice(&[3, 0, 0, 0, 1, 1]);
    options[24..28].copy_from_slice(&700i32.to_le_bytes());
    options[1544..1548].copy_from_slice(&(-240i32).to_le_bytes());
    options[3258..3266].copy_from_slice(&[255, 255, 1, 0, 1, 0, 0, 0]);
    options[3279..3284].copy_from_slice(&[26, 0, 0, 0, 1]);
    options[3300..].fill(255);
    matrix(
        &mut Reader(&options),
        &mut b,
        Position {
            name: "Code".into(),
            x: 5.,
            y: 5.,
            anchor: 0,
            condition: Some("unit".into()),
        },
        vec![
            Expr::Literal("01".into()),
            Expr::Literal("0950600013435".into()),
            Expr::Literal("21".into()),
            Expr::Field("unit".into()),
        ],
        true,
    )
    .unwrap();
    let code = b.template.elements[0].bounds;
    let caption = b.template.elements[1].bounds;
    assert_eq!(code.y, mm(5. - 0.635).unwrap());
    assert!(caption.y.mm() >= code.y.mm() + code.height.mm());
    assert!(caption.y.mm() + caption.height.mm() <= 20.000001);
    for dpi in [203, 300, 600] {
        let dpi = ir::Dpi::try_from(dpi).unwrap();
        assert!(caption.y.dots(dpi) >= code.y.dots(dpi) + 22 * mm(0.635).unwrap().dots(dpi));
    }
    assert!(b.diagnostics.iter().any(|d| d.code == "btw_caption_shift"));
}

pub(super) fn read(
    r: &mut Reader<'_>,
    b: &mut Builder,
    fonts: &FontMap,
    sources: &mut Sources,
    count: u16,
) -> Result<()> {
    let mut spans = Vec::new();
    let mut mappings = symbols::Mappings::new(fonts)?;
    let mut text_tag = None;
    for _ in 0..count {
        let first = b.template.elements.len();
        let class = if r.0.starts_with(&[255; 2]) {
            r.class()?
        } else {
            let tag = r.word()?;
            if tag == 0x80be {
                b"PictureData".as_slice()
            } else {
                require(tag >= 0x8000 && *text_tag.get_or_insert(tag) == tag)?;
                b"TextData"
            }
        };
        let pos = Position::read(r, b)?;
        require(pos.condition.is_none() || class == b"BcGS1DatamatrixData")?;
        require(r.byte()? <= 1)?;
        r.string()?;
        let selected = r.dword()?;
        let n = r.word()?;
        require(selected < u32::from(n))?;
        let parts = sources.parts(r, b, n)?;
        match class {
            b"TextData" => {
                let numbered = sources.job_numbering(&parts);
                text(r, b, &mut mappings, &pos, parts, numbered)?;
            }
            b"PictureData" if matches!(parts.as_slice(), [Expr::Literal(_)]) => {
                picture(r, b, &pos)?
            }
            b"BcGS1DatamatrixData" | b"BcDatamatrixData" => {
                matrix(r, b, pos, parts, class == b"BcGS1DatamatrixData")?
            }
            _ => return Err(invalid()),
        }
        spans.push(first..b.template.elements.len());
    }
    mappings.finish()?;
    order(r, b, &spans)
}

pub(super) fn order(
    r: &mut Reader<'_>,
    b: &mut Builder,
    spans: &[std::ops::Range<usize>],
) -> Result<()> {
    // The archive assigns object handles in storage order, then writes a
    // separate recursive paint list. Authoring groups in the IR are flat.
    let mut ids = Vec::new();
    let mut groups = Vec::new();
    let mut remaining = vec![r.word()?];
    let mut start = Vec::new();
    while let Some(n) = remaining.last_mut() {
        if *n == 0 {
            remaining.pop();
            if let Some(from) = start.pop() {
                r.expect(&[255; 2])?;
                if start.is_empty() {
                    groups.push(from..ids.len());
                } else {
                    b.warn(
                        "btw_group",
                        "groups",
                        "Nested group retained as part of the enclosing authoring group.",
                    );
                }
            }
            continue;
        }
        *n -= 1;
        let id = r.word()?;
        if id == 0xffff || id == 0x8151 {
            if id == 0xffff {
                r.expect(b"\0\0\x0f\0ObjectDataGroup")?;
            }
            let children = r.word()?;
            require(children >= 2 && remaining.len() < 16)?;
            remaining.push(children);
            start.push(ids.len());
        } else {
            require(id > 0 && id < 0x8000 && ids.len() < spans.len())?;
            ids.push(id);
        }
    }
    require(ids.len() == spans.len())?;
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    let mut elements = std::mem::take(&mut b.template.elements)
        .into_iter()
        .map(Some)
        .collect::<Vec<_>>();
    let mut offsets = vec![0];
    for id in ids {
        let span = sorted.binary_search(&id).map_err(|_| invalid())?;
        for i in spans[span].clone() {
            b.template
                .elements
                .push(elements[i].take().ok_or_else(invalid)?);
        }
        offsets.push(b.template.elements.len());
    }
    for (i, range) in groups.into_iter().enumerate() {
        let members = b.template.elements[offsets[range.start]..offsets[range.end]]
            .iter()
            .map(|e| e.id.clone())
            .collect::<BTreeSet<_>>();
        b.template
            .groups
            .insert(format!("Group {}", i + 1), members);
    }
    Ok(())
}
