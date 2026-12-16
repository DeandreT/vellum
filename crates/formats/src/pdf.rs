mod budget;
mod read;

use std::collections::{BTreeMap, BTreeSet};

use encoding_rs::WINDOWS_1252;
use ir::{Content, Ink, PathOp, Sha256Digest, ShapeStyle};
use lopdf::{
    Dictionary, Document, Object, ObjectId, Stream,
    content::{Content as PdfContent, Operation},
    dictionary,
};

use crate::{
    Diagnostic, FormatError,
    scene::{Rect, Resolved, Scene, text_lines},
    typography::Curve,
};

pub(crate) use read::import;

use budget::{Budget, LimitedOutput};

const PT_PER_MM: f64 = 72.0 / 25.4;
pub(crate) const MAX_BATCH_RECORDS: usize = 4096;

fn real(value: f64) -> Object {
    Object::Real(value as f32)
}

pub(crate) fn export(scene: &mut Scene<'_>) -> Result<Vec<u8>, FormatError> {
    let mut pdf = Pdf::new();
    let mut page = pdf.page(scene.width, scene.height)?;
    pdf.paint(&mut page, scene, None)?;
    pdf.add_page(page)?;
    pdf.finish()
}

pub(crate) struct Pdf<'a> {
    doc: Document,
    pages: lopdf::ObjectId,
    fonts: Dictionary,
    kids: Vec<Object>,
    sheet: Option<SheetPdf<'a>>,
}

struct SheetPdf<'a> {
    budget: Budget,
    output_limit: usize,
    images: BTreeMap<(u32, u32, bool, String), ObjectId>,
    // The same template layer is painted repeatedly. Retain its original slice
    // so a cache hit doesn't hash those pixels again or confuse later artwork.
    by_layer: BTreeMap<&'a str, (Image<'a>, ObjectId)>,
}

impl<'a> Pdf<'a> {
    pub fn new() -> Self {
        let mut doc = Document::with_version("1.4");
        let pages = doc.new_object_id();
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", catalog);
        let mut fonts = Dictionary::new();
        for (name, font) in [("F0", "Courier"), ("F1", "Courier-Bold")] {
            let id = doc.add_object(dictionary! {
                "Type" => "Font", "Subtype" => "Type1", "BaseFont" => font, "Encoding" => "WinAnsiEncoding"
            });
            fonts.set(name, id);
        }
        Self {
            doc,
            pages,
            fonts,
            kids: Vec::new(),
            sheet: None,
        }
    }

    pub(crate) fn for_batch() -> Self {
        Self::bounded_batch(budget::WORK_BYTES, budget::OUTPUT_BYTES)
    }

    pub(crate) fn bounded_batch(work: usize, output: usize) -> Self {
        let mut pdf = Self::new();
        pdf.sheet = Some(SheetPdf {
            budget: Budget::new(work),
            output_limit: output,
            images: BTreeMap::new(),
            by_layer: BTreeMap::new(),
        });
        pdf
    }

    pub(crate) fn charge(&self, bytes: usize) -> Result<(), FormatError> {
        self.sheet
            .as_ref()
            .map_or(Ok(()), |sheet| sheet.budget.spend(bytes))
    }

    pub(crate) fn page(&self, width: f64, height: f64) -> Result<Page, FormatError> {
        self.charge(2048)?;
        Page::new(
            width,
            height,
            self.sheet.as_ref().map(|sheet| sheet.budget.clone()),
        )
    }

    pub fn paint(
        &mut self,
        page: &mut Page,
        scene: &mut Scene<'a>,
        origin: Option<ir::Point>,
    ) -> Result<(), FormatError> {
        let pdf = &mut page.writer;
        if let Some(origin) = origin {
            pdf.op("q", vec![])?;
            pdf.nums("cm", &[1.0, 0.0, 0.0, 1.0, origin.x.mm(), origin.y.mm()])?;
            pdf.rect(Rect {
                x: 0.0,
                y: 0.0,
                w: scene.width,
                h: scene.height,
            })?;
            pdf.op("W", vec![])?;
            pdf.op("n", vec![])?;
        }
        paint_items(self, &mut page.images, pdf, scene)?;
        if origin.is_some() {
            pdf.op("Q", vec![])?;
        }
        Ok(())
    }

    pub fn add_page(&mut self, mut page: Page) -> Result<(), FormatError> {
        page.writer.op("Q", vec![])?;
        let content = PdfContent {
            operations: page.writer.operations,
        }
        .encode()
        .map_err(|e| FormatError::render("PDF", e))?;
        let content = self.doc.add_object(Stream::new(Dictionary::new(), content));
        let resources = dictionary! {
            "Font" => self.fonts.clone(), "XObject" => page.images,
            "ExtGState" => dictionary! { "Reverse" => dictionary! { "Type" => "ExtGState", "BM" => "Difference" } },
        };
        let page = self.doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => self.pages, "Contents" => content, "Resources" => resources,
            "MediaBox" => vec![real(0.0), real(0.0), real(page.width * PT_PER_MM), real(page.height * PT_PER_MM)],
        });
        self.kids.push(Object::Reference(page));
        Ok(())
    }

    pub fn finish(mut self) -> Result<Vec<u8>, FormatError> {
        let count = self.kids.len() as i64;
        self.doc.objects.insert(
            self.pages,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => self.kids, "Count" => count
            }),
        );
        if let Some(sheet) = self.sheet {
            let mut output = LimitedOutput {
                bytes: Vec::new(),
                limit: sheet.output_limit,
            };
            self.doc
                .save_to(&mut output)
                .map_err(|e| FormatError::render("PDF", e))?;
            return Ok(output.bytes);
        }
        let mut bytes = Vec::new();
        self.doc
            .save_to(&mut bytes)
            .map_err(|e| FormatError::render("PDF", e))?;
        Ok(bytes)
    }
}

pub(crate) struct Page {
    writer: Writer,
    width: f64,
    height: f64,
    images: Dictionary,
}

impl Page {
    fn new(width: f64, height: f64, budget: Option<Budget>) -> Result<Self, FormatError> {
        let mut writer = Writer {
            operations: Vec::new(),
            budget,
        };
        writer.op("q", vec![])?;
        writer.nums(
            "cm",
            &[PT_PER_MM, 0.0, 0.0, -PT_PER_MM, 0.0, height * PT_PER_MM],
        )?;
        writer.nums("g", &[1.0])?;
        writer.rect(Rect {
            x: 0.0,
            y: 0.0,
            w: width,
            h: height,
        })?;
        writer.op("f", vec![])?;
        Ok(Self {
            writer,
            width,
            height,
            images: Dictionary::new(),
        })
    }
}

#[derive(Clone, Copy)]
struct Image<'a> {
    rgb: bool,
    width: u32,
    height: u32,
    reverse: bool,
    pixels: &'a [u8],
}

impl<'a> Image<'a> {
    fn same_source(self, other: Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.reverse == other.reverse
            && std::ptr::eq(self.pixels, other.pixels)
    }

    fn resource(self, pdf: &mut Pdf<'a>, layer: &'a str) -> Result<ObjectId, FormatError> {
        let Some(sheet) = &mut pdf.sheet else {
            return self.insert(&mut pdf.doc, layer);
        };
        if let Some(&(image, object)) = sheet.by_layer.get(layer)
            && self.same_source(image)
        {
            return Ok(object);
        }
        let key = (
            self.width,
            self.height,
            self.reverse,
            Sha256Digest::of(self.pixels).into(),
        );
        let object = if let Some(&object) = sheet.images.get(&key) {
            object
        } else {
            // Reserve for the pixels and the compressor's growing output buffer.
            sheet.budget.spend(self.pixels.len() * 3 + 1024)?;
            let object = self.insert(&mut pdf.doc, layer)?;
            sheet.images.insert(key, object);
            object
        };
        sheet.by_layer.insert(layer, (self, object));
        Ok(object)
    }

    fn insert(self, doc: &mut Document, layer: &str) -> Result<ObjectId, FormatError> {
        let bytes = if self.reverse {
            self.pixels.iter().map(|gray| 255 - gray).collect()
        } else {
            self.pixels.to_vec()
        };
        let mut stream = Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "Width" => i64::from(self.width), "Height" => i64::from(self.height),
                "ColorSpace" => if self.rgb { "DeviceRGB" } else { "DeviceGray" }, "BitsPerComponent" => 8
            },
            bytes,
        );
        stream
            .compress()
            .map_err(|e| FormatError::render(layer, e))?;
        Ok(doc.add_object(stream))
    }
}

fn paint_items<'a>(
    document: &mut Pdf<'a>,
    images: &mut Dictionary,
    pdf: &mut Writer,
    scene: &mut Scene<'a>,
) -> Result<(), FormatError> {
    let mut substituted = BTreeSet::new();
    let mut remaining = ir::MAX_PIXELS;
    for item in &scene.items {
        let el = item.element;
        let (w, h) = (el.bounds.width.mm(), el.bounds.height.mm());
        let color = if el.ink == Ink::White || el.reverse {
            1.0
        } else {
            0.0
        };
        let (sin, cos) = (f64::from(el.rotation.degrees())).to_radians().sin_cos();
        pdf.op("q", vec![])?;
        pdf.nums(
            "cm",
            &[cos, sin, -sin, cos, item.bounds.x.mm(), item.bounds.y.mm()],
        )?;
        pdf.nums("g", &[color])?;
        pdf.nums("G", &[color])?;
        if el.reverse {
            pdf.op("gs", vec![Object::Name(b"Reverse".to_vec())])?;
        }
        match &item.resolved {
            Resolved::Text(value, style) => {
                document.charge(value.len().saturating_mul(8))?;
                for (line, x, y) in text_lines(value, *style, w) {
                    if pdf.text(&line, x, y, style.size.mm(), style.bold)? {
                        substituted.insert(&el.id);
                    }
                }
            }
            Resolved::ShapedText(outline) => {
                if let Some(mask) = crate::raster::linked_mask(outline, w, h, &mut remaining)? {
                    let len = mask.pixels().len();
                    document.charge(len * 6)?;
                    let image = |bytes| {
                        Stream::new(
                            dictionary! {
                                "Type" => "XObject", "Subtype" => "Image",
                                "Width" => i64::from(mask.width()), "Height" => i64::from(mask.height()),
                                "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8
                            },
                            bytes,
                        )
                    };
                    let mut alpha = image(mask.pixels().iter().map(|p| p.alpha()).collect());
                    alpha
                        .compress()
                        .map_err(|e| FormatError::render(&el.id, e))?;
                    let mut ink = image(vec![(color * 255.) as u8; len]);
                    ink.dict
                        .set("SMask", Object::Reference(document.doc.add_object(alpha)));
                    ink.compress().map_err(|e| FormatError::render(&el.id, e))?;
                    let name = format!("Glyph{}", images.len());
                    images.set(
                        name.as_str(),
                        Object::Reference(document.doc.add_object(ink)),
                    );
                    pdf.op("q", vec![])?;
                    pdf.nums("cm", &[w, 0., 0., -h, 0., h])?;
                    pdf.op("Do", vec![Object::Name(name.into_bytes())])?;
                    pdf.op("Q", vec![])?;
                }
                for glyph in outline.iter().filter(|g| !g.linked) {
                    for curve in &glyph.curves {
                        match *curve {
                            Curve::Move(x, y) => pdf.nums("m", &[x, y]),
                            Curve::Line(x, y) => pdf.nums("l", &[x, y]),
                            Curve::Cubic(points) => pdf.nums("c", &points),
                            Curve::Close => pdf.op("h", vec![]),
                        }?;
                    }
                    pdf.op("f", vec![])?;
                }
            }
            Resolved::Barcode { .. } => {
                let layout = item.barcode(None)?;
                if !el.reverse {
                    pdf.nums("g", &[1.0])?;
                    pdf.rect(layout.mask)?;
                    pdf.op("f", vec![])?;
                    pdf.nums("g", &[0.0])?;
                }
                for bar in layout.black {
                    pdf.rect(bar)?;
                }
                pdf.op("f", vec![])?;
                if let Some((value, x, y, size)) = layout.caption
                    && pdf.text(value, x, y, size, false)?
                {
                    substituted.insert(&el.id);
                }
            }
            Resolved::Other => match &el.content {
                Content::Rectangle { style } => {
                    pdf.rect(Rect {
                        x: 0.0,
                        y: 0.0,
                        w,
                        h,
                    })?;
                    pdf.paint(*style)?;
                }
                Content::Ellipse { style } => {
                    let (x, y) = (w / 2.0, h / 2.0);
                    let (cx, cy) = (x * 0.552_284_749_83, y * 0.552_284_749_83);
                    pdf.nums("m", &[w, y])?;
                    pdf.nums("c", &[w, y + cy, x + cx, h, x, h])?;
                    pdf.nums("c", &[x - cx, h, 0.0, y + cy, 0.0, y])?;
                    pdf.nums("c", &[0.0, y - cy, x - cx, 0.0, x, 0.0])?;
                    pdf.nums("c", &[x + cx, 0.0, w, y - cy, w, y])?;
                    pdf.op("h", vec![])?;
                    pdf.paint(*style)?;
                }
                Content::Line { end, stroke } => {
                    pdf.nums("m", &[0.0, 0.0])?;
                    pdf.nums("l", &[end.x.mm(), end.y.mm()])?;
                    pdf.paint(ShapeStyle {
                        fill: false,
                        stroke: *stroke,
                    })?;
                }
                Content::Vector { path, style } => {
                    if style.stroke.mm() > 0.0 {
                        // Match SVG and tiny-skia at acute joins (PDF defaults to 10).
                        pdf.nums("M", &[4.0])?;
                    }
                    for op in path {
                        match op {
                            PathOp::Move { to } => pdf.nums("m", &[to.x.mm(), to.y.mm()]),
                            PathOp::Line { to } => pdf.nums("l", &[to.x.mm(), to.y.mm()]),
                            PathOp::Cubic {
                                control1,
                                control2,
                                to,
                            } => pdf.nums(
                                "c",
                                &[
                                    control1.x.mm(),
                                    control1.y.mm(),
                                    control2.x.mm(),
                                    control2.y.mm(),
                                    to.x.mm(),
                                    to.y.mm(),
                                ],
                            ),
                            PathOp::Close => pdf.op("h", vec![]),
                        }?;
                    }
                    pdf.paint(*style)?;
                }
                Content::Raster {
                    width,
                    height,
                    grayscale: pixels,
                }
                | Content::RgbRaster {
                    width,
                    height,
                    rgb: pixels,
                } => {
                    let image = Image {
                        rgb: matches!(el.content, Content::RgbRaster { .. }),
                        width: *width,
                        height: *height,
                        pixels,
                        reverse: el.reverse,
                    };
                    let object = image.resource(document, &el.id)?;
                    let name = if document.sheet.is_some() {
                        format!("Im{}", object.0)
                    } else {
                        format!("Im{}", images.len())
                    };
                    images.set(name.as_str(), Object::Reference(object));
                    pdf.nums("cm", &[w, 0.0, 0.0, -h, 0.0, h])?;
                    pdf.op("Do", vec![Object::Name(name.into_bytes())])?;
                }
                _ => (),
            },
        }
        pdf.op("Q", vec![])?;
    }
    for id in substituted {
        scene.diagnostics.push(Diagnostic::warning(
            "pdf_glyph",
            id,
            "Characters outside WinAnsi were replaced with '?'.",
        ));
    }
    Ok(())
}

struct Writer {
    operations: Vec<Operation>,
    budget: Option<Budget>,
}

impl Writer {
    fn op(&mut self, operator: &str, operands: Vec<Object>) -> Result<(), FormatError> {
        if let Some(budget) = &self.budget {
            // Account for operation/operand allocations and their encoded page stream.
            budget.spend(160 + operands.len() * 64)?;
        }
        self.operations.push(Operation::new(operator, operands));
        Ok(())
    }

    fn nums(&mut self, operator: &str, operands: &[f64]) -> Result<(), FormatError> {
        self.op(operator, operands.iter().copied().map(real).collect())
    }

    fn rect(&mut self, rect: Rect) -> Result<(), FormatError> {
        self.nums("re", &[rect.x, rect.y, rect.w, rect.h])
    }

    fn paint(&mut self, style: ShapeStyle) -> Result<(), FormatError> {
        if style.stroke.mm() > 0.0 {
            self.nums("w", &[style.stroke.mm()])?;
            self.op(if style.fill { "B" } else { "S" }, vec![])?;
        } else if style.fill {
            self.op("f", vec![])?;
        }
        Ok(())
    }

    fn text(
        &mut self,
        text: &str,
        x: f64,
        y: f64,
        size: f64,
        bold: bool,
    ) -> Result<bool, FormatError> {
        if text.is_empty() {
            return Ok(false);
        }
        if let Some(budget) = &self.budget {
            budget.spend(text.len().saturating_mul(4))?;
        }
        let mut glyphs = Vec::with_capacity(text.len());
        let mut substituted = false;
        for c in text.chars() {
            let mut buf = [0; 4];
            let (bytes, _, failed) = WINDOWS_1252.encode(c.encode_utf8(&mut buf));
            substituted |= failed;
            glyphs.push(if failed { b'?' } else { bytes[0] });
        }
        let font = if bold { b"F1" } else { b"F0" };
        self.op("BT", vec![])?;
        self.op("Tf", vec![Object::Name(font.to_vec()), real(size)])?;
        self.nums("Tm", &[1.0, 0.0, 0.0, -1.0, x, y])?;
        self.op("Tj", vec![Object::string_literal(glyphs)])?;
        self.op("ET", vec![])?;
        Ok(substituted)
    }
}
