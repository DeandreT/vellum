mod export;
mod lines;
mod media;
mod profile;
mod resident;
mod resident_lines;
mod zpl;

use std::collections::{BTreeMap, BTreeSet};

use ir::{
    Align, BarcodeStyle, Content, Dpi, Expr, Ink, Rotation, ShapeStyle, Symbology, TextStyle,
    Value, ValueType, Variable,
};

use crate::{
    FormatError, ImportOptions, Imported, InputFormat,
    ingest::{Builder, bounds, mm, text_width},
    scene::dot_scale,
};

pub(crate) use export::{compile, zpl_cell_width};
pub use media::{ZplFinishing, ZplMedia, ZplMediaMode, ZplSensor};
pub use profile::{
    LineResident, Provisioning, ResidentDialect, ResidentFont, ResidentInventory, ThermalOutput,
    ThermalProfile, ZplResident,
};

pub(crate) fn import(
    format: InputFormat,
    bytes: &[u8],
    options: &ImportOptions,
) -> Result<Imported, FormatError> {
    Ok(read_thermal(format, bytes, options, None, false)?.imported)
}

/// `imported.template.stock` is the effective stock. Absent declarations
/// remain distinguishable from explicit dimensions equal to the legacy defaults.
pub struct ZplImport {
    pub imported: Imported,
    pub declared_width: Option<ir::Length>,
    pub declared_height: Option<ir::Length>,
    /// A supplied dimension differs from a declared one at source-dot precision.
    pub stock_conflict: bool,
}

/// Seed omitted stock dimensions before sizing dynamic barcode objects. Source
/// dimensions take precedence, but conflicting declarations are never hidden.
/// Bare `^PW` / `^LL` are not declarations: missing stock remains unknown
/// unless the caller supplied it. Check the declared fields, not legacy defaults.
/// Unlike the legacy `import` API, command count, token count and expanded
/// binding limits return `FormatError::InputTooLarge`. Graphics limits return
/// `FormatError::Invalid(ir::Invalid::RasterBudget)`. Malformed input stays a
/// parse error. No error message inspection is required.
pub fn import_zpl_with_stock(
    bytes: &[u8],
    options: &ImportOptions,
    supplied: Option<(ir::Length, ir::Length)>,
) -> Result<ZplImport, FormatError> {
    if bytes.len() > crate::MAX_INPUT_BYTES || options.tokens.len() > 256 {
        return Err(FormatError::InputTooLarge);
    }
    let result = read_thermal(InputFormat::Zpl, bytes, options, supplied, true)?;
    result.imported.template.validate()?;
    Ok(result)
}

fn read_thermal(
    format: InputFormat,
    bytes: &[u8],
    options: &ImportOptions,
    supplied: Option<(ir::Length, ir::Length)>,
    review: bool,
) -> Result<ZplImport, FormatError> {
    if options.tokens.len() > 256
        || options
            .tokens
            .iter()
            .any(|(token, name)| token.is_empty() || name.trim().is_empty())
    {
        return Err(FormatError::parse(
            format,
            "token map",
            "up to 256 non-empty tokens and variable names are supported",
        ));
    }
    let (width, height) = match supplied {
        Some((w, h)) if w.dots(options.dpi) > 0 && h.dots(options.dpi) > 0 => (w.mm(), h.mm()),
        Some(_) => return Err(ir::Invalid::Stock.into()),
        None => (101.6, 152.4),
    };
    let mut reader = DeviceReader {
        builder: Builder::new(format, "Imported thermal label", width, height)?,
        dpi: options.dpi,
        tokens: &options.tokens,
        token_budget: review.then_some(32 * 1024 * 1024),
        used: BTreeSet::new(),
        has_width: false,
        has_height: false,
    };
    match format {
        InputFormat::Zpl | InputFormat::Prn => zpl::read(&mut reader, bytes, review)?,
        InputFormat::Epl | InputFormat::Tspl | InputFormat::Cpcl => {
            lines::read(&mut reader, bytes)?
        }
        _ => return Err(reader.builder.error("input", "not a thermal format")),
    }
    let stock = reader.builder.template.stock;
    let declared_width = reader.has_width.then_some(stock.width);
    let declared_height = reader.has_height.then_some(stock.height);
    let stock_conflict = supplied.is_some_and(|(w, h)| {
        let dots = |v: ir::Length| v.dots(options.dpi);
        declared_width.is_some_and(|declared| dots(declared) != dots(w))
            || declared_height.is_some_and(|declared| dots(declared) != dots(h))
    });
    if supplied.is_none() && !reader.has_width {
        reader.builder.warn(
            "default_stock",
            "stock",
            "No explicit width; assumed 4 inches.",
        );
    }
    if supplied.is_none() && !reader.has_height {
        reader.builder.warn(
            "default_stock",
            "stock",
            "No explicit height; assumed 6 inches.",
        );
    }
    for token in options.tokens.keys() {
        if !reader.used.contains(token) {
            reader.builder.warn(
                "unused_token",
                token,
                "No imported field matched this token.",
            );
        }
    }
    Ok(ZplImport {
        imported: reader.builder.finish(),
        declared_width,
        declared_height,
        stock_conflict,
    })
}

struct DeviceReader<'a> {
    builder: Builder,
    dpi: Dpi,
    tokens: &'a BTreeMap<String, String>,
    // Short placeholders can expand into many copies of a long binding name.
    // Review limits the expanded representation across the entire import.
    token_budget: Option<usize>,
    used: BTreeSet<String>,
    has_width: bool,
    has_height: bool,
}

#[derive(Clone, Copy, Default)]
struct Origin {
    x: f64,
    y: f64,
    rotation: Rotation,
    reverse: bool,
}

impl Origin {
    fn translate(self, x: f64, y: f64) -> Self {
        let (dx, dy) = match self.rotation {
            Rotation::None => (x, y),
            Rotation::Degree90 => (-y, x),
            Rotation::Degree180 => (-x, -y),
            Rotation::Degree270 => (y, -x),
        };
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    fn anchor_from_top_left(self, width: f64, height: f64) -> Self {
        let (dx, dy) = match self.rotation {
            Rotation::None => (0.0, 0.0),
            Rotation::Degree90 => (height, 0.0),
            Rotation::Degree180 => (width, height),
            Rotation::Degree270 => (0.0, width),
        };
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    fn bbox_top_left(self, width: f64, height: f64) -> (f64, f64) {
        match self.rotation {
            Rotation::None => (self.x, self.y),
            Rotation::Degree90 => (self.x - height, self.y),
            Rotation::Degree180 => (self.x - width, self.y - height),
            Rotation::Degree270 => (self.x, self.y - width),
        }
    }
}

#[derive(Clone, Copy)]
struct LinearStyle {
    symbology: Symbology,
    module: f64,
    height: f64,
    caption: bool,
}

impl DeviceReader<'_> {
    fn physical(&self, dots: f64) -> f64 {
        dots / dot_scale(self.dpi)
    }

    fn width(&mut self, width_mm: f64) -> Result<(), FormatError> {
        self.builder.template.stock.width = mm(width_mm)?;
        self.has_width = true;
        Ok(())
    }

    fn height(&mut self, height_mm: f64) -> Result<(), FormatError> {
        self.builder.template.stock.height = mm(height_mm)?;
        self.has_height = true;
        Ok(())
    }

    fn push(
        &mut self,
        origin: Origin,
        width: f64,
        height: f64,
        content: Content,
    ) -> Result<&mut ir::Element, FormatError> {
        let bounds = bounds(
            self.physical(origin.x),
            self.physical(origin.y),
            self.physical(width),
            self.physical(height),
        )?;
        let el = self.builder.push(bounds, content);
        el.rotation = origin.rotation;
        el.reverse = origin.reverse;
        Ok(el)
    }

    fn text(
        &mut self,
        origin: Origin,
        data: &str,
        size: f64,
        horizontal: f64,
        number: Option<&str>,
    ) -> Result<(), FormatError> {
        self.text_in_box(
            origin,
            data,
            size,
            horizontal,
            None,
            Align::Left,
            false,
            number,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn text_in_box(
        &mut self,
        mut origin: Origin,
        data: &str,
        size: f64,
        horizontal: f64,
        box_width: Option<f64>,
        align: Align,
        top_left: bool,
        number: Option<&str>,
    ) -> Result<(), FormatError> {
        let value = self.expression(data, number)?;
        let style = TextStyle {
            size: mm(self.physical(size))?,
            align,
            bold: false,
        };
        let width = box_width.unwrap_or_else(|| text_width(data, size) * horizontal);
        let lines = data.split('\n').count().max(1) as f64;
        let height = size * 1.2 * lines;
        if top_left {
            origin = origin.anchor_from_top_left(width, height);
        }
        let content = match value {
            Expr::Literal(text) => Content::Text { text, style },
            value => Content::Field { value, style },
        };
        self.push(origin, width, height, content)?;
        Ok(())
    }

    fn barcode(
        &mut self,
        origin: Origin,
        data: &str,
        style: LinearStyle,
        number: Option<&str>,
        location: &str,
    ) -> Result<(), FormatError> {
        self.barcode_placed(origin, data, style, false, number, location)
    }

    fn barcode_placed(
        &mut self,
        mut origin: Origin,
        data: &str,
        style: LinearStyle,
        top_left: bool,
        number: Option<&str>,
        location: &str,
    ) -> Result<(), FormatError> {
        let value = self.expression(data, number)?;
        let matrix = matches!(style.symbology, Symbology::Qr | Symbology::DataMatrix);
        let hri = if style.caption {
            3.25 * dot_scale(self.dpi)
        } else {
            0.0
        };
        let bearer = if style.symbology == Symbology::Itf14 {
            8.0 * style.module
        } else {
            0.0
        };
        let [top, right, bottom, left] = barcode::quiet_zones(style.symbology);
        let (width, height) = match &value {
            Expr::Literal(text) => {
                let modules = barcode::encode(style.symbology, text)
                    .map_err(|e| self.builder.error(location, e))?;
                let width = (modules.width() + right + left) as f64 * style.module;
                let h = if matrix {
                    (modules.height() + top + bottom) as f64 * style.module
                } else {
                    style.height + bearer
                };
                (width, h + hri)
            }
            _ => {
                let stock_w = self.builder.template.stock.width.mm() * dot_scale(self.dpi);
                let stock_h = self.builder.template.stock.height.mm() * dot_scale(self.dpi);
                let span = match origin.rotation {
                    Rotation::None => stock_w - origin.x,
                    Rotation::Degree90 => stock_h - origin.y,
                    Rotation::Degree180 => origin.x,
                    Rotation::Degree270 => origin.y,
                };
                let size = span.max(style.module * 22.0);
                let height = if matrix {
                    size.min(stock_h - origin.y)
                } else {
                    style.height + bearer + hri
                };
                (size, height)
            }
        };
        if top_left {
            let bars_w = (width - (left + right) as f64 * style.module).max(0.0);
            let bars_h = (height - (top + bottom) as f64 * style.module).max(0.0);
            origin = origin.anchor_from_top_left(bars_w, bars_h);
        }
        origin = origin.translate(-(left as f64) * style.module, -(top as f64) * style.module);
        let (min_x, min_y) = origin.bbox_top_left(width, height);
        if min_x < 0.0 || min_y < 0.0 {
            self.builder.warn(
                "quiet_zone",
                location,
                "Barcode was moved inward to reserve its missing leading quiet zone.",
            );
            if min_x < 0.0 {
                origin.x -= min_x;
            }
            if min_y < 0.0 {
                origin.y -= min_y;
            }
        }
        let style = BarcodeStyle {
            symbology: style.symbology,
            module: mm(self.physical(style.module))?,
            human_readable: style.caption,
        };
        self.push(origin, width, height, Content::Barcode { value, style })?;
        Ok(())
    }

    fn rectangle(
        &mut self,
        origin: Origin,
        width: f64,
        height: f64,
        stroke: f64,
        fill: bool,
        ink: Ink,
    ) -> Result<(), FormatError> {
        let style = ShapeStyle {
            fill,
            stroke: mm(self.physical(stroke))?,
        };
        self.push(origin, width, height, Content::Rectangle { style })?
            .ink = ink;
        Ok(())
    }

    fn expression(&mut self, data: &str, number: Option<&str>) -> Result<Expr, FormatError> {
        if let Some(number) = number {
            let name = format!("field_{number}");
            let variable = self
                .builder
                .template
                .variables
                .entry(name.clone())
                .or_insert(Variable {
                    kind: ValueType::Text,
                    default: None,
                });
            if !data.is_empty() && variable.default.is_none() {
                variable.default = Some(Value::Text(data.to_owned()));
            }
            return Ok(Expr::Field(name));
        }
        let mut parts = Vec::new();
        let mut start = 0;
        // Cache each token's next match. Re-scanning the full suffix for absent
        // or distant tokens at every substitution can be quadratic.
        let mut matches: Vec<_> = self
            .tokens
            .iter()
            .filter_map(|(token, name)| data.find(token).map(|at| (at, token, name)))
            .collect();
        while let Some(&(index, token, name)) = matches
            .iter()
            .min_by_key(|(index, token, _)| (*index, std::cmp::Reverse(token.len())))
        {
            if let Some(remaining) = &mut self.token_budget {
                // Fixed allowance for one field and an optional literal, plus
                // the copied name. Keep the same limit on native and WASM.
                *remaining = remaining
                    .checked_sub(256 + name.len())
                    .ok_or(FormatError::InputTooLarge)?;
            }
            if index > start {
                parts.push(Expr::Literal(data[start..index].to_owned()));
            }
            self.used.insert(token.clone());
            self.builder
                .template
                .variables
                .entry(name.clone())
                .or_insert(Variable {
                    kind: ValueType::Text,
                    default: None,
                });
            parts.push(Expr::Field(name.clone()));
            start = index + token.len();
            matches.retain_mut(|(at, token, _)| {
                if *at >= start {
                    return true;
                }
                let Some(next) = data[start..].find(token.as_str()) else {
                    return false;
                };
                *at = start + next;
                true
            });
        }
        if parts.is_empty() {
            return Ok(Expr::Literal(data.to_owned()));
        }
        if start < data.len() {
            parts.push(Expr::Literal(data[start..].to_owned()));
        }
        if parts.len() == 1
            && let Some(expr) = parts.pop()
        {
            return Ok(expr);
        }
        Ok(Expr::Concat(parts))
    }
}

fn symbology(format: InputFormat, raw: &str) -> Option<Symbology> {
    match raw
        .trim()
        .to_ascii_lowercase()
        .replace(['-', '_', ' '], "")
        .as_str()
    {
        "128" | "code128" => Some(Symbology::Code128),
        "gs1128" | "ean128" | "ucc128" => Some(Symbology::Gs1128),
        "39" | "code39" | "code3of9" => Some(Symbology::Code39),
        "itf14" | "i2of5c14" => Some(Symbology::Itf14),
        "ean13" => Some(Symbology::Ean13),
        "ean8" => Some(Symbology::Ean8),
        "upca" | "upc" => Some(Symbology::Upca),
        "qr" | "qrcode" => Some(Symbology::Qr),
        "dm" | "dmatrix" | "datamatrix" => Some(Symbology::DataMatrix),
        "1" | "1a" | "1b" | "1c" if format == InputFormat::Epl => Some(Symbology::Code128),
        "3" if format == InputFormat::Epl => Some(Symbology::Code39),
        "e30" if format == InputFormat::Epl => Some(Symbology::Ean13),
        "e80" if format == InputFormat::Epl => Some(Symbology::Ean8),
        "ua0" if format == InputFormat::Epl => Some(Symbology::Upca),
        _ => None,
    }
}

fn rotation(index: i32) -> Option<Rotation> {
    match index {
        0 => Some(Rotation::None),
        1 => Some(Rotation::Degree90),
        2 => Some(Rotation::Degree180),
        3 => Some(Rotation::Degree270),
        _ => None,
    }
}

pub(crate) fn require_monochrome(template: &ir::Template) -> Result<(), FormatError> {
    if let Some(layer) = template
        .elements
        .iter()
        .find(|e| matches!(e.content, ir::Content::RgbRaster { .. }))
    {
        return Err(FormatError::render(
            &layer.id,
            "monochrome thermal output cannot preserve RGB artwork; use color PNG, SVG or PDF output",
        ));
    }
    Ok(())
}
