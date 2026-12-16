use std::collections::{BTreeMap, BTreeSet};

use ir::{
    Align, Bounds, EmbeddedFont, Sha256Digest, TextDirection, TextOverflow, TextSpan,
    TypographyStyle,
};
use rustybuzz::{
    BufferFlags, Direction, Face, GlyphBuffer, UnicodeBuffer, shape,
    ttf_parser::{GlyphId, OutlineBuilder},
};
use unicode_bidi::{Level, ParagraphBidiInfo};
use unicode_script::{Script, UnicodeScript};
use unicode_segmentation::UnicodeSegmentation;

use crate::{Diagnostic, FormatError, scene::Rect};

const MAX_TEXT_BYTES: usize = 16 * 1024;
pub(crate) const MAX_OUTLINE_OPS: usize = 200_000;

pub(crate) type Outline = Vec<Contour>;

pub(crate) struct Contour {
    pub curves: Vec<Curve>,
    pub linked: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Curve {
    Move(f64, f64),
    Line(f64, f64),
    Cubic([f64; 6]),
    Close,
}

impl Curve {
    pub(crate) fn translate(&mut self, dx: f64, dy: f64) {
        match self {
            Self::Move(x, y) | Self::Line(x, y) => {
                *x += dx;
                *y += dy;
            }
            Self::Cubic(points) => {
                for [x, y] in points.as_chunks_mut().0 {
                    *x += dx;
                    *y += dy;
                }
            }
            Self::Close => (),
        }
    }
}

fn outline_face(bytes: &[u8]) -> Option<Face<'_>> {
    if bytes.starts_with(b"ttcf") {
        return None;
    }
    let face = Face::from_slice(bytes, 0)?;
    let tables = face.tables();
    (tables.glyf.is_some() || tables.cff.is_some() || tables.cff2.is_some()).then_some(face)
}

/// Check that a font can supply portable outlines before embedding it.
pub fn validate_font(bytes: &[u8]) -> Result<(), ir::Invalid> {
    outline_face(bytes).map(|_| ()).ok_or(ir::Invalid::Font(
        "expected a single-face outline TTF or OTF",
    ))
}

struct Font<'a> {
    asset: &'a EmbeddedFont,
    face: Face<'a>,
    requested: bool,
}

impl Font<'_> {
    fn description(&self) -> String {
        format!(
            "{} (SHA-256 {})",
            self.asset.name(),
            self.asset.digest().as_str()
        )
    }
}

struct Glyph<'a> {
    font: &'a Font<'a>,
    id: GlyphId,
    x: f64,
    y: f64,
}

#[derive(Default)]
struct Line<'a> {
    glyphs: Vec<Glyph<'a>>,
    underlines: Vec<(f64, f64)>,
    advance: f64,
    left: f64,
    right: f64,
    above: f64,
    below: f64,
}

impl<'a> Line<'a> {
    fn push(&mut self, font: &'a Font<'a>, glyphs: &GlyphBuffer) {
        let unit = 1.0 / f64::from(font.face.units_per_em());
        self.above = self.above.max(f64::from(font.face.ascender()) * unit);
        self.below = self.below.max(-f64::from(font.face.descender()) * unit);
        for (info, pos) in glyphs.glyph_infos().iter().zip(glyphs.glyph_positions()) {
            let glyph = Glyph {
                font,
                id: GlyphId(info.glyph_id as u16),
                x: self.advance + f64::from(pos.x_offset) * unit,
                y: -f64::from(pos.y_offset) * unit,
            };
            if let Some(ink) = font.face.glyph_bounding_box(glyph.id) {
                self.left = self.left.min(glyph.x + f64::from(ink.x_min) * unit);
                self.right = self.right.max(glyph.x + f64::from(ink.x_max) * unit);
                self.above = self.above.max(f64::from(ink.y_max) * unit - glyph.y);
                self.below = self.below.max(glyph.y - f64::from(ink.y_min) * unit);
                self.glyphs.push(glyph);
            }
            self.advance += f64::from(pos.x_advance) * unit;
        }
        self.right = self.right.max(self.advance);
    }

    fn height(&self) -> f64 {
        self.above + self.below
    }
}

pub(crate) fn layout(
    text: &str,
    id: &str,
    bounds: Bounds,
    style: &TypographyStyle,
    assets: &BTreeMap<Sha256Digest, EmbeddedFont>,
    diagnostics: &mut Vec<Diagnostic>,
    charge: impl Fn(usize) -> Result<(), FormatError>,
) -> Result<Outline, FormatError> {
    layout_text((text, &[]), id, bounds, style, assets, diagnostics, charge)
        .map(|(outline, _)| outline)
}

pub(crate) fn rich_layout(
    spans: &[TextSpan],
    id: &str,
    bounds: Bounds,
    style: &TypographyStyle,
    assets: &BTreeMap<Sha256Digest, EmbeddedFont>,
    diagnostics: &mut Vec<Diagnostic>,
    charge: impl Fn(usize) -> Result<(), FormatError>,
) -> Result<(Outline, Vec<Rect>), FormatError> {
    let text = spans
        .iter()
        .map(|span| span.text.as_str())
        .collect::<String>();
    validate_span_boundaries(&text, spans, id)?;
    layout_text(
        (&text, spans),
        id,
        bounds,
        style,
        assets,
        diagnostics,
        charge,
    )
}

/// Legal run edges, including the end of the line.
pub fn span_boundaries(text: &str) -> BTreeSet<usize> {
    let graphemes = text
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .collect::<BTreeSet<_>>();
    text.split_word_bound_indices()
        .map(|(i, _)| i)
        .filter(|i| graphemes.contains(i))
        .chain([text.len()])
        .collect()
}

/// Styling whole words prevents breaking joining forms, ligatures and combining marks.
pub fn validate_span_boundaries(
    text: &str,
    spans: &[TextSpan],
    id: &str,
) -> Result<(), FormatError> {
    let boundaries = span_boundaries(text);
    let mut start = 0;
    for span in spans {
        if !boundaries.contains(&start) {
            return Err(FormatError::render(
                id,
                "style whole words without splitting a joining sequence or grapheme",
            ));
        }
        start += span.text.len();
    }
    Ok(())
}

fn layout_text(
    (text, spans): (&str, &[TextSpan]),
    id: &str,
    bounds: Bounds,
    style: &TypographyStyle,
    assets: &BTreeMap<Sha256Digest, EmbeddedFont>,
    diagnostics: &mut Vec<Diagnostic>,
    charge: impl Fn(usize) -> Result<(), FormatError>,
) -> Result<(Outline, Vec<Rect>), FormatError> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(FormatError::render(id, "shaped text exceeds 16 KiB"));
    }
    charge(text.len())?;
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(FormatError::render(
            id,
            "text contains unsupported control characters",
        ));
    }
    let mut fonts = Vec::new();
    for digest in std::iter::once(&style.font).chain(&style.fallback) {
        match assets.get(digest) {
            Some(asset) => fonts.push(Font {
                asset,
                face: outline_face(asset.bytes()).ok_or_else(|| {
                    FormatError::render(
                        id,
                        format!(
                            "embedded font {} (SHA-256 {}) is not a supported outline face",
                            asset.name(),
                            digest.as_str()
                        ),
                    )
                })?,
                requested: digest == &style.font,
            }),
            None => diagnostics.push(Diagnostic::warning(
                "font_unavailable",
                id,
                format!("Font SHA-256 {} is not embedded.", digest.as_str()),
            )),
        }
    }
    let normal_count = fonts.len();
    let mut runs = Vec::new();
    let mut offset = 0;
    for span in spans {
        let face = if let Some(digest) = &span.font {
            let index = if let Some(i) = fonts.iter().position(|font| font.asset.digest() == digest)
            {
                i
            } else {
                let asset = &assets[digest];
                let face = outline_face(asset.bytes())
                    .ok_or_else(|| FormatError::render(id, "unsupported run font"))?;
                fonts.push(Font {
                    asset,
                    face,
                    requested: true,
                });
                fonts.len() - 1
            };
            Some(index)
        } else {
            None
        };
        let end = offset + span.text.len();
        runs.push((offset..end, face, span.underline));
        offset = end;
    }
    let Some(first) = fonts.first() else {
        return Err(FormatError::render(
            id,
            format!(
                "font SHA-256 {} is unavailable; no declared font is embedded",
                style.font.as_str()
            ),
        ));
    };
    let mut used = BTreeSet::new();
    let text = text.replace('\t', "    ");
    let lines = if runs.is_empty() {
        text.split(['\n', '\u{2028}', '\u{2029}'])
            .map(|line| layout_line(line, &fonts, style.direction, &mut used, id))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![shape_line(
            &text,
            &fonts,
            normal_count,
            &runs,
            style.direction,
            &mut used,
            id,
        )?]
    };
    for (index, explicit) in used {
        let font = &fonts[index];
        if !font.requested && !explicit {
            diagnostics.push(Diagnostic::warning(
                "font_substitution", id, format!(
                    "Declared fallback {} used where primary SHA-256 {} was unavailable or lacked coverage.",
                    font.description(), style.font.as_str()
                ),
            ));
        } else {
            diagnostics.push(Diagnostic::info("font_used", id, font.description()));
        }
    }

    let (width, height) = (bounds.width.mm(), bounds.height.mm());
    let requested = style.size.mm();
    let line_height = |line: &Line<'_>| {
        if line.height() > 0.0 {
            line.height()
        } else {
            (f64::from(first.face.ascender()) - f64::from(first.face.descender()))
                / f64::from(first.face.units_per_em())
        }
    };
    let needed_width = lines
        .iter()
        .map(|line| line.right - line.left)
        .fold(0.0, f64::max);
    let needed_height: f64 = lines.iter().map(line_height).sum();
    let size = requested
        .min(width / needed_width)
        .min(height / needed_height);
    if size < requested {
        if style.overflow == TextOverflow::Error {
            return Err(FormatError::render(
                id,
                format!(
                    "shaped text overflows {width} × {height} mm (needs {:.3} × {:.3} mm at {requested} mm; overflow policy: error)",
                    needed_width * requested,
                    needed_height * requested
                ),
            ));
        }
        diagnostics.push(Diagnostic::warning(
            "text_shrunk", id, format!(
                "Shaped text was reduced from {requested} to {size:.3} mm to fit {width} × {height} mm."
            ),
        ));
    }

    let mut outline = Vec::new();
    let mut underlines = Vec::new();
    let mut operations = 0;
    let mut top = 0.0;
    for line in &lines {
        let spare = (width - (line.right - line.left) * size).max(0.0);
        let left = match style.align {
            Align::Left => 0.0,
            Align::Center => spare / 2.0,
            Align::Right => spare,
        } - line.left * size;
        let baseline = top + line.above * size;
        for &(start, end) in &line.underlines {
            let x = left + start * size;
            let right = left + end * size;
            let y = baseline + 0.10 * size;
            let bottom = baseline + 0.16 * size;
            charge(5 * size_of::<Curve>() + 2 * size_of::<Vec<Curve>>() + size_of::<Rect>())?;
            underlines.push(Rect {
                x,
                y,
                w: right - x,
                h: bottom - y,
            });
            outline.push(Contour {
                linked: false,
                curves: vec![
                    Curve::Move(x, y),
                    Curve::Line(right, y),
                    Curve::Line(right, bottom),
                    Curve::Line(x, bottom),
                    Curve::Close,
                ],
            });
            operations += 5;
        }
        for glyph in &line.glyphs {
            let mut path = Vec::new();
            let mut builder = GlyphOutline {
                path: &mut path,
                scale: size / f64::from(glyph.font.face.units_per_em()),
                x: left + glyph.x * size,
                y: baseline + glyph.y * size,
                current: (0.0, 0.0),
            };
            if glyph
                .font
                .face
                .outline_glyph(glyph.id, &mut builder)
                .is_none()
            {
                return Err(FormatError::render(
                    id,
                    "font contains a glyph without a usable outline",
                ));
            }
            operations += path.len();
            if operations > MAX_OUTLINE_OPS {
                return Err(FormatError::render(
                    id,
                    "shaped text exceeds the outline complexity limit",
                ));
            }
            // Charge retained glyph paths before storing them in the scene.
            charge(path.capacity() * size_of::<Curve>() + 2 * size_of::<Contour>())?;
            outline.push(Contour {
                linked: glyph.font.asset.linked_identity().is_some(),
                curves: path,
            });
        }
        top += line_height(line) * size;
    }
    Ok((outline, underlines))
}

fn layout_line<'a>(
    text: &str,
    fonts: &'a [Font<'a>],
    base: TextDirection,
    used: &mut BTreeSet<(usize, bool)>,
    id: &str,
) -> Result<Line<'a>, FormatError> {
    shape_line(
        text,
        fonts,
        fonts.len(),
        &[(0..text.len(), None, false)],
        base,
        used,
        id,
    )
}

type RunStyle = (std::ops::Range<usize>, Option<usize>, bool);

fn shape_line<'a>(
    text: &str,
    fonts: &'a [Font<'a>],
    normal_count: usize,
    spans: &[RunStyle],
    base: TextDirection,
    used: &mut BTreeSet<(usize, bool)>,
    id: &str,
) -> Result<Line<'a>, FormatError> {
    let base = match base {
        TextDirection::Auto => None,
        TextDirection::Ltr => Some(Level::ltr()),
        TextDirection::Rtl => Some(Level::rtl()),
    };
    let mut line = Line::default();
    if text.is_empty() {
        return Ok(line);
    }
    let bidi = ParagraphBidiInfo::new(text, base);
    let (levels, runs) = bidi.visual_runs(0..text.len());
    for run in runs {
        let rtl = levels[run.start].is_rtl();
        // Resolve direction once for the complete line, then intersect the visual
        // runs with logical style ranges. All pieces advance the same baseline.
        let mut pieces = spans
            .iter()
            .filter_map(|(range, face, underline)| {
                let start = range.start.max(run.start);
                let end = range.end.min(run.end);
                (start < end).then(|| (&text[start..end], *face, *underline))
            })
            .collect::<Vec<_>>();
        if rtl {
            pieces.reverse();
        }
        for (piece, face, underline) in pieces {
            let start = line.advance;
            let offset = face.unwrap_or(0);
            let candidates = match face {
                Some(index) => &fonts[index..=index],
                None => &fonts[..normal_count],
            };
            if candidates.is_empty() {
                return Err(FormatError::render(id, "no declared base font is embedded"));
            }
            let mut place = |part: &str, script, candidates| {
                if let Some((index, glyphs)) = shape_piece(part, script, rtl, candidates) {
                    if !glyphs.is_empty() {
                        used.insert((offset + index, face.is_some()));
                        line.push(&fonts[offset + index], &glyphs);
                    }
                    true
                } else {
                    false
                }
            };
            let mut items = script_items(piece);
            if rtl {
                items.reverse();
            }
            for (part, script) in items {
                if place(part, script, &candidates[..1]) {
                    continue;
                }
                let mut words: Vec<_> = part.split_word_bounds().collect();
                if rtl {
                    words.reverse();
                }
                for word in words {
                    if !place(word, script, candidates) {
                        let preview = word
                            .chars()
                            .take(6)
                            .map(|c| format!("U+{:04X}", u32::from(c)))
                            .collect::<Vec<_>>()
                            .join(" ");
                        let reason = if face.is_some() {
                            "selected run font lacks coverage"
                        } else {
                            "no declared embedded font covers a shaping segment"
                        };
                        return Err(FormatError::render(id, format!("{reason} ({preview})")));
                    }
                }
            }
            if underline {
                if line.advance <= start {
                    return Err(FormatError::render(
                        id,
                        "cannot underline a run with no advance",
                    ));
                }
                line.underlines.push((start, line.advance));
                line.below = line.below.max(0.16);
            }
        }
    }
    Ok(line)
}

fn script_items(text: &str) -> Vec<(&str, Script)> {
    let mut items = Vec::new();
    let mut start = 0;
    let mut current = Script::Common;
    for (offset, grapheme) in text.grapheme_indices(true) {
        let Some(script) = grapheme
            .chars()
            .map(|c| c.script())
            .find(|script| !matches!(script, Script::Common | Script::Inherited))
        else {
            continue;
        };
        if current != Script::Common && current != script {
            items.push((&text[start..offset], current));
            start = offset;
        }
        current = script;
    }
    items.push((&text[start..], current));
    items
}

fn shape_piece(
    text: &str,
    script: Script,
    rtl: bool,
    fonts: &[Font<'_>],
) -> Option<(usize, GlyphBuffer)> {
    for (index, font) in fonts.iter().enumerate() {
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.set_direction(if rtl {
            Direction::RightToLeft
        } else {
            Direction::LeftToRight
        });
        buffer.set_script(
            script
                .short_name()
                .parse()
                .unwrap_or(rustybuzz::script::UNKNOWN),
        );
        buffer.set_flags(BufferFlags::REMOVE_DEFAULT_IGNORABLES);
        let glyphs = shape(&font.face, &[], buffer);
        if glyphs.glyph_infos().iter().all(|glyph| {
            glyph.glyph_id != 0
                && (font
                    .face
                    .glyph_bounding_box(GlyphId(glyph.glyph_id as u16))
                    .is_some()
                    || text[glyph.cluster as usize..].starts_with(char::is_whitespace))
        }) {
            return Some((index, glyphs));
        }
    }
    None
}

struct GlyphOutline<'a> {
    path: &'a mut Vec<Curve>,
    scale: f64,
    x: f64,
    y: f64,
    current: (f64, f64),
}

impl GlyphOutline<'_> {
    fn point(&self, x: f32, y: f32) -> (f64, f64) {
        (
            self.x + f64::from(x) * self.scale,
            self.y - f64::from(y) * self.scale,
        )
    }

    fn cubic(&mut self, (x1, y1): (f64, f64), (x2, y2): (f64, f64), (x, y): (f64, f64)) {
        self.path.push(Curve::Cubic([x1, y1, x2, y2, x, y]));
        self.current = (x, y);
    }
}

impl OutlineBuilder for GlyphOutline<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.point(x, y);
        self.current = (x, y);
        self.path.push(Curve::Move(x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.point(x, y);
        self.current = (x, y);
        self.path.push(Curve::Line(x, y));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (x1, y1) = self.point(x1, y1);
        let (x, y) = self.point(x, y);
        let control = |a, b| a + (b - a) * (2.0 / 3.0);
        self.cubic(
            (control(self.current.0, x1), control(self.current.1, y1)),
            (control(x, x1), control(y, y1)),
            (x, y),
        );
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.cubic(self.point(x1, y1), self.point(x2, y2), self.point(x, y));
    }

    fn close(&mut self) {
        self.path.push(Curve::Close);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LATIN: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf");
    const ARABIC: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Arabic.ttf");

    #[test]
    fn shapes_arabic_joining_and_preserves_left_to_right_numbers_in_visual_order() {
        let assets = [
            EmbeddedFont::new("Latin".into(), LATIN.to_vec()).unwrap(),
            EmbeddedFont::new("Arabic".into(), ARABIC.to_vec()).unwrap(),
        ];
        let fonts = assets.each_ref().map(|asset| Font {
            asset,
            face: outline_face(asset.bytes()).unwrap(),
            requested: true,
        });
        let line = layout_line(
            "رقم 0042 — A12",
            &fonts,
            TextDirection::Auto,
            &mut BTreeSet::new(),
            "rtl",
        )
        .unwrap();
        let latin_ids: Vec<_> = "A12—0042"
            .chars()
            .map(|c| fonts[0].face.glyph_index(c).unwrap().0)
            .collect();
        let (latin, arabic) = line.glyphs.split_at(latin_ids.len());
        let ids = |glyphs: &[Glyph<'_>]| glyphs.iter().map(|glyph| glyph.id.0).collect::<Vec<_>>();
        assert_eq!(ids(latin), latin_ids);
        // The pinned Arabic face uses final meem, the two qaf dots, the
        // initial qaf body, then isolated reh. Marks share their base cluster.
        assert_eq!(ids(arabic), [21, 24, 9, 6]);
        assert_eq!(arabic[3].id, fonts[1].face.glyph_index('ر').unwrap(),);
        assert!(latin.windows(2).all(|pair| pair[0].x < pair[1].x));
        assert!(latin[latin.len() - 1].x < arabic[0].x && arabic[0].x < arabic[3].x);
    }

    #[test]
    fn canonically_equivalent_latin_uses_the_same_positioned_glyphs() {
        let asset = EmbeddedFont::new("Latin".into(), LATIN.to_vec()).unwrap();
        let fonts = [Font {
            asset: &asset,
            face: outline_face(asset.bytes()).unwrap(),
            requested: true,
        }];
        let glyphs = |text| {
            layout_line(
                text,
                &fonts,
                TextDirection::Auto,
                &mut BTreeSet::new(),
                "latin",
            )
            .unwrap()
            .glyphs
            .into_iter()
            .map(|glyph| (glyph.id, glyph.x, glyph.y))
            .collect::<Vec<_>>()
        };
        assert_eq!(glyphs("A12 — Café"), glyphs("A12 — Cafe\u{301}"));
    }
}
