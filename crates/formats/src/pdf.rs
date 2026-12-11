mod read;

use std::collections::BTreeSet;

use encoding_rs::WINDOWS_1252;
use ir::{Content, Ink, PathOp, ShapeStyle};
use lopdf::{
    Dictionary, Document, Object, Stream,
    content::{Content as PdfContent, Operation},
    dictionary,
};

use crate::{
    Diagnostic, FormatError,
    scene::{Rect, Resolved, Scene, text_lines},
    typography::Curve,
};

pub(crate) use read::import;

const PT_PER_MM: f64 = 72.0 / 25.4;

fn real(value: f64) -> Object {
    Object::Real(value as f32)
}

pub(crate) fn export(scene: &mut Scene<'_>) -> Result<Vec<u8>, FormatError> {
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
    let mut images = Dictionary::new();
    let mut pdf = Writer::default();
    pdf.op("q", vec![]);
    pdf.nums(
        "cm",
        &[
            PT_PER_MM,
            0.0,
            0.0,
            -PT_PER_MM,
            0.0,
            scene.height * PT_PER_MM,
        ],
    );
    pdf.nums("g", &[1.0]);
    pdf.rect(Rect {
        x: 0.0,
        y: 0.0,
        w: scene.width,
        h: scene.height,
    });
    pdf.op("f", vec![]);
    let mut substituted = BTreeSet::new();
    for item in &scene.items {
        let el = item.element;
        let (w, h) = (el.bounds.width.mm(), el.bounds.height.mm());
        let color = if el.ink == Ink::White || el.reverse {
            1.0
        } else {
            0.0
        };
        let (sin, cos) = (f64::from(el.rotation.degrees())).to_radians().sin_cos();
        pdf.op("q", vec![]);
        pdf.nums(
            "cm",
            &[cos, sin, -sin, cos, el.bounds.x.mm(), el.bounds.y.mm()],
        );
        pdf.nums("g", &[color]);
        pdf.nums("G", &[color]);
        if el.reverse {
            pdf.op("gs", vec![Object::Name(b"Reverse".to_vec())]);
        }
        match &item.resolved {
            Resolved::Text(value, style) => {
                for (line, x, y) in text_lines(value, *style, w) {
                    if pdf.text(&line, x, y, style.size.mm(), style.bold) {
                        substituted.insert(&el.id);
                    }
                }
            }
            Resolved::ShapedText(outline) => {
                for glyph in outline {
                    for curve in glyph {
                        match *curve {
                            Curve::Move(x, y) => pdf.nums("m", &[x, y]),
                            Curve::Line(x, y) => pdf.nums("l", &[x, y]),
                            Curve::Cubic(points) => pdf.nums("c", &points),
                            Curve::Close => pdf.op("h", vec![]),
                        }
                    }
                    pdf.op("f", vec![]);
                }
            }
            Resolved::Barcode { .. } => {
                let layout = item.barcode(None)?;
                if !el.reverse {
                    pdf.nums("g", &[1.0]);
                    pdf.rect(layout.mask);
                    pdf.op("f", vec![]);
                    pdf.nums("g", &[0.0]);
                }
                for bar in layout.black {
                    pdf.rect(bar);
                }
                pdf.op("f", vec![]);
                if let Some((value, x, y, size)) = layout.caption
                    && pdf.text(value, x, y, size, false)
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
                    });
                    pdf.paint(*style);
                }
                Content::Ellipse { style } => {
                    let (x, y) = (w / 2.0, h / 2.0);
                    let (cx, cy) = (x * 0.552_284_749_83, y * 0.552_284_749_83);
                    pdf.nums("m", &[w, y]);
                    pdf.nums("c", &[w, y + cy, x + cx, h, x, h]);
                    pdf.nums("c", &[x - cx, h, 0.0, y + cy, 0.0, y]);
                    pdf.nums("c", &[0.0, y - cy, x - cx, 0.0, x, 0.0]);
                    pdf.nums("c", &[x + cx, 0.0, w, y - cy, w, y]);
                    pdf.op("h", vec![]);
                    pdf.paint(*style);
                }
                Content::Line { end, stroke } => {
                    pdf.nums("m", &[0.0, 0.0]);
                    pdf.nums("l", &[end.x.mm(), end.y.mm()]);
                    pdf.paint(ShapeStyle {
                        fill: false,
                        stroke: *stroke,
                    });
                }
                Content::Vector { path, style } => {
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
                        }
                    }
                    pdf.paint(*style);
                }
                Content::Raster {
                    width,
                    height,
                    grayscale,
                } => {
                    let bytes = if el.reverse {
                        grayscale.iter().map(|gray| 255 - gray).collect()
                    } else {
                        grayscale.clone()
                    };
                    let mut stream = Stream::new(
                        dictionary! {
                            "Type" => "XObject", "Subtype" => "Image", "Width" => i64::from(*width), "Height" => i64::from(*height),
                            "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8
                        },
                        bytes,
                    );
                    stream
                        .compress()
                        .map_err(|e| FormatError::render(&el.id, e))?;
                    let name = format!("Im{}", images.len());
                    images.set(name.as_str(), doc.add_object(stream));
                    pdf.nums("cm", &[w, 0.0, 0.0, -h, 0.0, h]);
                    pdf.op("Do", vec![Object::Name(name.into_bytes())]);
                }
                _ => (),
            },
        }
        pdf.op("Q", vec![]);
    }
    pdf.op("Q", vec![]);
    for id in substituted {
        scene.diagnostics.push(Diagnostic::warning(
            "pdf_glyph",
            id,
            "Characters outside WinAnsi were replaced with '?'.",
        ));
    }
    let content = PdfContent {
        operations: pdf.operations,
    }
    .encode()
    .map_err(|e| FormatError::render("PDF", e))?;
    let content = doc.add_object(Stream::new(Dictionary::new(), content));
    let resources = dictionary! {
        "Font" => fonts, "XObject" => images,
        "ExtGState" => dictionary! { "Reverse" => dictionary! { "Type" => "ExtGState", "BM" => "Difference" } },
    };
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content, "Resources" => resources,
        "MediaBox" => vec![real(0.0), real(0.0), real(scene.width * PT_PER_MM), real(scene.height * PT_PER_MM)],
    });
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1
        }),
    );
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes)
        .map_err(|e| FormatError::render("PDF", e))?;
    Ok(bytes)
}

#[derive(Default)]
struct Writer {
    operations: Vec<Operation>,
}

impl Writer {
    fn op(&mut self, operator: &str, operands: Vec<Object>) {
        self.operations.push(Operation::new(operator, operands));
    }

    fn nums(&mut self, operator: &str, operands: &[f64]) {
        self.op(operator, operands.iter().copied().map(real).collect());
    }

    fn rect(&mut self, rect: Rect) {
        self.nums("re", &[rect.x, rect.y, rect.w, rect.h]);
    }

    fn paint(&mut self, style: ShapeStyle) {
        if style.stroke.mm() > 0.0 {
            self.nums("w", &[style.stroke.mm()]);
            self.op(if style.fill { "B" } else { "S" }, vec![]);
        } else if style.fill {
            self.op("f", vec![]);
        }
    }

    fn text(&mut self, text: &str, x: f64, y: f64, size: f64, bold: bool) -> bool {
        if text.is_empty() {
            return false;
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
        self.op("BT", vec![]);
        self.op("Tf", vec![Object::Name(font.to_vec()), real(size)]);
        self.nums("Tm", &[1.0, 0.0, 0.0, -1.0, x, y]);
        self.op("Tj", vec![Object::string_literal(glyphs)]);
        self.op("ET", vec![]);
        substituted
    }
}
