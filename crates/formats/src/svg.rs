mod read;

use std::fmt::Write as _;

use base64::{Engine, engine::general_purpose::STANDARD};
use ir::{Content, Ink, PathOp, ShapeStyle};

use crate::{
    FormatError,
    raster::png_bytes,
    scene::{Rect, Resolved, Scene, estimate_width, text_lines},
    typography::Curve,
};

pub(crate) use read::import;

pub(crate) fn export(scene: &Scene<'_>, html: bool) -> Result<Vec<u8>, FormatError> {
    let (w, h) = (scene.width, scene.height);
    let mut output = String::new();
    if html {
        let _ = write!(
            output,
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{}</title><style>@page{{size:{w}mm {h}mm;margin:0}}html,body{{margin:0;padding:0}}svg{{display:block;print-color-adjust:exact}}</style></head><body>",
            escape(&scene.template.name)
        );
    }
    let _ = write!(
        output,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}mm\" height=\"{h}mm\" viewBox=\"0 0 {w} {h}\" style=\"isolation:isolate;overflow:hidden\"><title>{}</title>",
        escape(&scene.template.name)
    );
    rect(
        &mut output,
        Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        },
        "fill=\"white\"",
    );
    let mut remaining = ir::MAX_PIXELS;
    for item in &scene.items {
        let el = item.element;
        let w = el.bounds.width.mm();
        let h = el.bounds.height.mm();
        let fill = if el.reverse
            || el.ink == Ink::White && !matches!(item.resolved, Resolved::Barcode { .. })
        {
            "white"
        } else {
            "black"
        };
        let blend = if el.reverse {
            " style=\"mix-blend-mode:difference\""
        } else {
            ""
        };
        let _ = write!(
            output,
            "<g data-vellum-id=\"{}\" transform=\"translate({} {}) rotate({})\" fill=\"{fill}\"{blend}>",
            escape(&el.id),
            item.bounds.x.mm(),
            item.bounds.y.mm(),
            el.rotation.degrees()
        );
        match &item.resolved {
            Resolved::Text(value, style) => {
                for (line, x, y) in text_lines(value, *style, w) {
                    text(&mut output, &line, x, y, style.size.mm(), style.bold);
                }
            }
            Resolved::ShapedText(outline) => {
                if let Some(mask) = crate::raster::linked_mask(outline, w, h, &mut remaining)? {
                    let gray = if fill == "white" { 255 } else { 0 };
                    let samples: Vec<_> = mask
                        .pixels()
                        .iter()
                        .flat_map(|p| [gray, p.alpha()])
                        .collect();
                    let data = png_bytes(
                        mask.width(),
                        mask.height(),
                        &samples,
                        png::ColorType::GrayscaleAlpha,
                        Some(ir::Dpi::try_from(600)?),
                    )?;
                    let _ = write!(
                        output,
                        "<image width=\"{w}\" height=\"{h}\" preserveAspectRatio=\"none\" href=\"data:image/png;base64,{}\"/>",
                        STANDARD.encode(data)
                    );
                }
                for glyph in outline.iter().filter(|g| !g.linked) {
                    output.push_str("<path d=\"");
                    for curve in &glyph.curves {
                        match *curve {
                            Curve::Move(x, y) => {
                                let _ = write!(output, "M{x} {y}");
                            }
                            Curve::Line(x, y) => {
                                let _ = write!(output, "L{x} {y}");
                            }
                            Curve::Cubic([x1, y1, x2, y2, x, y]) => {
                                let _ = write!(output, "C{x1} {y1} {x2} {y2} {x} {y}");
                            }
                            Curve::Close => output.push('Z'),
                        }
                    }
                    output.push_str("\"/>");
                }
            }
            Resolved::Barcode { .. } => {
                let layout = item.barcode(None)?;
                if !el.reverse {
                    rect(&mut output, layout.mask, "fill=\"white\"");
                }
                let _ = write!(output, "<path shape-rendering=\"crispEdges\" d=\"");
                for rect in layout.black {
                    let _ = write!(
                        output,
                        "M{} {}h{}v{}h{}Z",
                        rect.x, rect.y, rect.w, rect.h, -rect.w
                    );
                }
                output.push_str("\"/>");
                if let Some((value, x, y, size)) = layout.caption {
                    text(&mut output, value, x, y, size, false);
                }
            }
            Resolved::Other => match &el.content {
                Content::Rectangle { style } => {
                    rect(
                        &mut output,
                        Rect {
                            x: 0.0,
                            y: 0.0,
                            w,
                            h,
                        },
                        &paint(fill, *style),
                    );
                }
                Content::Ellipse { style } => {
                    let _ = write!(
                        output,
                        "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\" {}/>",
                        w / 2.0,
                        h / 2.0,
                        w / 2.0,
                        h / 2.0,
                        paint(fill, *style)
                    );
                }
                Content::Line { end, stroke } => {
                    let _ = write!(
                        output,
                        "<line x1=\"0\" y1=\"0\" x2=\"{}\" y2=\"{}\" stroke=\"{fill}\" stroke-width=\"{}\"/>",
                        end.x.mm(),
                        end.y.mm(),
                        stroke.mm()
                    );
                }
                Content::Raster {
                    width,
                    height,
                    grayscale: samples,
                }
                | Content::RgbRaster {
                    width,
                    height,
                    rgb: samples,
                } => {
                    let color = if matches!(el.content, Content::RgbRaster { .. }) {
                        png::ColorType::Rgb
                    } else {
                        png::ColorType::Grayscale
                    };
                    let adjusted;
                    let pixels = if el.reverse {
                        adjusted = samples.iter().map(|v| 255 - v).collect::<Vec<_>>();
                        &adjusted
                    } else {
                        samples
                    };
                    let data = STANDARD.encode(png_bytes(*width, *height, pixels, color, None)?);
                    let _ = write!(
                        output,
                        "<image width=\"{w}\" height=\"{h}\" preserveAspectRatio=\"none\" image-rendering=\"pixelated\" href=\"data:image/png;base64,{data}\"/>"
                    );
                }
                Content::Vector { path, style } => {
                    let _ = write!(output, "<path {} d=\"", paint(fill, *style));
                    for op in path {
                        match op {
                            PathOp::Move { to } => {
                                let _ = write!(output, "M{} {} ", to.x.mm(), to.y.mm());
                            }
                            PathOp::Line { to } => {
                                let _ = write!(output, "L{} {} ", to.x.mm(), to.y.mm());
                            }
                            PathOp::Cubic {
                                control1,
                                control2,
                                to,
                            } => {
                                let _ = write!(
                                    output,
                                    "C{} {} {} {} {} {} ",
                                    control1.x.mm(),
                                    control1.y.mm(),
                                    control2.x.mm(),
                                    control2.y.mm(),
                                    to.x.mm(),
                                    to.y.mm()
                                );
                            }
                            PathOp::Close => output.push('Z'),
                        }
                    }
                    output.push_str("\"/>");
                }
                _ => (),
            },
        }
        output.push_str("</g>");
    }
    output.push_str("</svg>");
    if html {
        output.push_str("</body></html>");
    }
    Ok(output.into_bytes())
}

fn escape(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\u{fffe}' | '\u{ffff}' => escaped.push('\u{fffd}'),
            c if c.is_control() && !matches!(c, '\n' | '\r' | '\t') => escaped.push('\u{fffd}'),
            _ => escaped.push(c),
        }
    }
    escaped
}

fn rect(out: &mut String, rect: Rect, attributes: &str) {
    let _ = write!(
        out,
        "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" {attributes}/>",
        rect.x, rect.y, rect.w, rect.h
    );
}

fn text(out: &mut String, text: &str, x: f64, y: f64, size: f64, bold: bool) {
    if !text.is_empty() {
        let width = estimate_width(text, size);
        let weight = if bold { "bold" } else { "normal" };
        let _ = write!(
            out,
            "<text x=\"{x}\" y=\"{y}\" font-size=\"{size}\" font-family=\"monospace\" font-weight=\"{weight}\" textLength=\"{width}\" lengthAdjust=\"spacingAndGlyphs\" xml:space=\"preserve\">{}</text>",
            escape(text)
        );
    }
}

fn paint(fill: &str, style: ShapeStyle) -> String {
    let interior = if style.fill { fill } else { "none" };
    let stroke = if style.stroke.mm() > 0.0 {
        fill
    } else {
        "none"
    };
    format!(
        "fill=\"{interior}\" stroke=\"{stroke}\" stroke-width=\"{}\"",
        style.stroke.mm()
    )
}
