use std::{
    io::{self, Cursor, Write},
    ops::Range,
};

use font8x8::UnicodeFonts;
use ir::{BindingChannel, Content, Dpi, Ink, MAX_PIXELS, PathOp, ShapeStyle};
use tiny_skia::{
    Color, FillRule, Paint, Path, PathBuilder, Pixmap, Rect as PixelRect, Stroke, Transform,
};

use crate::{
    Diagnostic, EvidenceBudget, FormatError,
    evidence::Trace,
    ingest::Builder,
    scene::{Item, Rect, Resolved, Scene, dot_scale, text_lines},
    typography::Curve,
};

pub(crate) fn export(scene: &mut Scene<'_>, dpi: Dpi) -> Result<Vec<u8>, FormatError> {
    if scene
        .items
        .iter()
        .any(|item| matches!(item.element.content, Content::RgbRaster { .. }))
    {
        let image = composite(scene, dpi)?.0;
        let rgb: Vec<_> = image
            .data()
            .chunks_exact(4)
            .flat_map(|pixel| &pixel[..3])
            .copied()
            .collect();
        encode_png(
            image.width(),
            image.height(),
            &rgb,
            png::ColorType::Rgb,
            Some(dpi),
            scene.trace.as_ref(),
        )
    } else {
        let canvas = render(scene, dpi)?;
        encode_png(
            canvas.width,
            canvas.height,
            &canvas.gray,
            png::ColorType::Grayscale,
            Some(dpi),
            scene.trace.as_ref(),
        )
    }
}

pub(crate) struct Canvas {
    pub width: u32,
    pub height: u32,
    pub gray: Vec<u8>,
}

impl Canvas {
    pub fn packed(&self) -> Vec<u8> {
        let stride = (self.width as usize).div_ceil(8);
        let mut bytes = vec![0; stride * self.height as usize];
        for (y, row) in self.gray.chunks_exact(self.width as usize).enumerate() {
            for (x, &gray) in row.iter().enumerate() {
                if gray < 128 {
                    bytes[y * stride + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        bytes
    }
}

pub(crate) fn from_packed(
    width_bytes: usize,
    payload: &[u8],
    zero_is_black: bool,
) -> Result<Content, &'static str> {
    if width_bytes == 0
        || payload.is_empty()
        || !payload.len().is_multiple_of(width_bytes)
        || payload.len() > MAX_PIXELS / 8
    {
        return Err("invalid packed raster size");
    }
    let grayscale = payload
        .iter()
        .flat_map(|b| {
            (0..8).map(move |bit| {
                if (b & (0x80 >> bit) != 0) ^ zero_is_black {
                    0
                } else {
                    255
                }
            })
        })
        .collect();
    Ok(Content::Raster {
        width: (width_bytes * 8) as u32,
        height: (payload.len() / width_bytes) as u32,
        grayscale,
    })
}

pub(crate) fn dimensions(width: f64, height: f64, dpi: Dpi) -> Result<(u32, u32), FormatError> {
    let scale = dot_scale(dpi);
    let width = (width * scale).round() as u32;
    let height = (height * scale).round() as u32;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS as u64 {
        return Err(FormatError::render(
            "stock",
            "raster size is outside supported limits at this DPI",
        ));
    }
    Ok((width, height))
}

type Marks<'a> = Vec<(&'a str, Rect, bool)>;

fn composite<'a>(scene: &mut Scene<'a>, dpi: Dpi) -> Result<(Pixmap, Marks<'a>), FormatError> {
    let (width, height) = dimensions(scene.width, scene.height, dpi)?;
    if let Some(trace) = &mut scene.trace {
        trace.raster(width, height)?;
    }
    let mut canvas = Pixmap::new(width, height)
        .ok_or_else(|| FormatError::render("stock", "raster allocation failed"))?;
    canvas.fill(Color::WHITE);
    let scale = dot_scale(dpi) as f32;
    let mut marks = Vec::new();
    for item in &scene.items {
        let element = item.element;
        if let Some(trace) = &scene.trace {
            trace.check()?;
            if let Content::RgbRaster { width, height, .. } = &element.content {
                trace.extra_pass(*width, *height)?;
            }
        }
        let transform = element_transform(item).post_scale(scale, scale);
        for &underline in &item.thermal_underlines {
            let mark = thermal_mark(item, underline, dpi, width, height)?;
            let black = element.ink == Ink::Black;
            Pen {
                canvas: &mut canvas,
                transform: Transform::identity(),
                shade: if black { 0 } else { 255 },
            }
            .rect(mark, false);
            if let Some(trace) = &mut scene.trace {
                let scale = dot_scale(dpi);
                trace.decoration(Rect {
                    x: mark.x / scale,
                    y: mark.y / scale,
                    w: mark.w / scale,
                    h: mark.h / scale,
                })?;
            }
            marks.push((element.id.as_str(), mark, black));
        }
        if element.reverse {
            if let Some(trace) = &scene.trace {
                trace.extra_pass(width, height)?;
            }
            let mut overlay = Pixmap::new(width, height)
                .ok_or_else(|| FormatError::render(&element.id, "raster allocation failed"))?;
            draw(
                &mut overlay,
                item,
                transform,
                dpi,
                &mut scene.diagnostics,
                scene.trace.as_ref(),
            )?;
            for (index, (under, over)) in canvas
                .data_mut()
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(overlay.data().as_chunks::<4>().0)
                .enumerate()
            {
                if index.is_multiple_of(65_536)
                    && let Some(trace) = &scene.trace
                {
                    trace.check()?;
                }
                // Apply the premultiplied inversion mask independently per channel.
                for (channel, &mask) in under[..3].iter_mut().zip(over) {
                    let invert = u16::from(over[3] - mask);
                    let value = u16::from(*channel);
                    *channel =
                        ((value * (255 - invert) + (255 - value) * invert + 127) / 255) as u8;
                }
            }
        } else {
            draw(
                &mut canvas,
                item,
                transform,
                dpi,
                &mut scene.diagnostics,
                scene.trace.as_ref(),
            )?;
        }
        if let Some(trace) = &mut scene.trace {
            trace.capture(item, &canvas)?;
        }
    }
    if let Some(trace) = &mut scene.trace {
        trace.final_composite(&canvas)?;
    }
    Ok((canvas, marks))
}

pub(crate) fn render(scene: &mut Scene<'_>, dpi: Dpi) -> Result<Canvas, FormatError> {
    let (canvas, marks) = composite(scene, dpi)?;
    let (width, height) = (canvas.width(), canvas.height());
    let gray: Vec<u8> = canvas
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| pixel[0])
        .collect();
    // Check the final composite at the same threshold as Canvas::packed.
    for (id, mark, black) in marks {
        for y in mark.y as usize..(mark.y + mark.h) as usize {
            let start = y * width as usize + mark.x as usize;
            if gray[start..start + mark.w as usize]
                .iter()
                .any(|&v| (v < 128) != black)
            {
                return Err(FormatError::render(
                    id,
                    "thermal underline is obscured by other artwork",
                ));
            }
        }
    }
    Ok(Canvas {
        width,
        height,
        gray,
    })
}

fn thermal_mark(
    item: &Item<'_>,
    mark: Rect,
    dpi: Dpi,
    width: u32,
    height: u32,
) -> Result<Rect, FormatError> {
    let el = item.element;
    let scale = dot_scale(dpi);
    let fail = || {
        FormatError::render(
            &el.id,
            format!(
                "cannot preserve the underline at {} dpi; use a larger run, higher resolution or more space",
                dpi.get()
            ),
        )
    };
    // At most double the requested stroke, with the centre moved by at most half a dot.
    if el.reverse {
        return Err(FormatError::render(
            &el.id,
            "thermal underlines require a non-reversed text layer",
        ));
    }
    if mark.h * scale < 0.5 {
        return Err(fail());
    }
    let vertical = matches!(
        el.rotation,
        ir::Rotation::Degree90 | ir::Rotation::Degree270
    );
    let page = item.on_page(mark);
    let bounds = item.on_page(Rect {
        x: 0.,
        y: 0.,
        w: item.bounds.width.mm(),
        h: item.bounds.height.mm(),
    });
    let align = |start: f64, extent: f64, thickness: bool, low: f64, size: f64, limit: u32| {
        let (origin, length) = if thickness {
            let length = (extent * scale).round().max(1.);
            (
                ((start + extent / 2.) * scale - length / 2.).round(),
                length,
            )
        } else {
            // Keep the ends inside the run, including when it touches the box edge.
            let origin = (start * scale).ceil();
            (origin, ((start + extent) * scale).floor() - origin)
        };
        if length < 1.
            || origin < 0.
            || origin + length > f64::from(limit)
            || origin < low * scale
            || origin + length > (low + size) * scale
        {
            return Err(fail());
        }
        Ok((origin, length))
    };
    let (x, w) = align(page.x, page.w, vertical, bounds.x, bounds.w, width)?;
    let (y, h) = align(page.y, page.h, !vertical, bounds.y, bounds.h, height)?;
    Ok(Rect { x, y, w, h })
}

fn element_transform(item: &Item<'_>) -> Transform {
    let element = item.element;
    let angle = element.rotation.degrees() as f32;
    Transform::from_rotate(angle)
        .post_translate(item.bounds.x.mm() as f32, item.bounds.y.mm() as f32)
}

struct Pen<'a> {
    canvas: &'a mut Pixmap,
    transform: Transform,
    shade: u8,
}

impl Pen<'_> {
    fn paint(&self, antialias: bool) -> Paint<'static> {
        let mut paint = Paint {
            anti_alias: antialias,
            ..Paint::default()
        };
        paint.set_color_rgba8(self.shade, self.shade, self.shade, 255);
        paint
    }

    fn rect(&mut self, rect: Rect, antialias: bool) {
        if let Some(rect) = pixel_rect(rect) {
            self.canvas
                .fill_rect(rect, &self.paint(antialias), self.transform, None);
        }
    }

    fn path(&mut self, path: Option<Path>, style: ShapeStyle) {
        let Some(path) = path else { return };
        let paint = self.paint(true);
        if style.fill {
            self.canvas
                .fill_path(&path, &paint, FillRule::Winding, self.transform, None);
        }
        if style.stroke.mm() > 0.0 {
            let stroke = Stroke {
                width: style.stroke.mm() as f32,
                ..Stroke::default()
            };
            self.canvas
                .stroke_path(&path, &paint, &stroke, self.transform, None);
        }
    }

    // Both raster output and evidence replay the original contour sequence.
    // Only SVG/PDF split linked glyphs into a separate export mask.
    fn outline(&mut self, outline: &[crate::typography::Contour]) {
        for glyph in outline {
            paint_glyph(self, &glyph.curves);
        }
    }

    fn symbol(&mut self, mask: Rect, bars: &[Rect]) {
        self.shade = 255;
        self.rect(mask, false);
        self.shade = 0;
        for &bar in bars {
            self.rect(bar, false);
        }
    }

    fn text(
        &mut self,
        text: &str,
        x: f64,
        baseline: f64,
        size: f64,
        bold: bool,
        budget: Option<&EvidenceBudget<'_>>,
    ) -> Result<bool, FormatError> {
        let unit = size / 8.0;
        let mut substituted = false;
        for (index, c) in text.chars().enumerate() {
            if index.is_multiple_of(1024)
                && let Some(budget) = budget
            {
                budget.check()?;
            }
            let glyph = font8x8::BASIC_FONTS
                .get(c)
                .or_else(|| font8x8::LATIN_FONTS.get(c))
                .or_else(|| font8x8::GREEK_FONTS.get(c));
            substituted |= glyph.is_none();
            let glyph = glyph
                .or_else(|| font8x8::BASIC_FONTS.get('?'))
                .unwrap_or_default();
            for (row, bits) in glyph.into_iter().enumerate() {
                for col in 0..8 {
                    if bits & (1 << col) != 0 {
                        self.rect(
                            Rect {
                                x: x + (index as f64 * 0.62 + f64::from(col) * 0.62 / 8.0) * size,
                                y: baseline - size + row as f64 * unit,
                                w: unit * if bold { 0.83 } else { 0.62 },
                                h: unit,
                            },
                            false,
                        );
                    }
                }
            }
        }
        Ok(substituted)
    }
}

fn pixel_rect(rect: Rect) -> Option<PixelRect> {
    PixelRect::from_xywh(rect.x as f32, rect.y as f32, rect.w as f32, rect.h as f32)
}

/// Replay only the selected output on a transparent, dot-aligned crop using
/// exactly the same pen, layout and glyph paths as the actual compositor.
pub(crate) fn draw_mask(
    canvas: &mut Pixmap,
    item: &Item<'_>,
    dpi: Dpi,
    (left, top): (i32, i32),
    channel: BindingChannel,
    glyphs: Range<usize>,
    budget: &EvidenceBudget<'_>,
) -> Result<bool, FormatError> {
    let scale = dot_scale(dpi);
    let transform = element_transform(item)
        .post_scale(scale as f32, scale as f32)
        .post_translate(-(left as f32), -(top as f32));
    let mut pen = Pen {
        canvas,
        transform,
        shade: 0,
    };
    match (&item.resolved, channel) {
        (Resolved::Text(text, style), BindingChannel::Text) => {
            for (line, x, y) in text_lines(text, *style, item.bounds.width.mm()) {
                pen.text(&line, x, y, style.size.mm(), style.bold, Some(budget))?;
            }
            // One bitmap-font column must occupy at least one output dot.
            Ok(style.size.mm() * 0.62 * scale >= 8.)
        }
        (Resolved::ShapedText(outline), BindingChannel::Text) => {
            let Some(cell) = outline.get(glyphs) else {
                return Ok(false);
            };
            pen.outline(cell);
            Ok(!cell.is_empty())
        }
        (Resolved::Barcode { .. }, BindingChannel::Barcode) => {
            let layout = item.barcode(Some(dpi))?;
            pen.symbol(layout.symbol_area(), &layout.black);
            Ok(layout
                .black
                .iter()
                .all(|r| r.w * scale >= 0.999 && r.h * scale >= 0.999))
        }
        (Resolved::Barcode { .. }, BindingChannel::Caption) => {
            let Some((caption, x, y, size)) = item.barcode(Some(dpi))?.caption else {
                return Ok(false);
            };
            pen.text(caption, x, y, size, false, Some(budget))?;
            Ok(size * 0.62 * scale >= 8.)
        }
        _ => Ok(false),
    }
}

/// Only glyphs derived from local bytes are painted into the transparent mask.
/// Grid lines, underline rules and embedded faces remain vector paths.
pub(crate) fn linked_mask(
    outline: &crate::typography::Outline,
    w: f64,
    h: f64,
    remaining: &mut usize,
) -> Result<Option<Pixmap>, FormatError> {
    if !outline.iter().any(|g| g.linked) {
        return Ok(None);
    }
    let (width, height) = dimensions(w, h, Dpi::try_from(600)?)?;
    *remaining = remaining
        .checked_sub(width as usize * height as usize)
        .ok_or_else(|| FormatError::render("text", "600 dpi glyph mask limit exceeded"))?;
    let mut mask = Pixmap::new(width, height)
        .ok_or_else(|| FormatError::render("text", "glyph mask allocation failed"))?;
    let mut pen = Pen {
        canvas: &mut mask,
        shade: 0,
        transform: Transform::from_scale(
            (f64::from(width) / w) as f32,
            (f64::from(height) / h) as f32,
        ),
    };
    for glyph in outline.iter().filter(|g| g.linked) {
        paint_glyph(&mut pen, &glyph.curves);
    }
    Ok(Some(mask))
}

fn paint_glyph(pen: &mut Pen<'_>, curves: &[Curve]) {
    let mut path = PathBuilder::new();
    for curve in curves {
        match *curve {
            Curve::Move(x, y) => path.move_to(x as f32, y as f32),
            Curve::Line(x, y) => path.line_to(x as f32, y as f32),
            Curve::Cubic(points) => {
                let [x1, y1, x2, y2, x, y] = points.map(|v| v as f32);
                path.cubic_to(x1, y1, x2, y2, x, y);
            }
            Curve::Close => path.close(),
        }
    }
    pen.path(
        path.finish(),
        ShapeStyle {
            fill: true,
            stroke: ir::Length::ZERO,
        },
    );
}

fn draw(
    canvas: &mut Pixmap,
    item: &Item<'_>,
    transform: Transform,
    dpi: Dpi,
    diagnostics: &mut Vec<Diagnostic>,
    trace: Option<&Trace<'_>>,
) -> Result<(), FormatError> {
    let budget = trace.map(Trace::budget);
    let el = item.element;
    let shade = if el.ink == Ink::Black || el.reverse {
        0
    } else {
        255
    };
    let mut pen = Pen {
        canvas,
        transform,
        shade,
    };
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: el.bounds.width.mm(),
        h: el.bounds.height.mm(),
    };
    match &item.resolved {
        Resolved::Text(text, style) => {
            let mut substituted = false;
            for (line, x, y) in text_lines(text, *style, rect.w) {
                substituted |= pen.text(&line, x, y, style.size.mm(), style.bold, budget)?;
            }
            if substituted {
                diagnostics.push(Diagnostic::warning(
                    "raster_glyph",
                    &el.id,
                    "Unsupported bitmap-font characters were replaced with '?'.",
                ));
            }
        }
        Resolved::ShapedText(outline) => pen.outline(outline),
        Resolved::Barcode { .. } => {
            let layout = item.barcode(Some(dpi))?;
            pen.symbol(layout.mask, &layout.black);
            if let Some((caption, x, y, size)) = layout.caption
                && pen.text(caption, x, y, size, false, budget)?
            {
                diagnostics.push(Diagnostic::warning(
                    "raster_glyph",
                    &el.id,
                    "Unsupported caption characters were replaced with '?'.",
                ));
            }
        }
        Resolved::Other => match &el.content {
            Content::Rectangle { style } => {
                pen.path(pixel_rect(rect).map(PathBuilder::from_rect), *style)
            }
            Content::Ellipse { style } => {
                pen.path(pixel_rect(rect).and_then(PathBuilder::from_oval), *style)
            }
            Content::Line { end, stroke } => {
                let mut path = PathBuilder::new();
                path.move_to(0.0, 0.0);
                path.line_to(end.x.mm() as f32, end.y.mm() as f32);
                pen.path(
                    path.finish(),
                    ShapeStyle {
                        fill: false,
                        stroke: *stroke,
                    },
                );
            }
            Content::Vector { path, style } => {
                let mut builder = PathBuilder::new();
                for op in path {
                    match op {
                        PathOp::Move { to } => builder.move_to(to.x.mm() as f32, to.y.mm() as f32),
                        PathOp::Line { to } => builder.line_to(to.x.mm() as f32, to.y.mm() as f32),
                        PathOp::Cubic {
                            control1,
                            control2,
                            to,
                        } => builder.cubic_to(
                            control1.x.mm() as f32,
                            control1.y.mm() as f32,
                            control2.x.mm() as f32,
                            control2.y.mm() as f32,
                            to.x.mm() as f32,
                            to.y.mm() as f32,
                        ),
                        PathOp::Close => builder.close(),
                    }
                }
                pen.path(builder.finish(), *style);
            }
            Content::RgbRaster { width, height, rgb } => {
                let mut image = Pixmap::new(*width, *height)
                    .ok_or_else(|| FormatError::render(&el.id, "RGB allocation failed"))?;
                for (pixel, color) in image
                    .data_mut()
                    .chunks_exact_mut(4)
                    .zip(rgb.chunks_exact(3))
                {
                    pixel[..3].copy_from_slice(color);
                    pixel[3] = 255;
                }
                let scale = Transform::from_scale(
                    rect.w as f32 / *width as f32,
                    rect.h as f32 / *height as f32,
                );
                pen.canvas.draw_pixmap(
                    0,
                    0,
                    image.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    scale.post_concat(transform),
                    None,
                );
            }
            Content::Raster {
                width,
                height,
                grayscale,
            } => {
                // Coalesce equal samples on each scanline; nearest-neighbor keeps captured dots sharp.
                let w = rect.w / f64::from(*width);
                let h = rect.h / f64::from(*height);
                let mut runs = 0_usize;
                for (y, row) in grayscale.chunks_exact(*width as usize).enumerate() {
                    let mut x = 0;
                    for run in row.chunk_by(|a, b| a == b) {
                        if runs.is_multiple_of(4096)
                            && let Some(budget) = budget
                        {
                            budget.check()?;
                        }
                        runs += 1;
                        pen.shade = run[0];
                        pen.rect(
                            Rect {
                                x: x as f64 * w,
                                y: y as f64 * h,
                                w: run.len() as f64 * w,
                                h,
                            },
                            false,
                        );
                        x += run.len();
                    }
                }
            }
            _ => (),
        },
    }
    Ok(())
}

pub(crate) fn png_bytes(
    width: u32,
    height: u32,
    samples: &[u8],
    color: png::ColorType,
    dpi: Option<Dpi>,
) -> Result<Vec<u8>, FormatError> {
    encode_png(width, height, samples, color, dpi, None)
}

struct Artifact<'a> {
    bytes: Vec<u8>,
    trace: Option<&'a Trace<'a>>,
}

impl Write for Artifact<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(trace) = self.trace {
            trace
                .check_artifact(self.bytes.len().saturating_add(bytes.len()))
                .map_err(|_| io::Error::other("render interrupted"))?;
        }
        self.bytes.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode_png(
    width: u32,
    height: u32,
    samples: &[u8],
    color: png::ColorType,
    dpi: Option<Dpi>,
    trace: Option<&Trace<'_>>,
) -> Result<Vec<u8>, FormatError> {
    let mut output = Artifact {
        bytes: Vec::new(),
        trace,
    };
    let mut encoder = png::Encoder::new(&mut output, width, height);
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    if let Some(dpi) = dpi {
        let ppm = (dot_scale(dpi) * 1000.0).round() as u32;
        encoder.set_pixel_dims(Some(png::PixelDimensions {
            xppu: ppm,
            yppu: ppm,
            unit: png::Unit::Meter,
        }));
    }
    let mut writer = encoder
        .write_header()
        .map_err(|e| FormatError::render("PNG", e))?;
    writer
        .write_image_data(samples)
        .map_err(|e| FormatError::render("PNG", e))?;
    writer.finish().map_err(|e| FormatError::render("PNG", e))?;
    Ok(output.bytes)
}

pub(crate) fn read_png(
    bytes: &[u8],
    builder: &mut Builder,
    location: &str,
) -> Result<Content, FormatError> {
    decode_png(bytes, builder, location, false)
}

pub(crate) fn decode_png(
    bytes: &[u8],
    builder: &mut Builder,
    location: &str,
    preserve_rgb: bool,
) -> Result<Content, FormatError> {
    let format = builder.format;
    let error = |message: &str| FormatError::parse(format, location, message);
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| error(&e.to_string()))?;
    let info = reader.info();
    if u64::from(info.width) * u64::from(info.height) > MAX_PIXELS as u64 {
        return Err(error("embedded PNG exceeds supported dimensions"));
    }
    builder.reserve_raster(u64::from(info.width) * u64::from(info.height), location)?;
    let mut data = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or_else(|| error("invalid PNG dimensions"))?
    ];
    let info = reader
        .next_frame(&mut data)
        .map_err(|e| error(&e.to_string()))?;
    let bytes = &data[..info.buffer_size()];
    use png::ColorType::*;
    if preserve_rgb && info.color_type == Rgb {
        data.truncate(info.buffer_size());
        return Content::rgb_raster(info.width, info.height, data)
            .ok_or_else(|| error("unsupported RGB image dimensions"));
    }
    if info.color_type != Grayscale {
        builder.warn(
            "png_grayscale",
            location,
            "PNG color was converted to grayscale; any transparency was flattened onto white.",
        );
    }
    let grayscale = match info.color_type {
        Grayscale => bytes.to_vec(),
        GrayscaleAlpha => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| alpha(v[0], v[1]))
            .collect(),
        Rgb => bytes
            .as_chunks::<3>()
            .0
            .iter()
            .copied()
            .map(luminance)
            .collect(),
        Rgba => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&[r, g, b, a]| alpha(luminance([r, g, b]), a))
            .collect(),
        Indexed => return Err(error("indexed PNG was not expanded")),
    };
    Ok(Content::Raster {
        width: info.width,
        height: info.height,
        grayscale,
    })
}

pub(crate) fn luminance([r, g, b]: [u8; 3]) -> u8 {
    ((u32::from(r) * 2126 + u32::from(g) * 7152 + u32::from(b) * 722 + 5000) / 10_000) as u8
}

fn alpha(gray: u8, alpha: u8) -> u8 {
    255 - (((255 - u16::from(gray)) * u16::from(alpha) + 127) / 255) as u8
}
