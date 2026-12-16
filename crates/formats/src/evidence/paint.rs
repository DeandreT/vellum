use std::ops::Range;

use ir::{Content, Dpi, Ink, PathOp, Point};
use tiny_skia::Pixmap;

use super::{
    BindingChannel, Evidence, EvidenceBudget, Fidelity, Outcome, Stop,
    coverage::{Mask, Target, union},
    trace::bounds,
};
use crate::{
    FormatError,
    scene::{Item, Rect, Resolved, dot_scale},
    thermal::zpl_cell_width,
};

/// One item may have multiple distinct paints (row cells, symbol, caption).
/// The range shares a single mask even when it has many input dependencies.
pub(super) struct Paint {
    entries: Range<usize>,
    area: Rect,
    mask: Option<Mask>,
    fidelity: Fidelity,
    clears_first: bool,
    solid: bool,
    white: bool,
}

impl Paint {
    pub fn raster(target: Target, mask: Option<Mask>) -> Self {
        Self {
            entries: target.entries,
            area: mask.as_ref().map_or(target.area, |m| m.area),
            mask,
            fidelity: Fidelity::Uncertain,
            clears_first: target.channel == BindingChannel::Barcode,
            solid: false,
            white: false,
        }
    }

    pub fn final_composite(
        &mut self,
        budget: &EvidenceBudget<'_>,
        page: &Pixmap,
    ) -> Result<(), FormatError> {
        if let Some(mask) = self.mask.take() {
            self.fidelity = mask.final_fidelity(budget, page)?;
        }
        Ok(())
    }

    pub fn native(item: &Item<'_>, target: Target, dpi: Dpi, stock: (f64, f64)) -> Self {
        let scale = dot_scale(dpi);
        let (w, h) = match &item.resolved {
            // These are the command's nominal font cells. The device_font
            // warning remains attached; individual printer metrics aren't known.
            Resolved::Text(text, style) => {
                let height = style.size.dots(dpi);
                (
                    f64::from(zpl_cell_width(height)) * text.len() as f64,
                    f64::from(height),
                )
            }
            _ => (
                (target.area.w * scale).round(),
                (target.area.h * scale).round(),
            ),
        };
        let x = f64::from(item.bounds.x.dots(dpi));
        let y = f64::from(item.bounds.y.dots(dpi));
        let clipped = x < 0.
            || y < 0.
            || x + w > (stock.0 * scale).round()
            || y + h > (stock.1 * scale).round();
        let extent = |start: f64, length: f64, limit: f64| {
            let end = (start + length) / scale;
            (if clipped { end } else { end.min(limit) }) - start / scale
        };
        Self {
            entries: target.entries,
            area: Rect {
                x: x / scale,
                y: y / scale,
                w: extent(x, w, stock.0),
                h: extent(y, h, stock.1),
            },
            mask: None,
            fidelity: if clipped {
                Fidelity::Clipped
            } else if w < 1. || h < 1. {
                Fidelity::Uncertain
            } else {
                Fidelity::Exact
            },
            clears_first: false,
            solid: false,
            white: false,
        }
    }

    pub fn decoration(area: Rect) -> Self {
        Self {
            entries: 0..0,
            area,
            mask: None,
            fidelity: Fidelity::Uncertain,
            clears_first: false,
            solid: false,
            white: false,
        }
    }

    /// Geometry without a live output can still interfere with another layer.
    pub fn art(item: &Item<'_>, native: Option<Dpi>) -> Self {
        let element = item.element;
        let solid = !element.reverse
            && matches!(element.content, Content::Rectangle { style } if style.fill);
        let mut area = art_area(item);
        if let Some(dpi) = native
            && solid
        {
            let scale = dot_scale(dpi);
            let snap = |v: i32| f64::from(v) / scale;
            let b = item.bounds;
            // Only claim complete opaque coverage for the known interior.
            area = Rect {
                x: snap(b.x.dots(dpi)),
                y: snap(b.y.dots(dpi)),
                w: snap(b.width.dots(dpi)),
                h: snap(b.height.dots(dpi)),
            };
        }
        Self {
            solid,
            white: !element.reverse
                && element.ink == Ink::White
                && !matches!(
                    element.content,
                    Content::Raster { .. } | Content::RgbRaster { .. }
                ),
            ..Self::decoration(area)
        }
    }

    pub fn confirm(
        paints: &[Self],
        budget: &EvidenceBudget<'_>,
        dpi: Dpi,
        entries: &mut [Evidence],
    ) -> Result<(), FormatError> {
        // Bound comparisons as well as mask allocations for very dense designs.
        let mut remaining = 32_000_000_usize;
        for (i, paint) in paints.iter().enumerate() {
            if paint.entries.is_empty() {
                continue;
            }
            budget.check()?;
            let mut fidelity = paint.fidelity;
            if fidelity == Fidelity::Exact {
                remaining = remaining
                    .checked_sub(paints.len())
                    .ok_or_else(|| budget.interrupt(Stop::Capacity))?;
                for (j, other) in paints.iter().enumerate() {
                    if i == j || (j < i && paint.clears_first) || !paint.area.overlaps(other.area) {
                        continue;
                    }
                    if j > i && other.solid && encloses(other.area, paint.area, 1. / dot_scale(dpi))
                    {
                        fidelity = Fidelity::Occluded;
                        break;
                    }
                    // White can only erase ink. The final mask has already
                    // checked for that. Other overlaps can preserve identical
                    // colours while replacing the actual contributor.
                    if !other.white {
                        fidelity = Fidelity::Uncertain;
                    }
                }
            }
            let area = bounds(paint.area).map_err(|_| budget.interrupt(Stop::Capacity))?;
            for entry in &mut entries[paint.entries.clone()] {
                if entry.outcome == Outcome::Unknown {
                    entry.bounds = Some(area);
                    // A channel can be visible without proof that this specific
                    // input survived the encoder's transformation.
                    if entry.value.is_none() {
                        continue;
                    }
                    entry.fidelity = fidelity;
                    if fidelity != Fidelity::Uncertain {
                        entry.outcome = Outcome::Emitted;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Vector vertices are local and need not stay inside the element's declared
/// box. Include their control hull when scoping unknown artwork and interference.
pub(super) fn art_area(item: &Item<'_>) -> Rect {
    let mut area = item.paint_bounds();
    if let Content::Vector { path, style } = &item.element.content {
        let margin = style.stroke.mm() * 2.;
        let mut include = |point: &Point| {
            let local = Rect {
                x: point.x.mm() - margin,
                y: point.y.mm() - margin,
                w: 2. * margin,
                h: 2. * margin,
            };
            area = union(area, item.on_page(local));
        };
        for op in path {
            match op {
                PathOp::Move { to } | PathOp::Line { to } => include(to),
                PathOp::Cubic {
                    control1,
                    control2,
                    to,
                } => {
                    include(control1);
                    include(control2);
                    include(to);
                }
                PathOp::Close => (),
            }
        }
    }
    area
}

fn encloses(outer: Rect, inner: Rect, inset: f64) -> bool {
    outer.x + inset <= inner.x
        && outer.y + inset <= inner.y
        && outer.x + outer.w - inset >= inner.x + inner.w
        && outer.y + outer.h - inset >= inner.y + inner.h
}
