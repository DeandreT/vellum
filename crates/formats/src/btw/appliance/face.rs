use super::*;
use crate::{FontTarget, ingest::text_style, migration::REQUIRED_FONT};
use ir::{Content, EmbeddedFont, Ink, TextDirection, TextOverflow, TextStyle, TypographyStyle};
use rustybuzz::{Direction, UnicodeBuffer};

pub(super) struct Face {
    pub style: TextStyle,
    pub ink: Ink,
    font: Option<EmbeddedFont>,
}

#[derive(Default)]
pub(super) struct Metrics {
    pub width: f64,
    pub height: f64,
    pub advance: f64,
    pub baseline: f64,
    pub bearing: f64,
}

fn matches_face(font: &EmbeddedFont, family: &str, bold: bool) -> bool {
    let Ok(face) = ttf_parser::Face::parse(font.bytes(), 0) else {
        return false;
    };
    !face.is_variable()
        && !face.is_italic()
        && !face.is_oblique()
        && face.weight().to_number() == (if bold { 700 } else { 400 })
        && face.width() == ttf_parser::Width::Normal
        && face.names().into_iter().any(|name| {
            matches!(
                name.name_id,
                ttf_parser::name_id::FAMILY | ttf_parser::name_id::TYPOGRAPHIC_FAMILY
            ) && name.to_string().as_deref() == Some(family)
        })
}

#[cfg(test)]
#[test]
fn measured_face_must_match_family_and_weight() {
    let bytes = include_bytes!("../../../../../qualification/f03/fonts/VellumF03Latin.ttf");
    let asset = EmbeddedFont::new("Untrusted label".into(), bytes.to_vec()).unwrap();
    assert!(matches_face(&asset, "Vellum F03 Latin", false));
    assert!(!matches_face(&asset, "Untrusted label", false));
    assert!(!matches_face(&asset, "Vellum F03 Latin", true));
    let mut b = Builder::new(InputFormat::Btw, "Generated", 100., 50.).unwrap();
    let mut raw = [0u8; 155];
    raw[..4].copy_from_slice(&(-240i32).to_le_bytes());
    raw[20..24].copy_from_slice(&400u32.to_le_bytes());
    for (slot, c) in raw[32..96]
        .chunks_exact_mut(2)
        .zip("Vellum F03 Latin".encode_utf16())
    {
        slot.copy_from_slice(&c.to_le_bytes());
    }
    raw[105..109].copy_from_slice(&1000u32.to_le_bytes());
    raw[109] = 1;
    raw[117] = 1;
    raw[125] = 255;
    raw[139..143].copy_from_slice(&1000u32.to_le_bytes());
    let fonts = FontMap::from([("Vellum F03 Latin".into(), FontTarget::Embedded(asset))]);
    let face = Face::read(Reader(&raw), &mut b, "Caption", &fonts).unwrap();
    assert_eq!(face.ink, Ink::White);
    let text = "AB";
    let m = face.measure(text).unwrap();
    let Content::ShapedText { style, .. } = face.content(Expr::Literal(text.into())) else {
        panic!()
    };
    assert!(m.baseline > 0. && m.advance > 0.);
    crate::typography::layout(
        text,
        "Caption",
        crate::ingest::bounds(0., 0., m.width, m.height).unwrap(),
        &style,
        &b.template.fonts,
        &mut Vec::new(),
        |_| Ok(()),
    )
    .unwrap();
}

impl Face {
    pub fn replacement(&self) -> bool {
        self.font.as_ref().is_some_and(EmbeddedFont::is_substitute)
    }

    pub fn read(mut r: Reader<'_>, b: &mut Builder, name: &str, fonts: &FontMap) -> Result<Self> {
        let size = -f64::from(r.dword()? as i32) * 25.4 / 1440.;
        require(size > 0.)?;
        r.take(16)?;
        let mut style = text_style(size)?;
        style.bold = match r.dword()? {
            400 => false,
            700 => true,
            _ => return Err(invalid()),
        };
        r.expect(&[0; 3])?;
        r.take(5)?;
        let face = utf16(r.take(64)?)?;
        let family = face.split('\0').next().ok_or_else(invalid)?;
        require(!family.trim().is_empty())?;
        r.take(9)?;
        // Scale and character spacing are separate native settings. A
        // non-default pair is not enough to infer a glyph transform.
        let adjustment = r.dword()?;
        let flag = r.byte()?;
        r.take(7)?;
        let reverse = r.byte()?;
        r.take(7)?;
        let ink = match (reverse, r.dword()?) {
            (0, 255) => Ink::Black,
            (1, 255 | u32::MAX) => Ink::White,
            _ => return Err(invalid()),
        };
        r.take(10)?;
        let secondary = r.dword()?;
        if (adjustment, flag, secondary) != (1000, 1, 1000) {
            b.migration_blocker(
                DYNAMIC_LAYOUT,
                name,
                format!(
                    "Verify the native scale and character spacing settings ({adjustment}, {flag}, {secondary}). No unverified adjustment was applied."
                ),
            );
        }
        let key = if style.bold {
            format!("{family} Bold")
        } else {
            family.to_owned()
        };
        let target = fonts.get(&key).filter(|target| {
            let FontTarget::Embedded(asset) = target else {
                return false;
            };
            if !asset.is_substitute() {
                return matches_face(asset, family, style.bold);
            }
            // A mapping by name, or another revision with different metrics,
            // cannot inherit the placement checks for this replacement.
            #[cfg(feature = "workstation")]
            if family == "Calibri" && style.bold {
                return crate::workstation::carlito(700).is_ok_and(|id| {
                    asset.linked_identity() == Some(&id)
                        && id.sha256.as_str()
                            == "bb5d20f79b82599ec72983597437373a80f2d2085fa91fc144fd74e876a594db"
                });
            }
            false
        });
        b.font_use(
            name,
            &key,
            if style.bold { 700 } else { 400 },
            false,
            target,
            true,
        );
        let font = match target {
            Some(FontTarget::Embedded(asset)) => {
                embedded_font(b, fonts, &key)?;
                Some(asset.clone())
            }
            _ => {
                b.migration_blocker(REQUIRED_FONT,name,format!("Map {key:?} to the matching upright outline face with its original weight. Inspection uses approximate text until then."));
                None
            }
        };
        Ok(Self { style, ink, font })
    }

    pub fn content(&self, value: Expr) -> Content {
        if let Some(font) = &self.font {
            Content::ShapedText {
                value,
                style: TypographyStyle {
                    font: font.digest().clone(),
                    size: self.style.size,
                    align: self.style.align,
                    direction: TextDirection::Ltr,
                    overflow: TextOverflow::Error,
                    fallback: Vec::new(),
                },
            }
        } else {
            match value {
                Expr::Literal(text) => Content::Text {
                    text,
                    style: self.style,
                },
                value => Content::Field {
                    value,
                    style: self.style,
                },
            }
        }
    }

    // Use the same advance, ink overhang and ascent/descent convention as
    // the outline renderer. A run's origin advances by its pen distance,
    // not its bounding box. Adjacent runs share a baseline, not a bottom.
    pub fn measure(&self, text: &str) -> Result<Metrics> {
        let size = self.style.size.mm();
        let Some(asset) = &self.font else {
            let width = crate::scene::estimate_width(text, size);
            return Ok(Metrics {
                width,
                height: size,
                advance: width,
                baseline: size,
                bearing: 0.,
            });
        };
        let face = rustybuzz::Face::from_slice(asset.bytes(), 0).ok_or_else(invalid)?;
        let unit = size / f64::from(face.units_per_em());
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.set_direction(Direction::LeftToRight);
        buffer.set_script(rustybuzz::script::LATIN);
        let shaped = rustybuzz::shape(&face, &[], buffer);
        let mut above = f64::from(face.ascender());
        let mut below = -f64::from(face.descender());
        let (mut left, mut right, mut pen) = (0_f64, 0_f64, 0_f64);
        for (glyph, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            require(glyph.glyph_id != 0)?;
            let x = pen + f64::from(pos.x_offset);
            let y = f64::from(pos.y_offset);
            if let Some(rect) = face.glyph_bounding_box(ttf_parser::GlyphId(glyph.glyph_id as u16))
            {
                left = left.min(x + f64::from(rect.x_min));
                right = right.max(x + f64::from(rect.x_max));
                above = above.max(y + f64::from(rect.y_max));
                below = below.max(-y - f64::from(rect.y_min));
            }
            pen += f64::from(pos.x_advance);
        }
        // Reserve one nanometre beyond a measured extent to avoid rounding
        // a tight outline down when converting to the fixed-point IR.
        Ok(Metrics {
            width: (right.max(pen) - left) * unit + 1e-6,
            height: (above + below) * unit + 1e-6,
            advance: pen * unit,
            baseline: above * unit,
            bearing: left * unit,
        })
    }
}
