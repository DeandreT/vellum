//! A cropped, isolated pass per *output*, not per dependency. Capture the
//! channel's ink just after the real draw, then check it against the completed
//! page. Identical colours alone never establish which layer contributed ink.
use std::ops::Range;

use ir::{BindingChannel, Dpi};
use tiny_skia::Pixmap;

use super::{EvidenceBudget, Fidelity, Stop};
use crate::{
    FormatError, raster,
    scene::{Item, Rect, Resolved, dot_scale},
    typography::{Contour, Curve},
};

pub(super) struct Target {
    pub entries: Range<usize>,
    pub channel: BindingChannel,
    /// Exact contour range in the original outline, including linked glyphs.
    /// Never include underline rules, row borders or a neighbouring cell.
    pub glyphs: Range<usize>,
    pub area: Rect,
}

/// The control hull encloses every curve. This is only the allocation window;
/// final reported bounds come from the rasterized glyphs inside it.
pub(super) fn outline_area(outline: &[Contour]) -> Option<Rect> {
    let mut extent = None;
    let mut point = |x, y| {
        let p = Rect { x, y, w: 0., h: 0. };
        extent = Some(extent.map_or(p, |previous| union(previous, p)));
    };
    for curve in outline.iter().flat_map(|glyph| &glyph.curves) {
        match *curve {
            Curve::Move(x, y) | Curve::Line(x, y) => point(x, y),
            Curve::Cubic([a, b, c, d, x, y]) => {
                point(a, b);
                point(c, d);
                point(x, y);
            }
            Curve::Close => (),
        }
    }
    extent
}

pub(super) fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect {
        x,
        y,
        w: (a.x + a.w).max(b.x + b.w) - x,
        h: (a.y + a.h).max(b.y + b.h) - y,
    }
}

const DARK: u8 = 1;
const LIGHT: u8 = 2;

pub(super) struct Mask {
    left: i32,
    top: i32,
    width: usize,
    samples: Vec<u8>,
    pub area: Rect,
    pub fidelity: Fidelity,
}

impl Mask {
    pub fn capture(
        budget: &EvidenceBudget<'_>,
        item: &Item<'_>,
        target: &Target,
        dpi: Dpi,
        page: &Pixmap,
        stock: (f64, f64),
    ) -> Result<Self, FormatError> {
        // Retain off-page ink so clipping cannot disappear by intersecting the
        // bounding box with the canvas first. Charge before allocating anything.
        let scale = dot_scale(dpi);
        let window = |start: f64, extent: f64| {
            let origin = (start * scale).floor() - 1.;
            let end = ((start + extent) * scale).ceil() + 1.;
            (origin as i32, (end - origin) as u32)
        };
        let (left, width) = window(target.area.x, target.area.w);
        let (top, height) = window(target.area.y, target.area.h);
        budget.raster(width, height)?;
        let mut isolated =
            Pixmap::new(width, height).ok_or_else(|| budget.interrupt(Stop::Capacity))?;
        let complete = raster::draw_mask(
            &mut isolated,
            item,
            dpi,
            (left, top),
            target.channel,
            target.glyphs.clone(),
            budget,
        )?;
        let width = width as usize;
        let mut samples = vec![0; width * height as usize];
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        let mut witnessed = false;
        // Seeing one large glyph is not evidence for a tiny neighbour that
        // cannot occupy a target dot. Do not upgrade that cell to exact.
        let mut mismatch = !complete;
        if let Resolved::ShapedText(paths) = &item.resolved {
            mismatch |= paths.get(target.glyphs.clone()).is_none_or(|paths| {
                paths.iter().any(|path| {
                    outline_area(std::slice::from_ref(path))
                        .is_none_or(|r| r.w * scale < 1. || r.h * scale < 1.)
                })
            });
        }
        let mut clipped = false;
        for (index, rgba) in isolated.data().as_chunks::<4>().0.iter().enumerate() {
            if index.is_multiple_of(65536) {
                budget.check()?;
            }
            // Avoid treating sub-threshold antialiasing as proof of emission.
            if rgba[3] < 128 {
                continue;
            }
            let x = left + (index % width) as i32;
            let y = top + (index / width) as i32;
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
            let Some(actual) = shade(page, x, y) else {
                clipped = true;
                continue;
            };
            // A translated antialiased edge can round differently by a tiny
            // amount. Only stable interior pixels can prove a later erasure.
            if rgba[3] < 192 {
                continue;
            }
            let expected = if rgba[0] < 128 { DARK } else { LIGHT };
            if actual == expected {
                samples[index] = expected;
                witnessed |= expected == DARK;
            } else {
                mismatch = true;
            }
        }
        let area = if x0 < x1 && y0 < y1 {
            // A stock edge may have rounded outwards by half a target dot.
            let right = |n: i32, limit: i32, mm: f64| {
                let pos = f64::from(n) / scale;
                if n == limit { pos.min(mm) } else { pos }
            };
            let x = f64::from(x0) / scale;
            let y = f64::from(y0) / scale;
            Rect {
                x,
                y,
                w: right(x1, page.width() as i32, stock.0) - x,
                h: right(y1, page.height() as i32, stock.1) - y,
            }
        } else {
            target.area
        };
        let fidelity = if clipped {
            Fidelity::Clipped
        } else if !witnessed || mismatch {
            Fidelity::Uncertain
        } else {
            Fidelity::Exact
        };
        Ok(Self {
            left,
            top,
            width,
            samples,
            area,
            fidelity,
        })
    }

    pub fn retained(&self) -> usize {
        self.samples.len()
    }

    /// Check only samples witnessed at the moment this channel was drawn.
    /// This includes the white spaces and quiet zones of machine-readable data.
    pub fn final_fidelity(
        &self,
        budget: &EvidenceBudget<'_>,
        page: &Pixmap,
    ) -> Result<Fidelity, FormatError> {
        if self.fidelity != Fidelity::Exact {
            return Ok(self.fidelity);
        }
        for (index, &expected) in self.samples.iter().enumerate() {
            if index.is_multiple_of(65536) {
                budget.check()?;
            }
            if expected == 0 {
                continue;
            }
            let x = self.left + (index % self.width) as i32;
            let y = self.top + (index / self.width) as i32;
            if shade(page, x, y) != Some(expected) {
                return Ok(Fidelity::Occluded);
            }
        }
        Ok(self.fidelity)
    }
}

fn shade(page: &Pixmap, x: i32, y: i32) -> Option<u8> {
    if x < 0 || y < 0 || x as u32 >= page.width() || y as u32 >= page.height() {
        return None;
    }
    // Match thermal packing. A colour straddling the threshold isn't a known
    // black or white sample; never treat only its red component as the result.
    let i = (y as usize * page.width() as usize + x as usize) * 4;
    let rgb = &page.data()[i..i + 3];
    Some(if rgb.iter().all(|c| *c < 128) {
        DARK
    } else if rgb.iter().all(|c| *c >= 128) {
        LIGHT
    } else {
        0
    })
}
