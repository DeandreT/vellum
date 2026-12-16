//! Canonical physical label documents and content-addressed revision packages.

mod decisions;
mod dependencies;
mod package;
mod rows;
mod sheet;
mod typography;
mod units;
mod values;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use decisions::{DecimalCase, DecimalOp, Position, decimal_digits};
pub use dependencies::{BindingChannel, BindingDependency, BindingPath, BindingRole};
pub use package::{
    FormField, OperatorForm, RevisionPackage, Sha256Digest, TemplatePackageManifest,
};
pub use rows::{REPEATING_ROWS_SCHEMA_VERSION, RowColumn, RowsLayout};
pub use sheet::{SheetCell, SheetPreset};
pub use typography::{
    EmbeddedFont, FontIdentity, FontUse, MAX_EMBEDDED_FONT_BYTES, TextDirection, TextOverflow,
    TextSpan, TypographyStyle,
};
pub use units::{Dpi, Length, Unit};
pub use values::{
    AiField, ArithmeticOp, DateMask, Expr, Filter, LookupTable, Record, Schema, TableError, Value,
    ValueType, Variable, days_in_month,
};

pub const SCHEMA_VERSION: u16 = 1;
pub const TYPOGRAPHY_SCHEMA_VERSION: u16 = 2;
pub const RICH_TEXT_SCHEMA_VERSION: u16 = 4;
pub const MAX_PIXELS: usize = 16_000_000;
pub const MAX_RETAINED_PIXELS: usize = MAX_PIXELS;

#[derive(Debug, Error)]
pub enum Invalid {
    #[error("DPI must be between 1 and 4800, got {0}")]
    Dpi(u16),
    #[error("physical length is non-finite or outside ±100000 mm")]
    Length,
    #[error("unsupported template schema version {0}")]
    SchemaVersion(u16),
    #[error("embedded fonts and shaped text require template schema version 2")]
    TypographySchema,
    #[error("invalid rich text in {element}: {reason}")]
    RichText {
        element: String,
        reason: &'static str,
    },
    #[error("invalid repeating rows in {element}: {reason}")]
    RepeatingRows {
        element: String,
        reason: &'static str,
    },
    #[error("invalid embedded font: {0}")]
    Font(&'static str),
    #[error("invalid stock dimensions or margins")]
    Stock,
    #[error("invalid sheet size, grid, pitch or origin for the label stock")]
    Sheet,
    #[error("invalid or duplicate element ID: {0}")]
    ElementId(String),
    #[error("invalid geometry for element {0}")]
    Geometry(String),
    #[error("invalid data-driven expression for {0}")]
    Decision(String),
    #[error(
        "invalid visibility for {0}: use a boolean field, boolean lookup or supported text condition on an ordinary layer"
    )]
    LayerCondition(String),
    #[error("invalid group or group members: {0}")]
    Group(String),
    #[error("unknown locked layer: {0}")]
    LockedLayer(String),
    #[error("template exceeds the total retained raster pixel limit")]
    RasterBudget,
    #[error("invalid variable declaration: {0}")]
    Variable(String),
    #[error("element {element} references undeclared field {field}")]
    UnknownField { element: String, field: String },
    #[error("invalid or non-canonical revision package")]
    Revision,
    #[error("invalid operator form: {0}")]
    Form(&'static str),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    #[default]
    Portrait,
    Landscape,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Margins {
    pub top: Length,
    pub right: Length,
    pub bottom: Length,
    pub left: Length,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stock {
    pub width: Length,
    pub height: Length,
    #[serde(default)]
    pub orientation: Orientation,
    #[serde(default)]
    pub margins: Margins,
    #[serde(default)]
    pub gap: Length,
}

impl Stock {
    pub fn page_size(self) -> (Length, Length) {
        match self.orientation {
            Orientation::Portrait => (self.width, self.height),
            Orientation::Landscape => (self.height, self.width),
        }
    }

    /// Safe rectangle in the oriented page's millimetres.
    pub fn safe_frame(self) -> [f64; 4] {
        let (width, height) = self.page_size();
        let x = self.margins.left.mm();
        let y = self.margins.top.mm();
        [
            x,
            y,
            width.mm() - x - self.margins.right.mm(),
            height.mm() - y - self.margins.bottom.mm(),
        ]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StockFeed {
    #[default]
    Unspecified,
    GapRoll,
    ContinuousRoll,
    BlackMarkRoll,
    Fanfold,
}

/// Authoring information about the physical stock, independent of a printer's sensor configuration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StockProfile {
    pub feed: StockFeed,
    pub irregular: bool,
    pub preprinted: bool,
    pub origin: Point,
    pub offset: Point,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub x: Length,
    pub y: Length,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub x: Length,
    pub y: Length,
    pub width: Length,
    pub height: Length,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rotation {
    #[default]
    None,
    Degree90,
    Degree180,
    Degree270,
}

impl Rotation {
    pub const fn degrees(self) -> u16 {
        match self {
            Self::None => 0,
            Self::Degree90 => 90,
            Self::Degree180 => 180,
            Self::Degree270 => 270,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ink {
    #[default]
    Black,
    White,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Symbology {
    Code128,
    Gs1128,
    Code39,
    Itf14,
    Ean13,
    Ean8,
    Upca,
    Qr,
    Gs1DigitalLinkQr,
    DataMatrix,
    /// ECC200 with a specified number of modules per side, excluding quiet zones.
    DataMatrixSquare(u16),
    Gs1DataMatrix,
    Gs1DataMatrixSquare(u16),
    Pdf417,
    Gs1DataBarOmnidirectional,
    Gs1DataBarLimited,
    Gs1DataBarExpanded,
    Gs1DataBarOmniCompositeA,
    UspsIntelligentMail,
}

impl Symbology {
    pub fn valid_square_grid(side: u16) -> bool {
        matches!(
            side,
            10 | 12
                | 14
                | 16
                | 18
                | 20
                | 22
                | 24
                | 26
                | 32
                | 36
                | 40
                | 44
                | 48
                | 52
                | 64
                | 72
                | 80
                | 88
                | 96
                | 104
                | 120
                | 132
                | 144
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BarcodeStyle {
    pub symbology: Symbology,
    pub module: Length,
    #[serde(default)]
    pub human_readable: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextStyle {
    pub size: Length,
    #[serde(default)]
    pub align: Align,
    #[serde(default)]
    pub bold: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeStyle {
    pub fill: bool,
    pub stroke: Length,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PathOp {
    Move {
        to: Point,
    },
    Line {
        to: Point,
    },
    Cubic {
        control1: Point,
        control2: Point,
        to: Point,
    },
    Close,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Content {
    Text {
        text: String,
        style: TextStyle,
    },
    Field {
        value: Expr,
        style: TextStyle,
    },
    ShapedText {
        value: Expr,
        style: TypographyStyle,
    },
    RichText {
        spans: Vec<TextSpan>,
        style: TypographyStyle,
    },
    RepeatRows {
        layout: RowsLayout,
    },
    Barcode {
        value: Expr,
        style: BarcodeStyle,
    },
    Rectangle {
        style: ShapeStyle,
    },
    Line {
        end: Point,
        stroke: Length,
    },
    Ellipse {
        style: ShapeStyle,
    },
    Raster {
        width: u32,
        height: u32,
        grayscale: Vec<u8>,
    },
    /// Opaque source RGB8 triples in row-major order, without row padding.
    /// A distinct tag makes grayscale-only readers reject the entire design.
    RgbRaster {
        width: u32,
        height: u32,
        #[serde(with = "rgb_bytes")]
        rgb: Vec<u8>,
    },
    Vector {
        path: Vec<PathOp>,
        style: ShapeStyle,
    },
}

// Numeric JSON arrays can exceed the 64 MiB input limit even for a single
// valid design. RGB triples take exactly four base64 characters per pixel.
mod rgb_bytes {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(rgb: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(rgb))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(decoder: D) -> Result<Vec<u8>, D::Error> {
        let encoded = String::deserialize(decoder)?;
        if encoded.len() > super::MAX_PIXELS * 4 {
            return Err(D::Error::custom("RGB artwork exceeds the pixel limit"));
        }
        STANDARD.decode(encoded).map_err(D::Error::custom)
    }
}

impl Content {
    pub fn rgb_raster(width: u32, height: u32, rgb: Vec<u8>) -> Option<Self> {
        let image = Self::RgbRaster { width, height, rgb };
        image.valid().then_some(image)
    }

    pub fn expression(&self) -> Option<&Expr> {
        match self {
            Self::Field { value, .. }
            | Self::ShapedText { value, .. }
            | Self::Barcode { value, .. } => Some(value),
            _ => None,
        }
    }

    pub fn translate_vertices(&mut self, sx: f64, sy: f64) -> Result<(), Invalid> {
        let scale = |point: &mut Point| {
            point.x = Length::new(point.x.mm() * sx, Unit::Mm)?;
            point.y = Length::new(point.y.mm() * sy, Unit::Mm)?;
            Ok::<(), Invalid>(())
        };
        match self {
            Self::Line { end, .. } => scale(end)?,
            Self::Vector { path, .. } => {
                for op in path {
                    match op {
                        PathOp::Move { to } | PathOp::Line { to } => scale(to)?,
                        PathOp::Cubic {
                            control1,
                            control2,
                            to,
                        } => {
                            scale(control1)?;
                            scale(control2)?;
                            scale(to)?;
                        }
                        PathOp::Close => (),
                    }
                }
            }
            _ => (),
        }
        Ok(())
    }

    fn valid(&self) -> bool {
        let shape = |style: &ShapeStyle| {
            style.stroke >= Length::ZERO && (style.fill || style.stroke > Length::ZERO)
        };
        match self {
            Self::Text { style, .. } | Self::Field { style, .. } => style.size > Length::ZERO,
            Self::ShapedText { style, .. } | Self::RichText { style, .. } => style.valid(),
            Self::RepeatRows { .. } => true,
            Self::Barcode { style, .. } => {
                style.module > Length::ZERO
                    && !matches!(style.symbology,Symbology::DataMatrixSquare(n)|Symbology::Gs1DataMatrixSquare(n) if !Symbology::valid_square_grid(n))
            }
            Self::Rectangle { style } | Self::Ellipse { style } => shape(style),
            Self::Line { end, stroke } => *end != Point::default() && *stroke > Length::ZERO,
            Self::Raster {
                width,
                height,
                grayscale,
            } => {
                let pixels = u64::from(*width) * u64::from(*height);
                pixels > 0 && pixels <= MAX_PIXELS as u64 && grayscale.len() as u64 == pixels
            }
            Self::RgbRaster { width, height, rgb } => {
                let pixels = u64::from(*width) * u64::from(*height);
                *width <= 8192
                    && *height <= 8192
                    && (1..=MAX_PIXELS as u64).contains(&pixels)
                    && rgb.len() as u64 == pixels * 3
            }
            Self::Vector { path, style } => {
                shape(style) && matches!(path.first(), Some(PathOp::Move { .. })) && path.len() > 1
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Element {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub bounds: Bounds,
    #[serde(default, skip_serializing_if = "is_default")]
    pub rotation: Rotation,
    #[serde(default, skip_serializing_if = "is_default")]
    pub ink: Ink,
    #[serde(default, skip_serializing_if = "is_default")]
    pub reverse: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_when: Option<Expr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    pub content: Content,
}

// A layer has no current row. Lookup columns are checked against the external
// table at render time, but the table and key types are known in the design.
fn layer_condition(expr: &Expr, schema: &Schema) -> bool {
    let kind = |name: &str| schema.get(name).map(|variable| variable.kind);
    match expr {
        Expr::Field(name) => kind(name) == Some(ValueType::Boolean),
        Expr::Present(_) | Expr::TextEquals { .. } => expr.valid_decisions(schema),
        Expr::DecimalCases { .. } => expr.valid_cases(schema, |v| matches!(v, "true" | "false")),
        Expr::Lookup {
            table,
            key,
            column,
            column_type: ValueType::Boolean,
        } => {
            kind(table) == Some(ValueType::LookupTable)
                && !column.trim().is_empty()
                && match key.as_ref() {
                    Expr::Field(name) => kind(name) == Some(ValueType::Text),
                    Expr::Literal(text) => !text.is_empty(),
                    _ => false,
                }
        }
        _ => false,
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub schema_version: u16,
    pub name: String,
    pub stock: Stock,
    #[serde(default)]
    pub variables: Schema,
    pub elements: Vec<Element>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<SheetPreset>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub fonts: std::collections::BTreeMap<Sha256Digest, EmbeddedFont>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub font_uses: Vec<FontUse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operator_form: Option<OperatorForm>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: LayerGroups,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub locked_layers: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_profile: Option<StockProfile>,
}

/// Named, flat authoring groups. They do not affect element paint order.
pub type LayerGroups = BTreeMap<String, BTreeSet<String>>;

impl Template {
    pub fn new(name: impl Into<String>, stock: Stock) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            name: name.into(),
            stock,
            variables: Schema::new(),
            elements: Vec::new(),
            sheet: None,
            fonts: Default::default(),
            font_uses: Vec::new(),
            operator_form: None,
            groups: LayerGroups::new(),
            locked_layers: BTreeSet::new(),
            stock_profile: None,
        }
    }

    /// Translate editable artwork coordinates into the oriented stock's coordinates.
    pub fn placed_bounds(&self, mut bounds: Bounds) -> Result<Bounds, Invalid> {
        if let Some(profile) = self.stock_profile {
            bounds.x = Length::new(
                bounds.x.mm() + profile.origin.x.mm() + profile.offset.x.mm(),
                Unit::Mm,
            )?;
            bounds.y = Length::new(
                bounds.y.mm() + profile.origin.y.mm() + profile.offset.y.mm(),
                Unit::Mm,
            )?;
        }
        Ok(bounds)
    }

    pub fn validate(&self) -> Result<(), Invalid> {
        if !matches!(
            self.schema_version,
            SCHEMA_VERSION
                | TYPOGRAPHY_SCHEMA_VERSION
                | REPEATING_ROWS_SCHEMA_VERSION
                | RICH_TEXT_SCHEMA_VERSION
        ) {
            return Err(Invalid::SchemaVersion(self.schema_version));
        }
        self.validate_typography()?;
        if let Some(form) = &self.operator_form {
            form.validate(&self.variables)?;
        }
        let (width, height) = self.stock.page_size();
        let Margins {
            top,
            right,
            bottom,
            left,
        } = self.stock.margins;
        if [top, right, bottom, left, self.stock.gap]
            .iter()
            .any(|m| *m < Length::ZERO)
            || width.mm() <= left.mm() + right.mm()
            || height.mm() <= top.mm() + bottom.mm()
        {
            return Err(Invalid::Stock);
        }
        if let Some(sheet) = self.sheet {
            sheet.validate(self.stock)?;
        }
        if let Some(profile) = self.stock_profile
            && (!(Length::ZERO..=width).contains(&profile.origin.x)
                || !(Length::ZERO..=height).contains(&profile.origin.y))
        {
            return Err(Invalid::Stock);
        }
        for (name, variable) in &self.variables {
            if name.trim().is_empty()
                || variable.default.as_ref().is_some_and(|v| {
                    variable.kind == ValueType::LookupTable
                        || v.kind() != variable.kind
                        || !v.valid()
                })
            {
                return Err(Invalid::Variable(name.clone()));
            }
        }
        let mut ids = BTreeSet::new();
        let mut retained_pixels = 0;
        for element in &self.elements {
            if element.id.trim().is_empty() || !ids.insert(&element.id) {
                return Err(Invalid::ElementId(element.id.clone()));
            }
            if element.bounds.width <= Length::ZERO
                || element.bounds.height <= Length::ZERO
                || !element.content.valid()
            {
                return Err(Invalid::Geometry(element.id.clone()));
            }
            self.placed_bounds(element.bounds)
                .map_err(|_| Invalid::Geometry(element.id.clone()))?;
            retained_pixels += match &element.content {
                Content::Raster { grayscale, .. } => grayscale.len(),
                Content::RgbRaster { rgb, .. } => rgb.len() / 3,
                _ => 0,
            };
            if retained_pixels > MAX_RETAINED_PIXELS {
                return Err(Invalid::RasterBudget);
            }
            let rows = match &element.content {
                Content::RichText { spans, .. } => {
                    self.validate_spans(&element.id, spans)?;
                    None
                }
                Content::RepeatRows { layout } => {
                    layout.validate(self, element)?;
                    Some(layout)
                }
                _ => None,
            };
            if let Some(condition) = &element.show_when
                && (rows.is_some() || !layer_condition(condition, &self.variables))
            {
                return Err(Invalid::LayerCondition(element.id.clone()));
            }
            if let Some(position) = &element.position
                && (rows.is_some() || !position.valid(&self.variables))
            {
                return Err(Invalid::Decision(element.id.clone()));
            }
            for expression in element
                .content
                .expression()
                .into_iter()
                .chain(rows.into_iter().flat_map(RowsLayout::expressions))
            {
                if !expression.valid_decisions(&self.variables) {
                    return Err(Invalid::Decision(element.id.clone()));
                }
                let mut unknown = None;
                expression.visit_fields(&mut |field| {
                    if unknown.is_none() && !self.variables.contains_key(field) {
                        unknown = Some(field.to_owned());
                    }
                });
                if let Some(field) = unknown {
                    return Err(Invalid::UnknownField {
                        element: element.id.clone(),
                        field,
                    });
                }
            }
        }
        let mut grouped = BTreeSet::new();
        for (name, members) in &self.groups {
            if name.trim().is_empty()
                || members.len() < 2
                || members
                    .iter()
                    .any(|id| !ids.contains(id) || !grouped.insert(id))
            {
                return Err(Invalid::Group(name.clone()));
            }
        }
        if let Some(id) = self.locked_layers.iter().find(|id| !ids.contains(*id)) {
            return Err(Invalid::LockedLayer(id.clone()));
        }
        Ok(())
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, Invalid> {
        let template: Self = serde_json::from_slice(bytes)?;
        template.validate()?;
        Ok(template)
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, Invalid> {
        self.validate()?;
        Ok(serde_json::to_vec(self)?)
    }
}
