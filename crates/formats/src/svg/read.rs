use base64::{Engine, engine::general_purpose::STANDARD};
use ir::{Content, Ink, Length, PathOp, Sha256Digest, ShapeStyle};
use roxmltree::{Document, Node};
use svgtypes::{
    LengthUnit, SimplePathSegment, SimplifyingPathParser, TransformListParser, TransformListToken,
    ViewBox,
};

use crate::{
    FormatError, Imported, InputFormat, MAX_INPUT_BYTES, SvgAssetLookup,
    ingest::{Affine, Builder, bounds, mm, point, text_style, text_width},
    migration::REQUIRED_ARTWORK,
    raster::read_png,
};

const SVG: &str = "http://www.w3.org/2000/svg";
const MM_PER_PX: f64 = 25.4 / 96.0;

pub(crate) fn import(bytes: &[u8], lookup: &SvgAssetLookup<'_>) -> Result<Imported, FormatError> {
    let error = |message| FormatError::parse(InputFormat::Svg, "root", message);
    let text = std::str::from_utf8(bytes).map_err(|e| error(e.to_string()))?;
    let xml = Document::parse(text).map_err(|e| error(e.to_string()))?;
    let root = xml.root_element();
    if root.tag_name().name() != "svg" || root.tag_name().namespace().is_some_and(|ns| ns != SVG) {
        return Err(error("expected an SVG root".into()));
    }
    let view = root
        .attribute("viewBox")
        .map(str::parse::<ViewBox>)
        .transpose()
        .map_err(|e| error(e.to_string()))?;
    let physical = |key, fallback| {
        root.attribute(key)
            .map(length)
            .unwrap_or(Ok(fallback))
            .map(|v| v * MM_PER_PX)
            .map_err(|m| FormatError::parse(InputFormat::Svg, key, m))
    };
    let width = physical("width", view.map_or(300.0, |v| v.w))?;
    let height = physical("height", view.map_or(150.0, |v| v.h))?;
    let name = root
        .children()
        .find(|n| n.has_tag_name("title"))
        .and_then(|n| n.text())
        .unwrap_or("Imported SVG");
    let mut builder = Builder::new(InputFormat::Svg, name, width, height)?;
    if root.attribute("width").is_none() || root.attribute("height").is_none() {
        builder.warn(
            "svg_viewport",
            "root",
            "Missing physical dimensions were computed from the SVG viewport at 96 px/in.",
        );
    }
    let aspect = root
        .attribute("preserveAspectRatio")
        .unwrap_or("xMidYMid meet");
    let transform = if let Some(v) = view {
        if v.w <= 0.0 || v.h <= 0.0 {
            return Err(error("viewBox must have positive dimensions".into()));
        }
        let (sx, sy) = (width / v.w, height / v.h);
        if aspect == "none" {
            Affine {
                a: sx,
                d: sy,
                e: -v.x * sx,
                f: -v.y * sy,
                ..Affine::IDENTITY
            }
        } else {
            if !matches!(aspect, "xMidYMid" | "xMidYMid meet") {
                builder.unsupported(
                    "root",
                    "preserveAspectRatio variant approximated with xMidYMid meet.",
                );
            }
            let scale = sx.min(sy);
            Affine {
                a: scale,
                d: scale,
                e: (width - v.w * scale) / 2.0 - v.x * scale,
                f: (height - v.h * scale) / 2.0 - v.y * scale,
                ..Affine::IDENTITY
            }
        }
    } else {
        Affine {
            a: MM_PER_PX,
            d: MM_PER_PX,
            ..Affine::IDENTITY
        }
    };
    visit(&mut builder, root, transform, 0, lookup)?;
    Ok(builder.finish())
}

fn length(value: &str) -> Result<f64, String> {
    let value = value
        .parse::<svgtypes::Length>()
        .map_err(|e| e.to_string())?;
    let factor = match value.unit {
        LengthUnit::None | LengthUnit::Px => 1.0,
        LengthUnit::Mm => 1.0 / MM_PER_PX,
        LengthUnit::Cm => 10.0 / MM_PER_PX,
        LengthUnit::In => 96.0,
        LengthUnit::Pt => 96.0 / 72.0,
        LengthUnit::Pc => 16.0,
        _ => return Err("relative SVG lengths are unsupported".into()),
    };
    Ok(value.number * factor)
}

fn transform(value: &str) -> Result<Affine, svgtypes::Error> {
    TransformListParser::from(value).try_fold(Affine::IDENTITY, |parent, token| {
        let t = match token? {
            TransformListToken::Matrix { a, b, c, d, e, f } => Affine { a, b, c, d, e, f },
            TransformListToken::Translate { tx, ty } => Affine {
                e: tx,
                f: ty,
                ..Affine::IDENTITY
            },
            TransformListToken::Scale { sx, sy } => Affine {
                a: sx,
                d: sy,
                ..Affine::IDENTITY
            },
            TransformListToken::Rotate { angle } => {
                let (sin, cos) = angle.to_radians().sin_cos();
                Affine {
                    a: cos,
                    b: sin,
                    c: -sin,
                    d: cos,
                    ..Affine::IDENTITY
                }
            }
            TransformListToken::SkewX { angle } => Affine {
                c: angle.to_radians().tan(),
                ..Affine::IDENTITY
            },
            TransformListToken::SkewY { angle } => Affine {
                b: angle.to_radians().tan(),
                ..Affine::IDENTITY
            },
        };
        Ok(parent.concat(t))
    })
}

fn property<'a>(node: Node<'a, '_>, key: &str) -> Option<&'a str> {
    node.attribute("style")
        .and_then(|s| {
            s.split(';')
                .filter_map(|item| item.split_once(':'))
                .filter(|(name, _)| name.trim() == key)
                .map(|(_, value)| value.trim())
                .next_back()
        })
        .or_else(|| node.attribute(key))
}

fn inherited<'a>(node: Node<'a, '_>, key: &str) -> Option<&'a str> {
    node.ancestors()
        .filter(Node::is_element)
        .find_map(|n| property(n, key))
}

fn visit(
    builder: &mut Builder,
    node: Node<'_, '_>,
    parent: Affine,
    depth: usize,
    lookup: &SvgAssetLookup<'_>,
) -> Result<(), FormatError> {
    if depth > 128 {
        return Err(builder.error("SVG", "element nesting exceeds the supported limit"));
    }
    let tag = node.tag_name().name();
    let location = node.attribute("id").unwrap_or(tag);
    if node.tag_name().namespace().is_some_and(|ns| ns != SVG) {
        builder.unsupported(location, "foreign SVG namespace was skipped");
        return Ok(());
    }
    if property(node, "display") == Some("none") || inherited(node, "visibility") == Some("hidden")
    {
        builder.warn("svg_hidden", location, "Hidden SVG object omitted.");
        return Ok(());
    }
    let local = node
        .attribute("transform")
        .map(transform)
        .transpose()
        .map_err(|e| builder.error(location, e))?;
    let t = parent.concat(local.unwrap_or(Affine::IDENTITY));
    for key in [
        "clip-path",
        "mask",
        "filter",
        "opacity",
        "fill-opacity",
        "stroke-opacity",
        "stroke-dasharray",
        "stroke-linecap",
        "stroke-linejoin",
        "fill-rule",
        "class",
    ] {
        if property(node, key).is_some() {
            builder.unsupported(location, format!("SVG {key} was not applied."));
        }
    }
    if tag == "title" || tag == "desc" {
        return Ok(());
    }
    if tag == "g" || tag == "svg" && depth == 0 {
        if property(node, "mix-blend-mode").is_some() {
            builder.unsupported(location, "Group blending was not imported.");
        }
        for child in node.children().filter(Node::is_element) {
            visit(builder, child, t, depth + 1, lookup)?;
        }
        return Ok(());
    }
    if !matches!(
        tag,
        "rect" | "ellipse" | "circle" | "line" | "path" | "polygon" | "polyline" | "text" | "image"
    ) {
        builder.unsupported(
            location,
            format!("SVG <{tag}> was not evaluated or imported."),
        );
        return Ok(());
    }

    // Parse geometry before mutably borrowing the document builder.
    let number = |key, default| {
        let raw = if tag == "image" {
            property(node, key)
        } else {
            node.attribute(key)
        };
        raw.map(length)
            .unwrap_or(Ok(default))
            .map_err(|m| FormatError::parse(InputFormat::Svg, location, format!("{key}: {m}")))
    };
    let paint = imported_paint(builder, node, t, location)?;
    let rotation = t.rotation();
    let sx = t.a.hypot(t.b);
    let sy = t.c.hypot(t.d);
    let at = |x, y| {
        let (x, y) = t.apply(x, y);
        point(x, y)
    };
    let place = |x, y, w, h| {
        let (x, y) = t.apply(x, y);
        bounds(x, y, w * sx, h * sy)
    };
    let visible = paint.0.fill || paint.0.stroke > Length::ZERO;
    let element = match tag {
        "rect" | "ellipse" | "circle" if visible => {
            let (x, y, w, h) = if tag == "rect" {
                if node.attribute("rx").is_some() || node.attribute("ry").is_some() {
                    builder.unsupported(location, "Rounded rectangle corners were squared.");
                }
                (
                    number("x", 0.0)?,
                    number("y", 0.0)?,
                    number("width", 0.0)?,
                    number("height", 0.0)?,
                )
            } else {
                let rx = number("rx", number("r", 0.0)?)?;
                let ry = number("ry", number("r", 0.0)?)?;
                (
                    number("cx", 0.0)? - rx,
                    number("cy", 0.0)? - ry,
                    rx * 2.0,
                    ry * 2.0,
                )
            };
            if w <= 0.0 || h <= 0.0 {
                builder.warn("svg_empty_shape", location, "Empty shape was skipped.");
                return Ok(());
            }
            let Some(rotation) = rotation else {
                builder.unsupported(location, "Non-orthogonal rectangle or ellipse transform.");
                return Ok(());
            };
            let content = if tag == "rect" {
                Content::Rectangle { style: paint.0 }
            } else {
                Content::Ellipse { style: paint.0 }
            };
            let el = builder.push(place(x, y, w, h)?, content);
            el.rotation = rotation;
            el
        }
        "line" if paint.0.stroke > Length::ZERO => {
            let (x1, y1) = t.apply(number("x1", 0.0)?, number("y1", 0.0)?);
            let (x2, y2) = t.apply(number("x2", 0.0)?, number("y2", 0.0)?);
            if (x1, y1) == (x2, y2) {
                return Ok(());
            }
            builder.push(
                bounds(
                    x1,
                    y1,
                    (x2 - x1).abs().max(0.001),
                    (y2 - y1).abs().max(0.001),
                )?,
                Content::Line {
                    end: point(x2 - x1, y2 - y1)?,
                    stroke: paint.0.stroke,
                },
            )
        }
        "path" | "polygon" | "polyline" if visible => {
            let path = if tag == "path" {
                path(node.attribute("d").unwrap_or_default(), at)
                    .map_err(|e| builder.error(location, e))?
            } else {
                let mut path =
                    svgtypes::PointsParser::from(node.attribute("points").unwrap_or_default())
                        .enumerate()
                        .map(|(i, (x, y))| {
                            at(x, y).map(|to| {
                                if i == 0 {
                                    PathOp::Move { to }
                                } else {
                                    PathOp::Line { to }
                                }
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                if tag == "polygon" {
                    path.push(PathOp::Close);
                }
                path
            };
            if path.len() < 2 || !matches!(path.first(), Some(PathOp::Move { .. })) {
                builder.warn("svg_empty_path", location, "Empty path was skipped.");
                return Ok(());
            }
            builder.path(path, paint.0)?
        }
        "text" if paint.0.fill => {
            let Some(rotation) = rotation else {
                builder.unsupported(location, "Non-orthogonal text transform.");
                return Ok(());
            };
            if node.children().any(|n| n.is_element()) {
                builder.unsupported(location, "Nested text spans were flattened; span-specific formatting and positions were omitted.");
            }
            if node.attribute("dx").is_some() || node.attribute("dy").is_some() {
                builder.unsupported(location, "Individual SVG text offsets were omitted.");
            }
            let text: String = node
                .descendants()
                .filter(Node::is_text)
                .filter_map(|n| n.text())
                .collect();
            let text_length = node
                .attribute("textLength")
                .map(length)
                .transpose()
                .map_err(|e| builder.error(location, e))?;
            let size = inherited(node, "font-size")
                .map(length)
                .transpose()
                .map_err(|e| builder.error(location, e))?
                .unwrap_or(16.0);
            let baseline = number("y", 0.0)?;
            let w = text_length.unwrap_or_else(|| text_width(&text, size));
            let anchor = match inherited(node, "text-anchor") {
                Some("middle") => w / 2.0,
                Some("end") => w,
                _ => 0.0,
            };
            let mut style = text_style(size * sy)?;
            style.bold = matches!(
                inherited(node, "font-weight"),
                Some("bold" | "700" | "800" | "900")
            );
            if inherited(node, "font-family").is_some_and(|family| family != "monospace") {
                builder.warn(
                    "svg_font",
                    location,
                    "Font family was mapped to Vellum's built-in fonts.",
                );
            }
            if paint.0.stroke > Length::ZERO || (sx - sy).abs() > 0.000_001 {
                builder.unsupported(
                    location,
                    "Text outlines or nonuniform font scaling were omitted.",
                );
            }
            let el = builder.push(
                place(number("x", 0.0)? - anchor, baseline - size, w, size * 1.2)?,
                Content::Text { text, style },
            );
            el.rotation = rotation;
            el
        }
        "image" => {
            let (mut x, mut y) = (number("x", 0.0)?, number("y", 0.0)?);
            let (mut w, mut h) = (number("width", 0.0)?, number("height", 0.0)?);
            if w <= 0.0 || h <= 0.0 {
                builder.warn(
                    "svg_empty_image",
                    location,
                    "Empty image viewport was omitted.",
                );
                return Ok(());
            }
            let Some(rotation) = rotation else {
                builder.migration_blocker(
                    REQUIRED_ARTWORK,
                    location,
                    "Non-orthogonal image transform cannot be preserved.",
                );
                return Ok(());
            };
            let href = node
                .attribute("href")
                .or_else(|| node.attribute(("http://www.w3.org/1999/xlink", "href")));
            let Some(content) = image_asset(builder, href, location, lookup)? else {
                return Ok(());
            };
            let aspect = node
                .attribute("preserveAspectRatio")
                .unwrap_or("xMidYMid meet");
            if aspect != "none"
                && let Content::Raster { width, height, .. }
                | Content::RgbRaster { width, height, .. } = &content
            {
                if !matches!(aspect, "xMidYMid" | "xMidYMid meet") {
                    builder.unsupported(
                        location,
                        "Image preserveAspectRatio variant approximated with xMidYMid meet.",
                    );
                }
                let scale = (w / f64::from(*width)).min(h / f64::from(*height));
                let (fitted_w, fitted_h) = (f64::from(*width) * scale, f64::from(*height) * scale);
                x += (w - fitted_w) / 2.0;
                y += (h - fitted_h) / 2.0;
                (w, h) = (fitted_w, fitted_h);
            }
            let el = builder.push(place(x, y, w, h)?, content);
            el.rotation = rotation;
            el
        }
        _ => return Ok(()),
    };
    element.name = node
        .attribute("data-vellum-id")
        .or_else(|| node.attribute("id"))
        .unwrap_or_default()
        .to_owned();
    if tag != "image" {
        element.ink = paint.1;
    }
    Ok(())
}

fn image_asset(
    builder: &mut Builder,
    href: Option<&str>,
    location: &str,
    lookup: &SvgAssetLookup<'_>,
) -> Result<Option<Content>, FormatError> {
    if let Some(data) = href.and_then(|href| href.strip_prefix("data:image/png;base64,")) {
        let bytes = STANDARD
            .decode(data)
            .map_err(|e| builder.error(location, e))?;
        return crate::raster::decode_png(&bytes, builder, location, true).map(Some);
    }
    let Some(href) = href.filter(|href| !href.is_empty() && !href.starts_with("data:")) else {
        builder.migration_blocker(
            REQUIRED_ARTWORK,
            location,
            "Expected an inline or explicitly mapped PNG.",
        );
        return Ok(None);
    };
    let bytes = match lookup(href) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            builder.migration_blocker(
                REQUIRED_ARTWORK,
                location,
                format!("No local PNG mapping for image reference {href:?}."),
            );
            return Ok(None);
        }
        Err(error) => {
            builder.migration_blocker(REQUIRED_ARTWORK, location, error);
            return Ok(None);
        }
    };
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(FormatError::InputTooLarge);
    }
    let content = read_png(&bytes, builder, location)?;
    builder.warn(
        "svg_embedded_asset",
        location,
        format!(
            "Embedded mapped PNG {href:?}; original PNG SHA-256: {}.",
            Sha256Digest::of(&bytes).as_str(),
        ),
    );
    Ok(Some(content))
}

fn imported_paint(
    builder: &mut Builder,
    node: Node<'_, '_>,
    t: Affine,
    location: &str,
) -> Result<(ShapeStyle, Ink), FormatError> {
    let fill = inherited(node, "fill").unwrap_or("black");
    let stroke = inherited(node, "stroke").unwrap_or("none");
    let color = if fill != "none" { fill } else { stroke };
    let ink = match color {
        "white" | "#fff" | "#ffffff" => Ink::White,
        "none" | "black" | "#000" | "#000000" => Ink::Black,
        _ => {
            builder.unsupported(location, format!("Paint '{color}' was mapped to black."));
            Ink::Black
        }
    };
    if stroke != "none" && fill != "none" && stroke != fill {
        builder.unsupported(location, "Separate stroke and fill colors were unified.");
    }
    let stroke = if stroke == "none" {
        0.0
    } else {
        let size = inherited(node, "stroke-width")
            .map(length)
            .transpose()
            .map_err(|e| builder.error(location, e))?
            .unwrap_or(1.0);
        size * t.a.hypot(t.b)
    };
    Ok((
        ShapeStyle {
            fill: fill != "none",
            stroke: mm(stroke)?,
        },
        ink,
    ))
}

fn path(
    source: &str,
    point_at: impl Fn(f64, f64) -> Result<ir::Point, FormatError>,
) -> Result<Vec<PathOp>, String> {
    let mut prior = (0.0, 0.0);
    let mut start = prior;
    let p = |x, y| point_at(x, y).map_err(|e| e.to_string());
    let mut ops = Vec::new();
    for segment in SimplifyingPathParser::from(source) {
        use SimplePathSegment::*;
        let operation = match segment.map_err(|e| e.to_string())? {
            MoveTo { x, y } => {
                prior = (x, y);
                start = prior;
                PathOp::Move { to: p(x, y)? }
            }
            LineTo { x, y } => {
                prior = (x, y);
                PathOp::Line { to: p(x, y)? }
            }
            CurveTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                prior = (x, y);
                PathOp::Cubic {
                    control1: p(x1, y1)?,
                    control2: p(x2, y2)?,
                    to: p(x, y)?,
                }
            }
            Quadratic { x1, y1, x, y } => {
                let toward = |a, b| (a + 2.0 * b) / 3.0;
                let control1 = p(toward(prior.0, x1), toward(prior.1, y1))?;
                let control2 = p(toward(x, x1), toward(y, y1))?;
                prior = (x, y);
                PathOp::Cubic {
                    control1,
                    control2,
                    to: p(x, y)?,
                }
            }
            ClosePath => {
                prior = start;
                PathOp::Close
            }
        };
        ops.push(operation);
    }
    Ok(ops)
}
