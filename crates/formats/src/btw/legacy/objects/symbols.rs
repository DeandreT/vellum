//! A slot is a source character, not a Unicode description of a mark. Only
//! the original face or an explicitly reviewed drawing can resolve it.
use super::{BTreeSet, Content, Expr, FontMap, FontTarget, Result, symbol_face};
use crate::{FormatError, SymbolMapping, ingest::point};
use ir::{EmbeddedFont, Length, PathOp, Point, ShapeStyle};
use tiny_skia::{FillRule, Mask, PathBuilder, Transform};

#[cfg(test)]
mod tests;

pub(super) fn original(font: &EmbeddedFont, family: &str, sample: &str) -> bool {
    !font.is_substitute()
        && font.linked_identity().is_none_or(|id| {
            id.family == family
                && id.weight == 400
                && !id.italic
                && &id.sha256 == font.digest()
                && !font.bytes().is_empty()
        })
        && symbol_face(font.bytes(), family, sample)
}

pub(super) fn literal_slot(charset: u8, value: &Expr) -> Option<u32> {
    let Expr::Literal(text) = value else {
        return None;
    };
    let mut chars = text.chars();
    let ch = chars.next()?;
    (charset == 2 && chars.next().is_none() && !ch.is_control()).then_some(u32::from(ch))
}

fn error(location: &str, message: &str) -> FormatError {
    FormatError::Migration {
        location: location.into(),
        message: message.into(),
    }
}

// Each source object consumes at most one entry. Reusing an entry for
// indistinguishable objects would silently extend the user's confirmation.
pub(super) struct Mappings<'a> {
    pub(super) fonts: &'a FontMap,
    used: BTreeSet<(&'a str, &'a str, u32)>,
    expected: usize,
}

impl<'a> Mappings<'a> {
    pub(super) fn new(fonts: &'a FontMap) -> Result<Self> {
        let mut expected = 0;
        for (family, target) in fonts {
            if let FontTarget::Symbols(entries) = target {
                if entries.is_empty() || entries.len() > 256 - expected {
                    return Err(error(
                        family,
                        "Supply one artwork mapping per source symbol, up to 256.",
                    ));
                }
                expected += entries.len();
            }
        }
        Ok(Self {
            fonts,
            used: BTreeSet::new(),
            expected,
        })
    }

    pub(super) fn replacement(
        &mut self,
        family: &str,
        object: &str,
        slot: Option<u32>,
        size: f64,
    ) -> Result<Option<(&'a str, Content)>> {
        let (Some((key, FontTarget::Symbols(entries))), Some(slot)) =
            (self.fonts.get_key_value(family), slot)
        else {
            return Ok(None);
        };
        let Some(entry) = entries
            .iter()
            .find(|m| m.object == object && m.slot == slot)
        else {
            return Ok(None);
        };
        if !self.used.insert((key, &entry.object, slot)) {
            return Err(error(
                object,
                "More than one source mark matches this artwork mapping.",
            ));
        }
        if !entry.confirmed
            || object.trim().is_empty()
            || entry.meaning.trim().is_empty()
            || entry.meaning.len() > 256
            || entry.meaning.chars().any(char::is_control)
        {
            return Err(error(
                object,
                "Identify the mark and confirm its meaning, replacement and artwork rights.",
            ));
        }
        Ok(Some((&entry.meaning, artwork(entry, size)?)))
    }

    pub(super) fn finish(self) -> Result<()> {
        if self.used.len() != self.expected {
            return Err(error(
                "symbol map",
                "Remove duplicate or unused mappings. Match the exact family, object name and original slot of each regular symbol.",
            ));
        }
        Ok(())
    }
}

// Closed, filled native contours only. Check actual nonzero winding coverage
// as well as syntax: a retraced or cancelling path can have a large bbox.
fn artwork(entry: &SymbolMapping, size: f64) -> Result<Content> {
    let invalid = || {
        error(
            &entry.object,
            "Provide visible, closed, filled contours within the unit square (maximum 4096 operations).",
        )
    };
    if !(3..=4096).contains(&entry.path.len()) {
        return Err(invalid());
    }
    let mut builder = PathBuilder::new();
    let mut open = false;
    let mut path = entry.path.clone();
    let place = |p: &mut Point| -> Result<(f32, f32)> {
        let (x, y) = (p.x.mm(), p.y.mm());
        if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
            return Err(invalid());
        }
        // Center the em square inside the original 1.2-em text frame.
        *p = point(x * size, (y + 0.1) * size)?;
        Ok(((x * 128.) as f32, (y * 128.) as f32))
    };
    for op in &mut path {
        match op {
            PathOp::Move { to } if !open => {
                let (x, y) = place(to)?;
                builder.move_to(x, y);
                open = true;
            }
            PathOp::Line { to } if open => {
                let (x, y) = place(to)?;
                builder.line_to(x, y);
            }
            PathOp::Cubic {
                control1,
                control2,
                to,
            } if open => {
                let (a, b) = place(control1)?;
                let (c, d) = place(control2)?;
                let (x, y) = place(to)?;
                builder.cubic_to(a, b, c, d, x, y);
            }
            PathOp::Close if open => {
                builder.close();
                open = false;
            }
            _ => return Err(invalid()),
        }
    }
    let drawing = builder.finish().ok_or_else(invalid)?;
    let mut mask = Mask::new(128, 128).ok_or_else(invalid)?;
    mask.fill_path(&drawing, FillRule::Winding, false, Transform::identity());
    if open || !mask.data().iter().any(|&alpha| alpha != 0) {
        return Err(invalid());
    }
    Ok(Content::Vector {
        path,
        style: ShapeStyle {
            fill: true,
            stroke: Length::ZERO,
        },
    })
}
