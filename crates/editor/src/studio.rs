//! Toolkit-independent studio actions, output choices and draft preview state.

mod rich_text;
mod rows;
mod typography;

use ir::PathOp;
use std::{collections::BTreeMap, path::Path};

use formats::{
    CompileOptions, Compiled, Diagnostic, FormatError, ImportMappings, ImportOptions, InputFormat,
    OutputFormat,
};
use ir::{
    Content, Dpi, Element, Expr, Invalid, Length, Point, RevisionPackage, Rotation, Sha256Digest,
    Stock, Template, Unit, Value, ValueType,
};
use thiserror::Error;

use crate::{Axis, EditError, Editor, Guide, Snap};

mod authoring;
pub mod batch;
pub(super) mod btw;
pub mod font_review;
pub mod list;
pub mod sheet;
pub mod stock;
pub mod styles;

pub use authoring::{InsertKind, VARIABLE_TYPES, stock_length, variable_type_title};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sample {
    #[default]
    Carton,
    Bin,
    Pallet,
}

impl Sample {
    pub const ALL: [Self; 3] = [Self::Carton, Self::Bin, Self::Pallet];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Carton => "carton",
            Self::Bin => "bin",
            Self::Pallet => "pallet",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Carton => "Shipping carton",
            Self::Bin => "Bin location",
            Self::Pallet => "SKU / lot pallet",
        }
    }

    pub const fn descriptor(self) -> &'static str {
        match self {
            Self::Carton => "4 × 6 in · GS1-128",
            Self::Bin => "100 × 45 mm · Code 128",
            Self::Pallet => "4 × 6 in · GS1 logistics",
        }
    }

    pub fn find(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sample| sample.id() == id)
    }

    fn open(self) -> Result<Editor, StudioError> {
        let json: &[u8] = match self {
            Self::Carton => include_bytes!("../../../examples/carton-4x6.vellum"),
            Self::Bin => include_bytes!("../../../examples/bin-location.vellum"),
            Self::Pallet => include_bytes!("../../../examples/pallet-lot.vellum"),
        };
        let mut template = Template::from_json(json)?;
        if self == Self::Carton {
            let data: ir::Record =
                serde_json::from_slice(include_bytes!("../../../examples/carton-data.json"))?;
            for (name, value) in data {
                let field = template
                    .variables
                    .get_mut(&name)
                    .ok_or(EditError::UnknownVariable(name))?;
                field.default = Some(value);
            }
        }
        Ok(Editor::new(template)?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Render(OutputFormat),
    Template,
    Manifest,
    Package,
}

impl Output {
    pub const ALL: [Self; 11] = [
        Self::Render(OutputFormat::Zpl),
        Self::Render(OutputFormat::Epl),
        Self::Render(OutputFormat::Tspl),
        Self::Render(OutputFormat::Cpcl),
        Self::Render(OutputFormat::Svg),
        Self::Render(OutputFormat::Html),
        Self::Render(OutputFormat::Pdf),
        Self::Render(OutputFormat::Png),
        Self::Template,
        Self::Manifest,
        Self::Package,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Render(OutputFormat::Zpl) => "ZPL II",
            Self::Render(OutputFormat::Epl) => "EPL2",
            Self::Render(OutputFormat::Tspl) => "TSPL / TSPL2",
            Self::Render(OutputFormat::Cpcl) => "CPCL",
            Self::Render(OutputFormat::Svg) => "SVG",
            Self::Render(OutputFormat::Html) => "Print HTML",
            Self::Render(OutputFormat::Pdf) => "PDF",
            Self::Render(OutputFormat::Png) => "PNG",
            Self::Template => "Canonical .vellum",
            Self::Manifest => "Revision manifest",
            Self::Package => "Revision package",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Render(OutputFormat::Zpl) => "zpl",
            Self::Render(OutputFormat::Epl) => "epl",
            Self::Render(OutputFormat::Tspl) => "tspl",
            Self::Render(OutputFormat::Cpcl) => "cpcl",
            Self::Render(OutputFormat::Svg) => "svg",
            Self::Render(OutputFormat::Html) => "html",
            Self::Render(OutputFormat::Pdf) => "pdf",
            Self::Render(OutputFormat::Png) => "png",
            Self::Template => "vellum",
            Self::Manifest => "manifest",
            Self::Package => "vpack",
        }
    }

    pub fn find(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|output| output.id() == id)
    }

    pub fn filename(self) -> String {
        match self {
            Self::Manifest => format!("label-{}.json", self.id()),
            _ => format!("label.{}", self.id()),
        }
    }

    pub const fn media_type(self) -> &'static str {
        match self {
            Self::Render(OutputFormat::Svg) => "image/svg+xml",
            Self::Render(OutputFormat::Html) => "text/html",
            Self::Render(OutputFormat::Pdf) => "application/pdf",
            Self::Render(OutputFormat::Png) => "image/png",
            Self::Template | Self::Manifest | Self::Package => "application/json",
            _ => "application/octet-stream",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Property {
    GroupName,
    Name,
    X,
    Y,
    Width,
    Height,
    Rotation,
    Text,
    BarcodeValue,
    Binding,
    TextSize,
    ShapedLiteral,
    ShapedSize,
    ShapedFont,
    ShapedFallback,
    ShapedDirection,
    ShapedOverflow,
    ShapedAlignment,
    Emphasize,
    RunText(usize),
    RunFont(usize),
    RunUnderline(usize),
    Module,
    MatrixGrid,
    Expression,
    ShowWhen,
    RepeatTable,
    RepeatHeight,
    RepeatCondition,
    RepeatColumns,
    PathPoints,
    PathX(usize),
    PathY(usize),
}

// Only expose simple open polylines; never reinterpret imported curves or subpaths.
fn editable_path(path: &[PathOp]) -> bool {
    (2..=16).contains(&path.len())
        && matches!(path.first(), Some(PathOp::Move { .. }))
        && path[1..].iter().all(|op| matches!(op, PathOp::Line { .. }))
}

impl Property {
    pub fn label(self) -> String {
        match self {
            Self::PathX(i) => format!("Point {} X (mm)", i + 1),
            Self::PathY(i) => format!("Point {} Y (mm)", i + 1),
            Self::RunText(i) => format!("Run {} text", i + 1),
            Self::RunFont(i) => format!("Run {} font (blank = inherit)", i + 1),
            Self::RunUnderline(i) => format!("Run {} underline (yes/no)", i + 1),
            _ => self.title().into(),
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::X => "X (mm)",
            Self::Y => "Y (mm)",
            Self::Width => "Width (mm)",
            Self::Height => "Height (mm)",
            Self::Rotation => "Rotation (°)",
            Self::Text => "Text",
            Self::BarcodeValue => "Barcode value",
            Self::Binding => "Source field",
            Self::TextSize => "Font size (mm)",
            Self::ShapedLiteral => "Text",
            Self::ShapedSize => "Font size (mm)",
            Self::ShapedFont => "Primary font (name or SHA-256)",
            Self::ShapedFallback => "Fallback fonts (comma-separated)",
            Self::ShapedDirection => "Direction (auto, ltr, rtl)",
            Self::ShapedOverflow => "Overflow (error, shrink)",
            Self::ShapedAlignment => "Alignment (left, center, right)",
            Self::Emphasize => "Underline a phrase (exact words)",
            Self::RunText(_) => "Run text",
            Self::RunFont(_) => "Run font (blank = inherit)",
            Self::RunUnderline(_) => "Underline (yes/no)",
            Self::Module => "Module (mm)",
            Self::MatrixGrid => "ECC200 square grid (modules or auto)",
            Self::Expression => "Binding expression (JSON)",
            Self::ShowWhen => "Show layer when (boolean field; blank = always)",
            Self::RepeatTable => "Repeat from table",
            Self::RepeatHeight => "Row height (mm)",
            Self::RepeatCondition => "Show row when (JSON)",
            Self::RepeatColumns => "Text columns (JSON)",
            Self::PathPoints => "Points (2–16)",
            Self::PathX(_) => "Point X (mm)",
            Self::PathY(_) => "Point Y (mm)",
            Self::GroupName => "Group name",
        }
    }
}

#[derive(Debug, Error)]
pub enum StudioError {
    #[error("select an element to edit")]
    NoSelection,
    #[error("{field} expects {expected}")]
    Input {
        field: String,
        expected: &'static str,
    },
    #[error("token map line {0} must be a unique, non-empty TOKEN=variable pair")]
    Token(usize),
    #[error("too many invalid elements to render the draft preview")]
    PreviewLimit,
    #[error("{0}")]
    PendingVariable(String),
    #[error(
        "Clear preview data before test printing. Use a revision and a separate data record for production."
    )]
    PreviewOnlyPrint,
    #[error(transparent)]
    Editor(#[from] EditError),
    #[error(transparent)]
    Invalid(#[from] Invalid),
    #[error(transparent)]
    Format(#[from] FormatError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("Invalid import mapping JSON: {0}")]
    MappingJson(serde_json::Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub bytes: Vec<u8>,
    pub sha256: Sha256Digest,
    pub diagnostics: Vec<Diagnostic>,
}

impl From<Compiled> for Artifact {
    fn from(output: Compiled) -> Self {
        Self {
            bytes: output.bytes,
            sha256: output.sha256,
            diagnostics: output.diagnostics,
        }
    }
}

impl Artifact {
    pub fn text(&self, kind: Output) -> Option<&str> {
        if matches!(kind, Output::Render(OutputFormat::Pdf | OutputFormat::Png)) {
            return None;
        }
        std::str::from_utf8(&self.bytes).ok().filter(|text| {
            !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
        })
    }
}

pub struct Preview {
    pub bytes: Vec<u8>,
    pub issues: Vec<String>,
}

#[derive(Default)]
struct VariableInputs {
    raw: BTreeMap<String, String>,
    errors: BTreeMap<String, String>,
    // Only replacing the list snapshot can clear these, not an inspector edit.
    list_errors: BTreeMap<String, String>,
}

struct Draft {
    editor: Editor,
    inputs: VariableInputs,
    save_defaults: bool,
}

impl Draft {
    fn new(editor: Editor) -> Self {
        Self {
            editor,
            inputs: VariableInputs::default(),
            save_defaults: true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalDraft {
    Imported,
    Blank,
}

pub struct Studio {
    pub editor: Editor,
    pub sample: Option<Sample>,
    pub source: String,
    pub dpi: Dpi,
    pub grid: bool,
    pub zoom: u16,
    pub output: Output,
    pub save_defaults: bool,
    drafts: BTreeMap<Sample, Draft>,
    imported: Option<(String, Draft)>,
    blank: Option<(String, Draft)>,
    local: LocalDraft,
    inputs: VariableInputs,
    copied_style: Option<styles::CopiedStyle>,
}

impl Studio {
    pub fn new(sample: Sample) -> Result<Self, StudioError> {
        Ok(Self {
            editor: sample.open()?,
            sample: Some(sample),
            source: sample.title().into(),
            dpi: Dpi::THERMAL,
            grid: true,
            zoom: 100,
            output: Output::ALL[0],
            save_defaults: true,
            drafts: BTreeMap::new(),
            imported: None,
            blank: None,
            local: LocalDraft::Imported,
            inputs: VariableInputs::default(),
            copied_style: None,
        })
    }

    pub fn open_sample(&mut self, sample: Sample) -> Result<(), StudioError> {
        if self.sample == Some(sample) {
            return Ok(());
        }
        let next = match self.drafts.remove(&sample) {
            Some(editor) => editor,
            None => Draft::new(sample.open()?),
        };
        self.swap_draft(next);
        self.sample = Some(sample);
        self.source = sample.title().into();
        Ok(())
    }

    pub fn imported_source(&self) -> Option<&str> {
        if self.is_imported() {
            Some(&self.source)
        } else {
            self.imported.as_ref().map(|(source, _)| source.as_str())
        }
    }

    pub fn is_imported(&self) -> bool {
        self.sample.is_none() && self.local == LocalDraft::Imported
    }

    pub fn open_imported(&mut self) {
        if let Some((name, draft)) = self.imported.take() {
            self.open_local(name, draft, LocalDraft::Imported);
        }
    }

    pub fn blank_source(&self) -> Option<&str> {
        if self.is_blank() {
            Some(&self.source)
        } else {
            self.blank.as_ref().map(|(source, _)| source.as_str())
        }
    }

    pub fn is_blank(&self) -> bool {
        self.sample.is_none() && self.local == LocalDraft::Blank
    }

    pub fn open_blank(&mut self) {
        if let Some((name, draft)) = self.blank.take() {
            self.open_local(name, draft, LocalDraft::Blank);
        }
    }

    pub fn create_blank(
        &mut self,
        name: &str,
        width: &str,
        height: &str,
        unit: Unit,
    ) -> Result<(), StudioError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(StudioError::Input {
                field: "Label name".into(),
                expected: "a non-empty name",
            });
        }
        let stock = Stock {
            width: stock_length("Width", width, unit)?,
            height: stock_length("Height", height, unit)?,
            orientation: Default::default(),
            margins: Default::default(),
            gap: Length::ZERO,
        };
        let editor = Editor::new(Template::new(name, stock))?;
        self.open_local(name.into(), Draft::new(editor), LocalDraft::Blank);
        self.blank = None;
        Ok(())
    }

    pub fn import(
        &mut self,
        name: &str,
        bytes: &[u8],
        tokens: &str,
        fallback: Option<Vec<u8>>,
    ) -> Result<(), StudioError> {
        self.import_with_mappings(name, bytes, tokens, fallback, None, None)
    }

    pub fn import_with_mappings(
        &mut self,
        name: &str,
        bytes: &[u8],
        tokens: &str,
        fallback: Option<Vec<u8>>,
        mapping_json: Option<&[u8]>,
        png: Option<(&str, &[u8])>,
    ) -> Result<(), StudioError> {
        let path = Path::new(name);
        if bytes.len() > formats::MAX_INPUT_BYTES
            || mapping_json.is_some_and(|mapping| mapping.len() > formats::MAX_INPUT_BYTES)
        {
            return Err(FormatError::InputTooLarge.into());
        }
        let mappings: ImportMappings = mapping_json
            .map(serde_json::from_slice)
            .transpose()
            .map_err(StudioError::MappingJson)?
            .unwrap_or_default();
        if mappings
            .fonts
            .values()
            .any(|target| matches!(target, formats::FontTarget::Substitute(_)))
        {
            return Err(StudioError::PendingVariable(
                "Review and approve each replacement font before opening this label.".into(),
            ));
        }
        let package = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("vpack"));
        let next = if package {
            let package: RevisionPackage = serde_json::from_slice(bytes)?;
            if png.is_some() {
                return Err(StudioError::Input {
                    field: "A linked PNG".into(),
                    expected: "the original SVG layout",
                });
            }
            let template = package.verify()?;
            if mapping_json.is_some() {
                Editor::from_import(mappings.import_template(template)?)?
            } else {
                Editor::new(template)?
            }
        } else {
            let format = InputFormat::from_path(path)?;
            let options = ImportOptions {
                dpi: self.dpi,
                tokens: token_map(tokens)?,
                nicelabel_fallback: fallback,
                ..Default::default()
            };
            Editor::from_import(mappings.import(format, bytes, &options, png)?)?
        };
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(name)
            .to_owned();
        self.open_local(name, Draft::new(next), LocalDraft::Imported);
        self.imported = None;
        Ok(())
    }

    /// Insert editable SVG geometry without changing the active draft or its stock.
    pub fn insert_artwork(
        &mut self,
        name: &str,
        bytes: &[u8],
    ) -> Result<Vec<Diagnostic>, StudioError> {
        let format = InputFormat::from_path(Path::new(name))?;
        if format != InputFormat::Svg {
            return Err(StudioError::Input {
                field: "Artwork".into(),
                expected: "a local .svg file",
            });
        }
        let imported = formats::import(format, bytes, &ImportOptions::default())?;
        imported.require_resolved()?;
        if imported.template.elements.is_empty() {
            return Err(StudioError::Input {
                field: "Artwork".into(),
                expected: "an SVG containing supported editable artwork",
            });
        }
        self.editor.append_artwork(imported.template.elements)?;
        Ok(imported.diagnostics)
    }

    fn open_local(&mut self, name: String, draft: Draft, local: LocalDraft) {
        self.swap_draft(draft);
        self.sample = None;
        self.local = local;
        self.source = name;
    }

    fn swap_draft(&mut self, next: Draft) {
        self.clear_btw_sources();
        let previous = Draft {
            editor: std::mem::replace(&mut self.editor, next.editor),
            inputs: std::mem::replace(&mut self.inputs, next.inputs),
            save_defaults: std::mem::replace(&mut self.save_defaults, next.save_defaults),
        };
        if let Some(sample) = self.sample {
            self.drafts.insert(sample, previous);
        } else {
            let slot = match self.local {
                LocalDraft::Imported => &mut self.imported,
                LocalDraft::Blank => &mut self.blank,
            };
            *slot = Some((self.source.clone(), previous));
        }
    }

    pub fn set_zoom(&mut self, zoom: u16) {
        self.zoom = zoom.clamp(40, 200);
    }

    pub fn add_guide(&mut self, axis: Axis, text: &str) -> Result<(), StudioError> {
        let (width, height) = self.editor.template().stock.page_size();
        let limit = if axis == Axis::X { width } else { height };
        let coordinate = text
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(|mm| Length::new(mm, Unit::Mm).ok())
            .filter(|value| *value >= Length::ZERO && *value <= limit)
            .ok_or_else(|| StudioError::Input {
                field: format!("{axis:?} guide"),
                expected: "a coordinate on the label in millimetres",
            })?;
        let guide = Guide {
            axis,
            coordinate,
            element: None,
        };
        if !self.editor.layout_guides.contains(&guide) {
            self.editor.layout_guides.push(guide);
        }
        Ok(())
    }

    pub fn snap(&self) -> Result<Snap, Invalid> {
        Ok(if self.grid {
            Snap {
                grid: Some(Length::new(1.0, Unit::Mm)?),
                guide_tolerance: Some(Length::new(0.8, Unit::Mm)?),
            }
        } else {
            Snap::default()
        })
    }

    pub fn drag(&mut self, dx: f64, dy: f64) -> Result<Vec<Guide>, StudioError> {
        Ok(self.editor.drag(delta(dx, dy)?, self.snap()?)?)
    }

    pub fn nudge(&mut self, dx: f64, dy: f64) -> Result<(), StudioError> {
        Ok(self.editor.nudge(delta(dx, dy)?)?)
    }

    pub fn resize(&mut self, id: &str, dx: f64, dy: f64) -> Result<(), StudioError> {
        if self.editor.selection().len() != 1 || !self.editor.selection().contains(id) {
            return Err(StudioError::NoSelection);
        }
        let el = self
            .editor
            .template()
            .elements
            .iter()
            .find(|el| el.id == id)
            .ok_or_else(|| EditError::Unknown(id.into()))?;
        let (dx, dy) = match el.rotation {
            Rotation::None => (dx, dy),
            Rotation::Degree90 => (dy, -dx),
            Rotation::Degree180 => (-dx, -dy),
            Rotation::Degree270 => (-dy, dx),
        };
        let (dx, dy) = match &el.content {
            Content::Line { end, .. } => (
                if end.x.mm() < 0.0 { -dx } else { dx },
                if end.y.mm() < 0.0 { -dy } else { dy },
            ),
            _ => (dx, dy),
        };
        let mut bounds = el.bounds;
        bounds.width = Length::new((bounds.width.mm() + dx).max(1.0), Unit::Mm)?;
        bounds.height = Length::new((bounds.height.mm() + dy).max(1.0), Unit::Mm)?;
        Ok(self.editor.resize(id, bounds, self.snap()?.grid)?)
    }

    pub fn selected(&self) -> Option<&Element> {
        let id = self.editor.selection().first()?;
        self.editor
            .template()
            .elements
            .iter()
            .find(|el| el.id == *id)
    }

    /// Canvas hit targets must not intercept clicks through an unpainted layer.
    /// The layer list still selects the original editable object.
    pub fn hidden_layers(&self) -> std::collections::BTreeSet<String> {
        let template = self.editor.template();
        let mut bindings = None;
        template
            .elements
            .iter()
            .filter_map(|element| {
                let condition = element.show_when.as_ref()?;
                let inputs = bindings.get_or_insert_with(|| {
                    expr::Bindings::new(&template.variables, self.editor.preview_record()).ok()
                });
                let visible = inputs
                    .as_ref()
                    .and_then(|b| b.evaluate_boolean(condition).ok());
                (visible != Some(true)).then(|| element.id.clone())
            })
            .collect()
    }

    pub fn properties(&self) -> Vec<(Property, String)> {
        if let Some(name) = self.editor.selected_group() {
            return vec![(Property::GroupName, name.into())];
        }
        if self.editor.selection().len() != 1 {
            return Vec::new();
        }
        let Some(el) = self.selected() else {
            return Vec::new();
        };
        let b = el.bounds;
        let mut properties = vec![
            (Property::Name, el.name.clone()),
            (Property::X, b.x.mm().to_string()),
            (Property::Y, b.y.mm().to_string()),
            (Property::Width, b.width.mm().to_string()),
            (Property::Height, b.height.mm().to_string()),
            (Property::Rotation, el.rotation.degrees().to_string()),
        ];
        if !matches!(el.content, Content::RepeatRows { .. })
            && self
                .editor
                .template()
                .variables
                .values()
                .any(|v| matches!(v.kind, ValueType::Boolean | ValueType::LookupTable))
        {
            let condition = match &el.show_when {
                None => String::new(),
                Some(Expr::Field(name)) => name.clone(),
                Some(expr) => serde_json::to_string(expr).expect("validated lookup expression"),
            };
            properties.push((Property::ShowWhen, condition));
        }
        match &el.content {
            Content::RichText { spans, style } => {
                rich_text::properties(self.editor.template(), &mut properties, spans);
                typography::style_properties(self.editor.template(), &mut properties, style);
            }
            Content::ShapedText { value, style } => {
                typography::properties(self.editor.template(), &mut properties, value, style);
                if self
                    .editor
                    .template()
                    .variables
                    .values()
                    .any(|variable| variable.kind == ValueType::LookupTable)
                {
                    properties.push((Property::RepeatTable, String::new()));
                }
            }
            Content::RepeatRows { layout } => rows::properties(&mut properties, layout),
            Content::Vector { path, .. } if editable_path(path) => {
                properties.push((Property::PathPoints, path.len().to_string()));
                for (i, op) in path.iter().enumerate() {
                    if let PathOp::Move { to } | PathOp::Line { to } = op {
                        properties.push((Property::PathX(i), to.x.mm().to_string()));
                        properties.push((Property::PathY(i), to.y.mm().to_string()));
                    }
                }
            }
            Content::Text { text, style } => {
                properties.push((Property::Text, text.clone()));
                properties.push((Property::TextSize, style.size.mm().to_string()));
                properties.push((Property::Binding, String::new()));
            }
            Content::Field { value, style } => {
                properties.push((Property::TextSize, style.size.mm().to_string()));
                if let Expr::Field(name) = value {
                    properties.push((Property::Binding, name.clone()));
                }
            }
            Content::Barcode { style, value } => {
                properties.push((Property::Module, style.module.mm().to_string()));
                match style.symbology {
                    ir::Symbology::DataMatrix | ir::Symbology::Gs1DataMatrix => {
                        properties.push((Property::MatrixGrid, "auto".into()))
                    }
                    ir::Symbology::DataMatrixSquare(n) | ir::Symbology::Gs1DataMatrixSquare(n) => {
                        properties.push((Property::MatrixGrid, n.to_string()))
                    }
                    _ => {}
                }
                if let Expr::Literal(text) = value {
                    properties.push((Property::BarcodeValue, text.clone()));
                }
                if style.symbology != ir::Symbology::Gs1128 {
                    match value {
                        Expr::Literal(_) => properties.push((Property::Binding, String::new())),
                        Expr::Field(name) => properties.push((Property::Binding, name.clone())),
                        _ => (),
                    }
                }
            }
            _ => (),
        }
        if let Some(expression) = el.content.expression() {
            if let Ok(json) = serde_json::to_string(expression) {
                properties.push((Property::Expression, json));
            }
        } else if matches!(el.content, Content::Text { .. }) {
            properties.push((Property::Expression, String::new()));
        }
        properties
    }

    pub fn set_property(&mut self, property: Property, text: &str) -> Result<(), StudioError> {
        if self.editor.selection().len() != 1 && property != Property::GroupName {
            return Err(StudioError::NoSelection);
        }
        let mut selected = self.selected().ok_or(StudioError::NoSelection)?.clone();
        let invalid = |expected| StudioError::Input {
            field: property.label(),
            expected,
        };
        let length = || {
            let value = text
                .trim()
                .parse::<f64>()
                .map_err(|_| invalid("a physical length in mm"))?;
            Ok::<_, StudioError>(Length::new(value, Unit::Mm)?)
        };
        match property {
            Property::PathPoints | Property::PathX(_) | Property::PathY(_) => {
                let Content::Vector { path, .. } = &mut selected.content else {
                    return Err(invalid("an open line path"));
                };
                if !editable_path(path) {
                    return Err(invalid("an open line path"));
                }
                if let Property::PathX(i) | Property::PathY(i) = property {
                    let Some(PathOp::Move { to } | PathOp::Line { to }) = path.get_mut(i) else {
                        return Err(invalid("an existing point"));
                    };
                    let (coordinate, limit) = if property == Property::PathX(i) {
                        (&mut to.x, selected.bounds.width)
                    } else {
                        (&mut to.y, selected.bounds.height)
                    };
                    let value = length()?;
                    if value < Length::ZERO || value > limit {
                        return Err(invalid("a local coordinate within the path bounds"));
                    }
                    *coordinate = value;
                } else {
                    let count = text
                        .trim()
                        .parse::<usize>()
                        .ok()
                        .filter(|n| (2..=16).contains(n))
                        .ok_or_else(|| invalid("2 to 16 points"))?;
                    authoring::resize_polyline(path, count)?;
                }
            }
            Property::Name => selected.name = text.into(),
            Property::X => selected.bounds.x = length()?,
            Property::Y => selected.bounds.y = length()?,
            Property::Width | Property::Height => {
                let mut bounds = selected.bounds;
                if property == Property::Width {
                    bounds.width = length()?;
                } else {
                    bounds.height = length()?;
                }
                return Ok(self.editor.resize(&selected.id, bounds, None)?);
            }
            Property::Rotation => {
                selected.rotation = match text.trim() {
                    "0" => Rotation::None,
                    "90" => Rotation::Degree90,
                    "180" => Rotation::Degree180,
                    "270" => Rotation::Degree270,
                    _ => return Err(invalid("0, 90, 180 or 270 degrees")),
                }
            }
            Property::Emphasize
            | Property::RunText(_)
            | Property::RunFont(_)
            | Property::RunUnderline(_) => {
                rich_text::edit(self.editor.template(), &mut selected, property, text)?;
            }
            Property::ShapedLiteral
            | Property::ShapedSize
            | Property::ShapedFont
            | Property::ShapedFallback
            | Property::ShapedDirection
            | Property::ShapedOverflow
            | Property::ShapedAlignment => typography::edit(
                self.editor.template(),
                &mut selected.content,
                property,
                text,
            )?,
            Property::ShowWhen => {
                selected.show_when = if text.trim().is_empty() {
                    None
                } else if self.editor.template().variables.contains_key(text) {
                    Some(Expr::Field(text.to_owned()))
                } else if text.trim_start().starts_with('{') {
                    Some(serde_json::from_str(text)?)
                } else {
                    Some(Expr::Field(text.trim().to_owned()))
                };
            }
            Property::RepeatTable if selected.show_when.is_some() && !text.trim().is_empty() => {
                return Err(invalid(
                    "clear Show layer when before converting to repeating rows",
                ));
            }
            Property::RepeatTable
            | Property::RepeatHeight
            | Property::RepeatCondition
            | Property::RepeatColumns => rows::edit(&mut selected, property, text)?,
            Property::Text => match &mut selected.content {
                Content::Text { text: content, .. } => *content = text.into(),
                _ => return Err(invalid("a literal text element")),
            },
            Property::BarcodeValue => match &mut selected.content {
                Content::Barcode {
                    value: Expr::Literal(value),
                    ..
                } => *value = text.into(),
                _ => return Err(invalid("a barcode with a fixed value")),
            },
            Property::Binding => return self.bind_field(text),
            Property::GroupName => return Ok(self.editor.rename_group(text)?),
            Property::TextSize => match &mut selected.content {
                Content::Text { style, .. } | Content::Field { style, .. } => {
                    style.size = length()?
                }
                _ => return Err(invalid("a text element")),
            },
            Property::Module => match &mut selected.content {
                Content::Barcode { style, .. } => style.module = length()?,
                _ => return Err(invalid("a barcode element")),
            },
            Property::MatrixGrid => {
                let Content::Barcode { style, .. } = &mut selected.content else {
                    return Err(invalid("a Data Matrix element"));
                };
                use ir::Symbology::{
                    DataMatrix, DataMatrixSquare, Gs1DataMatrix, Gs1DataMatrixSquare,
                };
                let gs1 = match style.symbology {
                    DataMatrix | DataMatrixSquare(_) => false,
                    Gs1DataMatrix | Gs1DataMatrixSquare(_) => true,
                    _ => return Err(invalid("a Data Matrix element")),
                };
                style.symbology = if text.trim() == "auto" {
                    if gs1 { Gs1DataMatrix } else { DataMatrix }
                } else {
                    let n = text
                        .trim()
                        .parse()
                        .ok()
                        .filter(|&n| ir::Symbology::valid_square_grid(n))
                        .ok_or_else(|| invalid("a supported square ECC200 side length or auto"))?;
                    if gs1 {
                        Gs1DataMatrixSquare(n)
                    } else {
                        DataMatrixSquare(n)
                    }
                };
            }
            Property::Expression => {
                let value: Expr = serde_json::from_str(text)?;
                selected.content = match selected.content {
                    Content::Text { style, .. } | Content::Field { style, .. } => {
                        Content::Field { value, style }
                    }
                    Content::ShapedText { style, .. } => Content::ShapedText { value, style },
                    Content::Barcode { style, .. } => Content::Barcode { value, style },
                    _ => return Err(invalid("a text or barcode layer")),
                };
            }
        }
        if self.selected() != Some(&selected) {
            self.editor.replace(selected)?;
        }
        Ok(())
    }

    pub fn variable_text(&self, name: &str) -> String {
        if self.inputs.list_errors.contains_key(name) {
            return String::new();
        }
        self.inputs
            .raw
            .get(name)
            .cloned()
            .unwrap_or_else(|| self.canonical_variable_text(name))
    }

    fn canonical_variable_text(&self, name: &str) -> String {
        self.editor
            .preview_record()
            .get(name)
            .or_else(|| self.editor.template().variables.get(name)?.default.as_ref())
            .map_or_else(String::new, |value| match value {
                Value::Text(v) | Value::Date(v) => v.clone(),
                Value::Integer(v) => v.to_string(),
                Value::Decimal(v) => v.to_string(),
                Value::Boolean(v) => v.to_string(),
                Value::LookupTable(table) => format!("{} rows", table.rows.len()),
            })
    }

    pub fn variable_error(&self, name: &str) -> Option<&str> {
        self.inputs
            .list_errors
            .get(name)
            .or_else(|| self.inputs.errors.get(name))
            .map(String::as_str)
    }

    /// Swap this draft's preview snapshot after the complete record validates.
    pub fn load_preview_data(&mut self, bytes: &[u8]) -> Result<(), StudioError> {
        self.clear_btw_sources();
        if bytes.len() > formats::MAX_INPUT_BYTES {
            return Err(FormatError::InputTooLarge.into());
        }
        self.editor
            .set_preview_record(serde_json::from_slice(bytes)?)?;
        self.inputs = VariableInputs::default();
        self.save_defaults = false;
        Ok(())
    }

    pub fn set_variable(&mut self, name: &str, text: &str) -> Result<(), StudioError> {
        self.clear_btw_sources();
        let kind = self
            .editor
            .template()
            .variables
            .get(name)
            .ok_or_else(|| EditError::UnknownVariable(name.into()))?
            .kind;
        let result: Result<(), StudioError> = parse_value(name, kind, text).and_then(|value| {
            if self.save_defaults {
                self.editor.set_variable_default(name, value)?;
            } else {
                self.editor.edit_preview_value(name, value)?;
            }
            Ok(())
        });
        if let Err(error) = &result {
            self.inputs
                .errors
                .insert(name.to_owned(), error.to_string());
        } else {
            self.inputs.errors.remove(name);
        }
        if result.is_err() || text != self.canonical_variable_text(name) {
            self.inputs.raw.insert(name.to_owned(), text.to_owned());
        } else {
            self.inputs.raw.remove(name);
        }
        result
    }

    pub fn history(&mut self, redo: bool) -> Result<(), StudioError> {
        let changed = if redo {
            self.editor.redo()?
        } else {
            self.editor.undo()?
        };
        if changed {
            self.inputs
                .errors
                .retain(|name, _| self.editor.template().variables.contains_key(name));
            self.inputs
                .raw
                .retain(|name, _| self.inputs.errors.contains_key(name));
        }
        Ok(())
    }

    fn check_variables(&self) -> Result<(), StudioError> {
        self.check_btw_selection()?;
        if let Some(error) = self
            .inputs
            .list_errors
            .values()
            .chain(self.inputs.errors.values())
            .next()
        {
            return Err(StudioError::PendingVariable(error.clone()));
        }
        Ok(())
    }

    pub fn revision(&self) -> Result<RevisionPackage, StudioError> {
        Ok(RevisionPackage::new(self.editor.template())?)
    }

    pub fn render(&self, format: OutputFormat) -> Result<Compiled, StudioError> {
        self.check_variables()?;
        Ok(self
            .editor
            .compile_preview(format, CompileOptions { dpi: self.dpi })?)
    }

    pub fn render_for_print(&self, format: OutputFormat) -> Result<Compiled, StudioError> {
        if !self.editor.preview_record().is_empty() {
            return Err(StudioError::PreviewOnlyPrint);
        }
        self.render(format)
    }

    /// Draft previews may omit individually invalid elements; printable output always uses `render`.
    pub fn preview(&self, format: OutputFormat, dpi: Dpi) -> Result<Preview, StudioError> {
        self.check_btw_selection()?;
        // Draft omission cannot help when a missing list cell resolves to a saved default.
        if !self.inputs.list_errors.is_empty() {
            self.check_variables()?;
        }
        let options = CompileOptions { dpi };
        let mut draft = None;
        let mut issues = Vec::new();
        for _ in 0..64 {
            let template = draft.as_ref().unwrap_or_else(|| self.editor.template());
            match formats::compile(template, self.editor.preview_record(), format, options) {
                Ok(output) => {
                    for code in [
                        "row_hidden",
                        "font_unavailable",
                        "text_shrunk",
                        "font_substitution",
                    ] {
                        issues.extend(
                            output
                                .diagnostics
                                .iter()
                                .filter(|d| d.code == code)
                                .map(|d| format!("{}: {}", d.location, d.message)),
                        );
                    }
                    return Ok(Preview {
                        bytes: output.bytes,
                        issues,
                    });
                }
                Err(error) => {
                    let id = match &error {
                        FormatError::Binding { element, .. }
                        | FormatError::Barcode { element, .. } => element,
                        FormatError::Render { location, .. } => location,
                        _ => return Err(error.into()),
                    };
                    let Some(index) = template.elements.iter().position(|el| &el.id == id) else {
                        return Err(error.into());
                    };
                    if matches!(&template.elements[index].content,Content::Barcode{style,..} if matches!(style.symbology,ir::Symbology::DataMatrixSquare(_)|ir::Symbology::Gs1DataMatrixSquare(_)))
                        && !matches!(error, FormatError::Binding { .. })
                    {
                        return Err(error.into());
                    }
                    let draft = draft.get_or_insert_with(|| self.editor.template().clone());
                    let omitted = draft.elements.remove(index);
                    draft.locked_layers.remove(&omitted.id);
                    draft.groups.retain(|_, members| {
                        members.remove(&omitted.id);
                        members.len() >= 2
                    });
                    issues.push(format!("Element omitted: {error}"));
                }
            }
        }
        Err(StudioError::PreviewLimit)
    }

    pub fn artifact(&self) -> Result<Artifact, StudioError> {
        self.check_variables()?;
        let bytes = match self.output {
            Output::Render(format) => return Ok(self.render(format)?.into()),
            Output::Template => self.editor.template().canonical_json()?,
            Output::Manifest => serde_json::to_vec_pretty(self.revision()?.manifest())?,
            Output::Package => serde_json::to_vec(&self.revision()?)?,
        };
        Ok(Artifact {
            sha256: Sha256Digest::of(&bytes),
            bytes,
            diagnostics: Vec::new(),
        })
    }
}

pub fn delta(dx: f64, dy: f64) -> Result<Point, Invalid> {
    Ok(Point {
        x: Length::new(dx, Unit::Mm)?,
        y: Length::new(dy, Unit::Mm)?,
    })
}

pub fn token_map(text: &str) -> Result<BTreeMap<String, String>, StudioError> {
    if text
        .trim_start()
        .strip_prefix('{')
        .is_some_and(|rest| rest.trim_start().starts_with(['"', '}']))
    {
        return Ok(serde_json::from_str(text)?);
    }
    let mut tokens = BTreeMap::new();
    for (index, source) in text.lines().enumerate() {
        if source.trim().is_empty() {
            continue;
        }
        let (token, variable) = source
            .split_once('=')
            .ok_or(StudioError::Token(index + 1))?;
        let (token, variable) = (token.trim(), variable.trim());
        if token.is_empty()
            || variable.is_empty()
            || tokens
                .insert(token.to_owned(), variable.to_owned())
                .is_some()
        {
            return Err(StudioError::Token(index + 1));
        }
    }
    Ok(tokens)
}

fn parse_value(name: &str, kind: ValueType, raw: &str) -> Result<Option<Value>, StudioError> {
    let invalid = |expected| StudioError::Input {
        field: name.into(),
        expected,
    };
    if raw.is_empty() && !matches!(kind, ValueType::Text | ValueType::LookupTable) {
        return Ok(None);
    }
    let value = match kind {
        ValueType::Text => Value::Text(raw.into()),
        ValueType::Integer => Value::Integer(raw.parse().map_err(|_| invalid("an integer"))?),
        ValueType::Decimal => Value::Decimal(raw.parse().map_err(|_| invalid("a decimal number"))?),
        ValueType::Boolean => match raw.trim().to_ascii_lowercase().as_str() {
            "true" => Value::Boolean(true),
            "false" => Value::Boolean(false),
            _ => return Err(invalid("true or false")),
        },
        ValueType::Date => Value::Date(raw.into()),
        ValueType::LookupTable => return Err(invalid("a lookup table in a preview record file")),
    };
    if !value.valid() {
        return Err(invalid(if kind == ValueType::Date {
            "a date in YYYY-MM-DD"
        } else {
            "a finite number"
        }));
    }
    Ok(Some(value))
}

/// Screen-oriented geometry and the local bottom-right resize handle in label millimetres.
pub fn element_frame(el: &Element) -> ([f64; 4], [f64; 2]) {
    let b = el.bounds;
    let (x, y, w, h) = (b.x.mm(), b.y.mm(), b.width.mm(), b.height.mm());
    if let Content::Line { end, stroke } = &el.content {
        let (dx, dy) = (end.x.mm(), end.y.mm());
        let (dx, dy) = match el.rotation {
            Rotation::None => (dx, dy),
            Rotation::Degree90 => (-dy, dx),
            Rotation::Degree180 => (-dx, -dy),
            Rotation::Degree270 => (dy, -dx),
        };
        let weight = stroke.mm();
        return (
            [
                x + dx.min(0.0) - weight / 2.0,
                y + dy.min(0.0) - weight / 2.0,
                dx.abs() + weight,
                dy.abs() + weight,
            ],
            [x + dx, y + dy],
        );
    }
    match el.rotation {
        Rotation::None => ([x, y, w, h], [x + w, y + h]),
        Rotation::Degree90 => ([x - h, y, h, w], [x - h, y + w]),
        Rotation::Degree180 => ([x - w, y - h, w, h], [x - w, y - h]),
        Rotation::Degree270 => ([x, y - w, h, w], [x + h, y - w]),
    }
}
