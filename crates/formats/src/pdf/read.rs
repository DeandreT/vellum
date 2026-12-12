use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
};

use flate2::read::ZlibDecoder;
use ir::{Content, Ink, Length, MAX_PIXELS, PathOp, Point, ShapeStyle};
use lopdf::{
    Dictionary, Document, Object, ObjectId, Stream,
    content::{Content as PdfContent, Operation},
};

use crate::{
    FormatError, Imported, InputFormat, MAX_INPUT_BYTES,
    ingest::{Affine, Builder, bounds, mm, point, text_style, text_width},
    migration::REQUIRED_ARTWORK,
};

use super::PT_PER_MM;

pub(crate) fn import(bytes: &[u8], index: u32) -> Result<Imported, FormatError> {
    let error =
        |message: &str| FormatError::parse(InputFormat::Pdf, format!("page {index}"), message);
    let doc = Document::load_mem(bytes).map_err(|e| error(&e.to_string()))?;
    if doc.is_encrypted() || doc.trailer.has(b"Encrypt") {
        return Err(error("encrypted PDF templates are unsupported"));
    }
    let pages = doc.get_pages();
    let page = *pages.get(&index).ok_or_else(|| error("no such PDF page"))?;
    let inherited = ancestors(&doc, page).map_err(|message| error(&message))?;
    let property = |key| {
        inherited
            .iter()
            .find_map(|dict| dict.get_deref(key, &doc).ok())
    };
    let media = property(b"MediaBox")
        .and_then(box_coords)
        .ok_or_else(|| error("invalid MediaBox"))?;
    let crop = property(b"CropBox").and_then(box_coords).unwrap_or(media);
    let [l, b, r, t] = [
        media[0].max(crop[0]),
        media[1].max(crop[1]),
        media[2].min(crop[2]),
        media[3].min(crop[3]),
    ];
    let unit = property(b"UserUnit").and_then(number).unwrap_or(1.0) / PT_PER_MM;
    if !unit.is_finite() || unit <= 0.0 || l >= r || b >= t {
        return Err(error("invalid page size or UserUnit"));
    }
    let (w, h) = ((r - l) * unit, (t - b) * unit);
    let base = Affine {
        a: unit,
        d: -unit,
        e: -l * unit,
        f: t * unit,
        ..Affine::IDENTITY
    };
    let rotation = property(b"Rotate")
        .and_then(|v| v.as_i64().ok())
        .unwrap_or(0)
        .rem_euclid(360);
    let (w, h, transform) = match rotation {
        90 => (
            h,
            w,
            Affine {
                a: 0.0,
                b: 1.0,
                c: -1.0,
                d: 0.0,
                e: h,
                f: 0.0,
            },
        ),
        180 => (
            w,
            h,
            Affine {
                a: -1.0,
                d: -1.0,
                e: w,
                f: h,
                ..Affine::IDENTITY
            },
        ),
        270 => (
            h,
            w,
            Affine {
                a: 0.0,
                b: -1.0,
                c: 1.0,
                d: 0.0,
                e: 0.0,
                f: w,
            },
        ),
        _ => (w, h, Affine::IDENTITY),
    };
    let mut builder = Builder::new(InputFormat::Pdf, "Imported PDF", w, h)?;
    if rotation % 90 != 0 {
        builder.unsupported("page", "Non-orthogonal page rotation was ignored.");
    }
    if pages.len() > 1 {
        builder.warn(
            "pdf_page",
            "page",
            format!(
                "Imported page {index} of {}; other pages were omitted.",
                pages.len()
            ),
        );
    }
    if crop != media {
        builder.warn(
            "pdf_crop",
            "page",
            "Stock is the intersection of the MediaBox and CropBox.",
        );
    }
    if [b"TrimBox".as_slice(), b"BleedBox", b"ArtBox"]
        .into_iter()
        .any(|key| property(key).is_some())
    {
        builder.warn(
            "pdf_boxes",
            "page",
            "TrimBox, BleedBox or ArtBox was present; it does not change the visible page stock.",
        );
    }
    if inherited
        .first()
        .is_some_and(|page| page.has(b"Annots") || page.has(b"AA"))
        || doc
            .trailer
            .get_deref(b"Root", &doc)
            .ok()
            .and_then(|v| v.as_dict().ok())
            .is_some_and(|root| {
                [b"OpenAction".as_slice(), b"AA", b"Names", b"AcroForm"]
                    .into_iter()
                    .any(|key| root.has(key))
            })
    {
        builder.unsupported(
            "page",
            "Annotations, forms, attachments and document actions are not imported or executed.",
        );
    }
    let resources = property(b"Resources").and_then(|v| v.as_dict().ok());
    let data =
        page_content(&doc, &inherited, MAX_INPUT_BYTES).map_err(|message| error(&message))?;
    let operations = PdfContent::decode(&data)
        .map_err(|e| error(&e.to_string()))?
        .operations;
    Reader {
        builder: &mut builder,
        doc: &doc,
        resources,
        fonts: doc
            .get_page_fonts(page)
            .map_err(|e| error(&e.to_string()))?,
        graphics: Graphics {
            matrix: transform.concat(base),
            ..Graphics::default()
        },
        stack: Vec::new(),
        path: Vec::new(),
        current: Point::default(),
        start: Point::default(),
        text: Text::default(),
        seen: BTreeSet::new(),
    }
    .read(operations)?;
    Ok(builder.finish())
}

fn ancestors(doc: &Document, mut page: ObjectId) -> Result<Vec<&Dictionary>, String> {
    let mut ancestors = Vec::new();
    let mut seen = BTreeSet::new();
    loop {
        if !seen.insert(page) || seen.len() > 128 {
            return Err("cyclic or excessively deep PDF page hierarchy".into());
        }
        let dictionary = doc.get_dictionary(page).map_err(|e| e.to_string())?;
        ancestors.push(dictionary);
        match dictionary.get(b"Parent") {
            Ok(parent) => page = parent.as_reference().map_err(|e| e.to_string())?,
            Err(_) => return Ok(ancestors),
        }
    }
}

fn page_content(
    doc: &Document,
    inherited: &[&Dictionary],
    limit: usize,
) -> Result<Vec<u8>, String> {
    let Some(content) = inherited
        .first()
        .and_then(|dict| dict.get_deref(b"Contents", doc).ok())
    else {
        return Ok(Vec::new());
    };
    let streams = content
        .as_array()
        .map_or_else(|_| std::slice::from_ref(content), Vec::as_slice);
    let mut data = Vec::new();
    for stream in streams {
        let (_, stream) = doc.dereference(stream).map_err(|e| e.to_string())?;
        let stream = stream.as_stream().map_err(|e| e.to_string())?;
        let bytes = stream_bytes(stream, limit.saturating_sub(data.len()))?;
        data.extend(bytes);
        data.push(b'\n');
    }
    Ok(data)
}

fn stream_bytes(stream: &Stream, limit: usize) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    if !stream.dict.has(b"Filter") {
        if stream.content.len() > limit {
            return Err("PDF stream exceeds limit".into());
        }
        return Ok(stream.content.clone());
    }
    let filters = stream.filters().map_err(|e| e.to_string())?;
    if filters.as_slice() != [b"FlateDecode"] || stream.dict.has(b"DecodeParms") {
        return Err("only unfiltered or plain Flate PDF streams are supported".into());
    }
    ZlibDecoder::new(stream.content.as_slice())
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() > limit {
        return Err("PDF stream exceeds limit".into());
    }
    Ok(data)
}

fn number(value: &Object) -> Option<f64> {
    match value {
        Object::Integer(value) => Some(*value as f64),
        Object::Real(value) if value.is_finite() => Some(f64::from(*value)),
        _ => None,
    }
}

fn nums<const N: usize>(values: &[Object]) -> Option<[f64; N]> {
    let mut out = [0.0; N];
    if values.len() != N {
        return None;
    }
    for (dst, src) in out.iter_mut().zip(values) {
        *dst = number(src)?;
    }
    Some(out)
}

fn box_coords(value: &Object) -> Option<[f64; 4]> {
    nums(value.as_array().ok()?)
}

fn affine([a, b, c, d, e, f]: [f64; 6]) -> Affine {
    Affine { a, b, c, d, e, f }
}

#[derive(Clone)]
struct Graphics {
    matrix: Affine,
    fill: Ink,
    stroke: Ink,
    width: f64,
    reverse: bool,
    text: TextStyle,
}

impl Default for Graphics {
    fn default() -> Self {
        Self {
            matrix: Affine::IDENTITY,
            fill: Ink::Black,
            stroke: Ink::Black,
            width: 1.0,
            reverse: false,
            text: TextStyle::default(),
        }
    }
}

struct Text {
    matrix: Affine,
    line: Affine,
}

#[derive(Clone)]
struct TextStyle {
    font: Vec<u8>,
    size: f64,
    leading: f64,
}

impl Default for Text {
    fn default() -> Self {
        Self {
            matrix: Affine::IDENTITY,
            line: Affine::IDENTITY,
        }
    }
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font: Vec::new(),
            size: 12.0,
            leading: 0.0,
        }
    }
}

struct Reader<'a, 'b> {
    builder: &'a mut Builder,
    doc: &'b Document,
    resources: Option<&'b Dictionary>,
    fonts: BTreeMap<Vec<u8>, &'b Dictionary>,
    graphics: Graphics,
    stack: Vec<Graphics>,
    path: Vec<PathOp>,
    current: Point,
    start: Point,
    text: Text,
    seen: BTreeSet<String>,
}

impl<'b> Reader<'_, 'b> {
    fn read(&mut self, operations: Vec<Operation>) -> Result<(), FormatError> {
        for op in &operations {
            let args = op.operands.as_slice();
            let tag = op.operator.as_str();
            let invalid = || FormatError::parse(InputFormat::Pdf, tag, "invalid operands");
            let matrix = self.graphics.matrix;
            let p = |x, y| {
                let (x, y) = matrix.apply(x, y);
                point(x, y)
            };
            match tag {
                "q" => self.stack.push(self.graphics.clone()),
                "Q" => self.graphics = self.stack.pop().ok_or_else(invalid)?,
                "cm" => {
                    self.graphics.matrix = matrix.concat(affine(nums(args).ok_or_else(invalid)?))
                }
                "g" | "G" => {
                    let [gray] = nums(args).ok_or_else(invalid)?;
                    if gray != 0.0 && gray != 1.0 {
                        self.warn_once(tag, "Intermediate gray paint was converted to monochrome.");
                    }
                    let ink = if gray >= 0.5 { Ink::White } else { Ink::Black };
                    if tag == "g" {
                        self.graphics.fill = ink;
                    } else {
                        self.graphics.stroke = ink;
                    }
                }
                "rg" | "RG" | "k" | "K" => {
                    let white = if tag.eq_ignore_ascii_case("rg") {
                        let [r, g, b] = nums(args).ok_or_else(invalid)?;
                        r * 0.2126 + g * 0.7152 + b * 0.0722 >= 0.5
                    } else {
                        let [c, m, y, k] = nums(args).ok_or_else(invalid)?;
                        (c + m + y) / 3.0 + k < 0.5
                    };
                    self.warn_once(tag, "Color paint was converted to monochrome.");
                    let ink = if white { Ink::White } else { Ink::Black };
                    if tag == "rg" || tag == "k" {
                        self.graphics.fill = ink;
                    } else {
                        self.graphics.stroke = ink;
                    }
                }
                "gs" => {
                    let name = args
                        .first()
                        .and_then(|v| v.as_name().ok())
                        .ok_or_else(invalid)?;
                    let state = self
                        .resource(b"ExtGState", name)
                        .and_then(|v| v.as_dict().ok());
                    if state.is_some_and(|v| {
                        v.len() == 2
                            && v.get(b"BM").and_then(Object::as_name).ok() == Some(b"Difference")
                    }) {
                        self.graphics.reverse = true;
                    } else {
                        self.warn_once(tag, "Extended graphics state was not applied.");
                    }
                }
                // Only this miter limit is reproduced by the vector renderers.
                "M" if nums(args) == Some([4.0]) => (),
                "w" => {
                    let [w] = nums(args).ok_or_else(invalid)?;
                    self.graphics.width = w;
                }
                "m" | "l" => {
                    let [x, y] = nums(args).ok_or_else(invalid)?;
                    let to = p(x, y)?;
                    self.current = to;
                    if tag == "m" {
                        self.start = to;
                        self.path.push(PathOp::Move { to });
                    } else {
                        self.path.push(PathOp::Line { to });
                    }
                }
                "c" | "v" | "y" => {
                    let (control1, control2, to) = if tag == "c" {
                        let [x1, y1, x2, y2, x, y] = nums(args).ok_or_else(invalid)?;
                        (p(x1, y1)?, p(x2, y2)?, p(x, y)?)
                    } else {
                        let [a, b, x, y] = nums(args).ok_or_else(invalid)?;
                        let to = p(x, y)?;
                        if tag == "v" {
                            (self.current, p(a, b)?, to)
                        } else {
                            (p(a, b)?, to, to)
                        }
                    };
                    self.path.push(PathOp::Cubic {
                        control1,
                        control2,
                        to,
                    });
                    self.current = to;
                }
                "re" => {
                    let [x, y, w, h] = nums(args).ok_or_else(invalid)?;
                    let start = p(x, y)?;
                    self.path.extend([
                        PathOp::Move { to: start },
                        PathOp::Line { to: p(x + w, y)? },
                        PathOp::Line {
                            to: p(x + w, y + h)?,
                        },
                        PathOp::Line { to: p(x, y + h)? },
                        PathOp::Close,
                    ]);
                    self.start = start;
                    self.current = start;
                }
                "h" => {
                    self.path.push(PathOp::Close);
                    self.current = self.start;
                }
                "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "S" | "s" => self.paint(tag)?,
                "n" => self.path.clear(),
                "BT" => {
                    self.text.matrix = Affine::IDENTITY;
                    self.text.line = Affine::IDENTITY;
                }
                "ET" | "EMC" | "BMC" | "BDC" | "MP" | "DP" => (),
                "Tf" => {
                    let [font, size] = args else {
                        return Err(invalid());
                    };
                    self.graphics.text.font = font.as_name().map_err(|_| invalid())?.to_vec();
                    self.graphics.text.size = number(size).ok_or_else(invalid)?;
                }
                "Tm" => {
                    self.text.matrix = affine(nums(args).ok_or_else(invalid)?);
                    self.text.line = self.text.matrix;
                }
                "Td" | "TD" => {
                    let [x, y] = nums(args).ok_or_else(invalid)?;
                    if tag == "TD" {
                        self.graphics.text.leading = -y;
                    }
                    self.move_line(x, y);
                }
                "TL" => {
                    let [leading] = nums(args).ok_or_else(invalid)?;
                    self.graphics.text.leading = leading;
                }
                "T*" => self.move_line(0.0, -self.graphics.text.leading),
                "Tj" | "'" | "\"" => {
                    if tag != "Tj" {
                        self.move_line(0.0, -self.graphics.text.leading);
                    }
                    if tag == "\"" {
                        self.warn_once(tag, "Custom text spacing was approximated.");
                    }
                    let bytes = args
                        .last()
                        .and_then(|v| v.as_str().ok())
                        .ok_or_else(invalid)?;
                    self.show(bytes)?;
                }
                "TJ" => {
                    let array = args
                        .first()
                        .and_then(|v| v.as_array().ok())
                        .ok_or_else(invalid)?;
                    for item in array {
                        match item {
                            Object::String(bytes, _) => self.show(bytes)?,
                            _ => self.advance(
                                -number(item).ok_or_else(invalid)? / 1000.0
                                    * self.graphics.text.size,
                            ),
                        }
                    }
                }
                "Do" => {
                    let name = args
                        .first()
                        .and_then(|v| v.as_name().ok())
                        .ok_or_else(invalid)?;
                    self.image(name)?;
                }
                _ => self.warn_once(
                    tag,
                    "PDF operator was not applied to the reconstructed template.",
                ),
            }
        }
        Ok(())
    }

    fn warn_once(&mut self, location: &str, message: &str) {
        if self.seen.insert(location.to_owned()) {
            self.builder.unsupported(location, message);
        }
    }

    fn resource(&self, class: &[u8], name: &[u8]) -> Option<&'b Object> {
        self.resources?
            .get_deref(class, self.doc)
            .ok()?
            .as_dict()
            .ok()?
            .get_deref(name, self.doc)
            .ok()
    }

    fn paint(&mut self, tag: &str) -> Result<(), FormatError> {
        let mut path = std::mem::take(&mut self.path);
        if path.len() < 2 || !matches!(path.first(), Some(PathOp::Move { .. })) {
            return Ok(());
        }
        if matches!(tag, "s" | "b" | "b*") {
            path.push(PathOp::Close);
        }
        if tag.ends_with('*') {
            self.warn_once(tag, "Even-odd path fill converted to nonzero winding.");
        }
        let fill = !matches!(tag, "S" | "s");
        let stroke = if matches!(tag, "f" | "F" | "f*") {
            Length::ZERO
        } else {
            mm(
                (self.graphics.width * self.graphics.matrix.a.hypot(self.graphics.matrix.b))
                    .max(0.05),
            )?
        };
        if fill && stroke > Length::ZERO && self.graphics.fill != self.graphics.stroke {
            self.warn_once(tag, "Separate stroke and fill colors were unified.");
        }
        let element = self.builder.path(path, ShapeStyle { fill, stroke })?;
        element.ink = if fill {
            self.graphics.fill
        } else {
            self.graphics.stroke
        };
        element.reverse = self.graphics.reverse;
        Ok(())
    }

    fn move_line(&mut self, x: f64, y: f64) {
        self.text.line = self.text.line.concat(Affine {
            e: x,
            f: y,
            ..Affine::IDENTITY
        });
        self.text.matrix = self.text.line;
    }

    fn advance(&mut self, dx: f64) {
        self.text.matrix = self.text.matrix.concat(Affine {
            e: dx,
            ..Affine::IDENTITY
        });
    }

    fn show(&mut self, bytes: &[u8]) -> Result<(), FormatError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let font = self.fonts.get(&self.graphics.text.font).copied();
        let name = font
            .and_then(|f| f.get(b"BaseFont").ok())
            .and_then(|v| v.as_name().ok())
            .unwrap_or(b"unknown");
        let text = match font.and_then(|f| f.get_font_encoding(self.doc).ok()) {
            Some(encoding) => Document::decode_text(&encoding, bytes).ok(),
            None => None,
        };
        let Some(text) = text else {
            self.warn_once("font encoding", "Text with unknown encoding was omitted.");
            return Ok(());
        };
        if !name.starts_with(b"Courier") {
            self.warn_once("font metrics", "Text font and character advances were approximated with built-in monospaced metrics.");
        }
        let baseline = self.graphics.matrix.concat(self.text.matrix);
        let text_frame = baseline.concat(Affine {
            d: -1.0,
            ..Affine::IDENTITY
        });
        let Some(rotation) = text_frame.rotation() else {
            self.warn_once(
                "text transform",
                "Mirrored or non-orthogonal text was omitted.",
            );
            return Ok(());
        };
        let font_size = self.graphics.text.size;
        let size = font_size * baseline.c.hypot(baseline.d);
        if size <= 0.0 {
            return Ok(());
        }
        let (x, y) = baseline.apply(0.0, font_size);
        let mut style = text_style(size)?;
        style.bold = name.windows(4).any(|w| w == b"Bold");
        let width = text_width(&text, size);
        let advance = text.chars().count() as f64 * font_size * 0.6;
        let el = self.builder.push(
            bounds(x, y, width, size * 1.2)?,
            Content::Text { text, style },
        );
        el.rotation = rotation;
        el.ink = self.graphics.fill;
        el.reverse = self.graphics.reverse;
        self.advance(advance);
        Ok(())
    }

    fn image(&mut self, name: &[u8]) -> Result<(), FormatError> {
        let location = format!("/{}", String::from_utf8_lossy(name));
        let Some(stream) = self
            .resource(b"XObject", name)
            .and_then(|v| v.as_stream().ok())
        else {
            self.warn_once("Do", "Missing or unsupported external object.");
            return Ok(());
        };
        let dict = &stream.dict;
        let prop = |key| dict.get(key).ok();
        let subtype = dict
            .get_deref(b"Subtype", self.doc)
            .and_then(Object::as_name)
            .ok();
        if subtype != Some(b"Image") {
            self.warn_once("Do image", "Non-image PDF external objects were omitted.");
            return Ok(());
        }
        let dimensions = prop(b"Width")
            .and_then(|v| v.as_i64().ok())
            .zip(prop(b"Height").and_then(|v| v.as_i64().ok()));
        let color = prop(b"ColorSpace").and_then(|v| v.as_name().ok());
        let t = self.graphics.matrix.concat(Affine {
            d: -1.0,
            f: 1.0,
            ..Affine::IDENTITY
        });
        let depth = prop(b"BitsPerComponent").and_then(|v| v.as_i64().ok());
        let packed_gray = color == Some(b"DeviceGray") && depth == Some(1);
        let channels = match (color, depth) {
            (Some(b"DeviceGray"), Some(1 | 8)) => 1,
            (Some(b"DeviceRGB"), Some(8)) => 3,
            _ => 0,
        };
        let decode = prop(b"Decode");
        let polarity = decode.and_then(|v| nums::<2>(v.as_array().ok()?));
        let invert = packed_gray && polarity == Some([1.0, 0.0]);
        let standard_decode =
            decode.is_none() || packed_gray && (invert || polarity == Some([0.0, 1.0]));
        let Some(((w, h), rotation)) = dimensions.zip(t.rotation()).filter(|((w, h), _)| {
            *w > 0
                && *h > 0
                && w.saturating_mul(*h) <= MAX_PIXELS as i64
                && channels != 0
                && standard_decode
                && prop(b"ImageMask").is_none_or(|v| v.as_bool().ok() == Some(false))
                && ![b"Mask".as_slice(), b"SMask"]
                    .into_iter()
                    .any(|key| dict.has(key))
        }) else {
            self.builder.migration_blocker(
                REQUIRED_ARTWORK,
                location,
                "Only unmasked 1-bit gray or 8-bit gray/RGB images with orthogonal transforms can be recovered.",
            );
            return Ok(());
        };
        self.builder.reserve_raster((w * h) as u64, &location)?;
        let row_bytes = if packed_gray {
            (w as usize).div_ceil(8)
        } else {
            w as usize * channels
        };
        let limit = row_bytes * h as usize;
        let bytes = match stream_bytes(stream, limit) {
            Ok(bytes) if bytes.len() == limit => bytes,
            _ => {
                self.builder.migration_blocker(
                    REQUIRED_ARTWORK,
                    location,
                    "Image compression or byte length was unsupported.",
                );
                return Ok(());
            }
        };
        let grayscale = if packed_gray {
            let mut pixels = Vec::with_capacity((w * h) as usize);
            for row in bytes.chunks_exact(row_bytes) {
                for x in 0..w as usize {
                    let one = row[x / 8] & (0x80 >> (x % 8)) != 0;
                    pixels.push(if one ^ invert { 255 } else { 0 });
                }
            }
            pixels
        } else if channels == 1 {
            bytes
        } else {
            self.builder.warn(
                "pdf_image_color",
                &location,
                "RGB image converted to grayscale.",
            );
            bytes
                .as_chunks::<3>()
                .0
                .iter()
                .copied()
                .map(crate::raster::luminance)
                .collect()
        };
        let el = self.builder.push(
            bounds(t.e, t.f, t.a.hypot(t.b), t.c.hypot(t.d))?,
            Content::Raster {
                width: w as u32,
                height: h as u32,
                grayscale,
            },
        );
        if packed_gray {
            el.name = location;
        }
        el.rotation = rotation;
        el.reverse = self.graphics.reverse;
        if el.reverse
            && let Content::Raster { grayscale, .. } = &mut el.content
        {
            for pixel in grayscale {
                *pixel = 255 - *pixel;
            }
        }
        Ok(())
    }
}
