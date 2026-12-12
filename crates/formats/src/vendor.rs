mod layouts;
mod nice;

use std::io::{Cursor, Read};

use flate2::read::MultiGzDecoder;
use ir::{
    Align, BarcodeStyle, Content, Dpi, Expr, Length, Rotation, ShapeStyle, Symbology, Value,
    ValueType, Variable,
};
use roxmltree::{Document, Node};
use zip::ZipArchive;

use crate::{
    FontMap, FontTarget, FormatError, ImportOptions, Imported, InputFormat,
    ingest::{Builder, bounds, mm, point, text_style, text_width},
    migration::REQUIRED_SYMBOL,
    scene::{dot_scale, layout_barcode},
};

const XML_LIMIT: usize = 8 * 1024 * 1024;
const POINT: f64 = 25.4 / 72.0;

pub(crate) fn import(
    format: InputFormat,
    bytes: &[u8],
    options: &ImportOptions,
    fonts: &FontMap,
) -> Result<Imported, FormatError> {
    match format {
        InputFormat::Dymo => layouts::dymo(&decode_xml(format, bytes)?, options.dpi),
        InputFormat::Glabels => {
            let expanded;
            let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
                expanded = read_limited(MultiGzDecoder::new(bytes))
                    .map_err(|e| FormatError::parse(format, "gzip", e))?;
                &expanded
            } else {
                bytes
            };
            layouts::glabels(&decode_xml(format, bytes)?, options.dpi, fonts)
        }
        InputFormat::Brother => {
            let mut zip = archive(format, bytes)?;
            let layout = entry(&mut zip, format, &["label.xml"], true)?
                .ok_or_else(|| FormatError::parse(format, "ZIP", "missing label.xml"))?;
            let props = entry(&mut zip, format, &["prop.xml"], true)?;
            let props = props
                .as_deref()
                .map(|v| decode_xml(format, v))
                .transpose()?;
            layouts::brother(&decode_xml(format, &layout)?, props.as_deref(), options.dpi)
        }
        InputFormat::Nicelabel => nice::import(bytes, options),
        _ => Err(FormatError::parse(
            format,
            "input",
            "invalid vendor XML format",
        )),
    }
}

fn archive(format: InputFormat, bytes: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>, FormatError> {
    let archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|e| FormatError::parse(format, "ZIP", e))?;
    if archive.len() > 256 {
        return Err(FormatError::parse(format, "ZIP", "too many entries"));
    }
    Ok(archive)
}

fn entry(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    format: InputFormat,
    names: &[&str],
    root_only: bool,
) -> Result<Option<Vec<u8>>, FormatError> {
    let candidates = archive
        .file_names()
        .filter(|path| {
            let name = if root_only {
                *path
            } else {
                path.rsplit('/').next().unwrap_or_default()
            };
            names
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(name))
        })
        .map(str::to_owned)
        .collect::<Vec<_>>();
    match candidates.as_slice() {
        [] => Ok(None),
        [path] => {
            let file = archive
                .by_name(path)
                .map_err(|e| FormatError::parse(format, path, e))?;
            if file.size() > XML_LIMIT as u64 {
                return Err(FormatError::parse(
                    format,
                    path,
                    "entry exceeds the supported size",
                ));
            }
            read_limited(file)
                .map(Some)
                .map_err(|e| FormatError::parse(format, path, e))
        }
        _ => Err(FormatError::parse(
            format,
            "ZIP",
            "ambiguous layout entries",
        )),
    }
}

fn read_limited(reader: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(XML_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > XML_LIMIT {
        return Err("decompressed entry exceeds the supported size".into());
    }
    Ok(bytes)
}

fn decode_xml(format: InputFormat, bytes: &[u8]) -> Result<String, FormatError> {
    let error = |message| FormatError::parse(format, "XML", message);
    if bytes.len() > XML_LIMIT {
        return Err(error("XML exceeds the supported size"));
    }
    if let Some((encoding, bom)) = encoding_rs::Encoding::for_bom(bytes) {
        let (text, errors) = encoding.decode_without_bom_handling(&bytes[bom..]);
        if errors {
            return Err(error("invalid Unicode XML"));
        }
        return Ok(text.into_owned());
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| error("expected UTF-8 or UTF-16 XML with a BOM"))
}

fn xml(format: InputFormat, text: &str) -> Result<Document<'_>, FormatError> {
    let options = roxmltree::ParsingOptions {
        nodes_limit: 100_000,
        ..Default::default()
    };
    Document::parse_with_options(text, options).map_err(|e| FormatError::parse(format, "XML", e))
}

fn is(node: Node<'_, '_>, names: &[&str]) -> bool {
    node.is_element()
        && names
            .iter()
            .any(|name| node.tag_name().name().eq_ignore_ascii_case(name))
}

fn child<'a, 'input>(node: Node<'a, 'input>, names: &[&str]) -> Option<Node<'a, 'input>> {
    node.children().find(|n| is(*n, names))
}

fn descendant<'a, 'input>(node: Node<'a, 'input>, names: &[&str]) -> Option<Node<'a, 'input>> {
    node.descendants().find(|n| is(*n, names))
}

fn attr<'a>(node: Node<'a, '_>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        node.attributes()
            .find(|a| a.name().eq_ignore_ascii_case(key))
            .map(|a| a.value())
    })
}

fn property<'a>(node: Node<'a, '_>, keys: &[&str]) -> Option<&'a str> {
    attr(node, keys).or_else(|| child(node, keys).and_then(|n| n.text()))
}

fn is_true(value: &str) -> bool {
    value.eq_ignore_ascii_case("true") || value == "1"
}

fn length(source: &str, scale: f64, dpi: Dpi) -> Option<f64> {
    let source = source.trim();
    let split = source
        .find(|c: char| c.is_ascii_alphabetic() && c != 'e' && c != 'E')
        .unwrap_or(source.len());
    let (number, unit) = source.split_at(split);
    let factor = match unit.to_ascii_lowercase().as_str() {
        "" => scale,
        "mm" => 1.0,
        "cm" => 10.0,
        "in" | "inch" => 25.4,
        "pt" => POINT,
        "twip" | "twips" => POINT / 20.0,
        "px" => 25.4 / 96.0,
        "dot" | "dots" => 25.4 / f64::from(dpi.get()),
        _ => return None,
    };
    let value = number.trim().parse::<f64>().ok()? * factor;
    value.is_finite().then_some(value)
}

#[derive(Clone, Copy)]
struct Layout<'a> {
    builder_format: InputFormat,
    location: &'a str,
    scale: f64,
    dpi: Dpi,
}

impl Layout<'_> {
    fn value(self, node: Node<'_, '_>, keys: &[&str], default: f64) -> Result<f64, FormatError> {
        let Some(value) = property(node, keys) else {
            return Ok(default);
        };
        length(value, self.scale, self.dpi).ok_or_else(|| {
            FormatError::parse(
                self.builder_format,
                self.location,
                format!("invalid dimension {}={value:?}", keys[0]),
            )
        })
    }

    fn dimensions(self, node: Node<'_, '_>) -> Result<(f64, f64), FormatError> {
        let size = child(node, &["Size", "Extent"]).unwrap_or(node);
        Ok((
            self.value(size, &["width", "w", "labelWidth"], 0.0)?,
            self.value(size, &["height", "h", "labelHeight"], 0.0)?,
        ))
    }

    fn region(self, node: Node<'_, '_>) -> Result<(f64, f64, f64, f64), FormatError> {
        let position = child(node, &["Position", "DYMOPoint", "Location"]).unwrap_or(node);
        let (w, h) = self.dimensions(node)?;
        Ok((
            self.value(position, &["x", "left"], 0.0)?,
            self.value(position, &["y", "top"], 0.0)?,
            w,
            h,
        ))
    }
}

struct ObjectStyle {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    rotation: Rotation,
    name: String,
}

impl ObjectStyle {
    fn new(
        builder: &mut Builder,
        location: &str,
        region: (f64, f64, f64, f64),
        rotation: Option<&str>,
    ) -> Self {
        let (x, y, w, h) = region;
        let rotation = match rotation.unwrap_or("0").to_ascii_lowercase().as_str() {
            "0" | "rotation0" => Rotation::None,
            "90" | "rotation90" => Rotation::Degree90,
            "180" | "rotation180" => Rotation::Degree180,
            "270" | "rotation270" => Rotation::Degree270,
            _ => {
                builder.unsupported(location, "Non-quarter-turn rotation was not applied.");
                Rotation::None
            }
        };
        Self {
            x,
            y,
            w,
            h,
            rotation,
            name: location.to_owned(),
        }
    }

    fn push(self, builder: &mut Builder, content: Content) -> Result<(), FormatError> {
        if self.w <= 0.0 || self.h <= 0.0 {
            builder.unsupported(
                &self.name,
                "Object with missing or empty bounds was omitted.",
            );
            return Ok(());
        }
        let el = builder.push(bounds(self.x, self.y, self.w, self.h)?, content);
        el.rotation = self.rotation;
        el.name = self.name;
        Ok(())
    }

    fn add_text(
        mut self,
        builder: &mut Builder,
        value: Expr,
        sample: &str,
        size: f64,
        align: Option<&str>,
        bold: bool,
    ) -> Result<(), FormatError> {
        let mut style = text_style(size)?;
        style.align = match align.unwrap_or("left").to_ascii_lowercase().as_str() {
            "middle" | "center" | "centre" => Align::Center,
            "right" => Align::Right,
            _ => Align::Left,
        };
        style.bold = bold;
        if self.w <= 0.0 {
            self.w = text_width(sample, size);
        }
        if self.h <= 0.0 {
            self.h = size * 1.2 * sample.lines().count().max(1) as f64;
        }
        let content = match value {
            Expr::Literal(text) => Content::Text { text, style },
            value => Content::Field { value, style },
        };
        self.push(builder, content)
    }

    fn add_barcode(
        mut self,
        builder: &mut Builder,
        value: Expr,
        symbol: &str,
        module: Option<f64>,
        caption: bool,
        dpi: Dpi,
    ) -> Result<(), FormatError> {
        let Some(symbology) = vendor_symbology(symbol) else {
            builder.migration_blocker(
                REQUIRED_SYMBOL,
                &self.name,
                format!("Barcode type '{symbol}' is outside the supported set."),
            );
            return Ok(());
        };
        let encoded = if let Expr::Literal(text) = &value {
            Some(barcode::encode(symbology, text).map_err(|e| builder.error(&self.name, e))?)
        } else {
            None
        };
        let measured = encoded.as_ref().map(|code| {
            let [top, right, bottom, left] = code.quiet();
            (
                (code.width() + left + right) as f64,
                (code.height() + top + bottom) as f64,
            )
        });
        let matrix = matches!(symbology, Symbology::Qr | Symbology::DataMatrix);
        let caption_height = if caption { 3.25 } else { 0.0 };
        let explicit = module.is_some();
        let module = module.unwrap_or_else(|| {
            let (w, h) = measured.unwrap_or((50.0, 20.0));
            let width = if self.w > 0.0 { self.w / w } else { 0.33 };
            let height = if matrix && self.h > caption_height {
                (self.h - caption_height) / h
            } else {
                width
            };
            let scale = dot_scale(dpi);
            (width.min(height).min(0.5) * scale + 0.000_001).floor() / scale
        });
        if module <= 0.0 {
            builder.migration_blocker(
                REQUIRED_SYMBOL,
                &self.name,
                "The barcode cannot fit even one-dot modules at the import DPI.",
            );
            return Ok(());
        }
        let style = BarcodeStyle {
            symbology,
            module: mm(module)?,
            human_readable: caption,
        };
        let inferred_module = if explicit {
            module.max(f64::from(style.module.dots(dpi)) / dot_scale(dpi))
        } else {
            module
        };
        if self.w <= 0.0 {
            self.w = measured.map_or(40.0, |(w, _)| w * inferred_module);
        }
        if self.h <= 0.0 {
            self.h = measured
                .filter(|_| matrix)
                .map_or(10.0, |(_, h)| h * inferred_module)
                + caption_height;
        }
        if explicit && let Some(code) = &encoded {
            let bounds = bounds(self.x, self.y, self.w, self.h)?;
            for target in [None, Some(dpi)] {
                if let Err(error) = layout_barcode(&self.name, bounds, style, code, target) {
                    let FormatError::Render { message, .. } = error else {
                        return Err(error);
                    };
                    builder.migration_blocker(REQUIRED_SYMBOL, &self.name, message);
                    return Ok(());
                }
            }
        }
        self.push(builder, Content::Barcode { value, style })
    }

    fn add_shape(
        mut self,
        builder: &mut Builder,
        kind: &str,
        fill: bool,
        stroke: f64,
    ) -> Result<(), FormatError> {
        let style = ShapeStyle {
            fill,
            stroke: mm(stroke)?,
        };
        let content = if kind == "line" {
            if self.w == 0.0 && self.h == 0.0 {
                builder.unsupported(&self.name, "Line with no length was omitted.");
                return Ok(());
            }
            let end = point(self.w, self.h)?;
            self.w = self.w.abs().max(0.001);
            self.h = self.h.abs().max(0.001);
            Content::Line {
                end,
                stroke: style.stroke,
            }
        } else if kind == "ellipse" {
            Content::Ellipse { style }
        } else {
            Content::Rectangle { style }
        };
        self.push(builder, content)
    }
}

fn field(builder: &mut Builder, name: &str, default: Option<&str>) -> Expr {
    builder
        .template
        .variables
        .entry(name.to_owned())
        .or_insert(Variable {
            kind: ValueType::Text,
            default: default.map(|v| Value::Text(v.to_owned())),
        });
    Expr::Field(name.to_owned())
}

fn vendor_symbology(symbol: &str) -> Option<Symbology> {
    match symbol
        .to_ascii_lowercase()
        .replace([' ', '-', '_'], "")
        .as_str()
    {
        "code128" | "code128auto" | "code128a" | "code128b" | "code128c" | "128" => {
            Some(Symbology::Code128)
        }
        "gs1128" | "ean128" | "ucc128" => Some(Symbology::Gs1128),
        "code39" | "code3of9" | "39" => Some(Symbology::Code39),
        "itf14" | "interleaved2of5gtin14" => Some(Symbology::Itf14),
        "ean13" => Some(Symbology::Ean13),
        "ean8" => Some(Symbology::Ean8),
        "upca" => Some(Symbology::Upca),
        "qr" | "qrcode" => Some(Symbology::Qr),
        "dmatrix" | "datamatrix" | "ecc200" => Some(Symbology::DataMatrix),
        _ => None,
    }
}

fn name<'a>(node: Node<'a, '_>) -> &'a str {
    property(node, &["name", "id"])
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| node.tag_name().name())
}

fn font_size(node: Node<'_, '_>, layout: Layout<'_>) -> f64 {
    descendant(node, &["FontInfo", "FontExt", "Font", "Span", "p"])
        .and_then(|font| property(font, &["FontSize", "size", "font_size"]))
        .or_else(|| property(node, &["font_size", "fontSize"]))
        .and_then(|size| length(size, POINT, layout.dpi))
        .unwrap_or(10.0 * POINT)
}

fn flatten(parts: Vec<Expr>) -> Expr {
    if let [part] = parts.as_slice() {
        part.clone()
    } else if parts.is_empty() {
        Expr::Literal(String::new())
    } else if parts.iter().all(|expr| matches!(expr, Expr::Literal(_))) {
        let text = parts
            .into_iter()
            .filter_map(|part| match part {
                Expr::Literal(text) => Some(text),
                _ => None,
            })
            .collect();
        Expr::Literal(text)
    } else {
        Expr::Concat(parts)
    }
}

fn stroke(node: Node<'_, '_>, layout: Layout<'_>) -> Result<f64, FormatError> {
    Ok(layout
        .value(
            node,
            &["stroke", "strokeWidth", "line_width", "thickness"],
            0.25,
        )?
        .max(Length::ZERO.mm()))
}
