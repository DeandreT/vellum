//! Label imports and deterministic rendering targets.

mod batch;
mod btw;
mod compatibility;
pub use btw::BtwFormSources;
pub use compatibility::{
    FontResource, Preflight, matches_font_request, preflight, preflight_btw, relink,
};
pub mod evidence;
pub use evidence::{EvidenceBudget, EvidenceError, Evidenced, compile_with_evidence};
mod ingest;
mod migration;
mod pdf;
mod raster;
mod rows;
mod scene;
#[cfg(feature = "serial-job")]
pub mod serial_job;
mod sheet;
mod svg;
mod thermal;
mod typography;
mod vendor;
pub mod workstation;

use std::{collections::BTreeMap, path::Path};

use ir::{Dpi, Record, Sha256Digest, Template};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use batch::{BatchPages, compile_batch_pdf};
pub use migration::{
    FontMap, FontTarget, ImportMappings, MigrationOrigin, MigrationReport, StockMapping,
    SymbolMapping,
};
pub use sheet::{SheetSelection, compile_sheet_pdf};
pub use thermal::{
    LineResident, Provisioning, ResidentDialect, ResidentFont, ResidentInventory, ThermalOutput,
    ThermalProfile, ZplFinishing, ZplImport, ZplMedia, ZplMediaMode, ZplResident, ZplSensor,
    import_zpl_with_stock,
};

pub const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputFormat {
    Vellum,
    Zpl,
    Epl,
    Tspl,
    Cpcl,
    Svg,
    Pdf,
    Dymo,
    Brother,
    Glabels,
    Nicelabel,
    Prn,
    Btw,
}

impl InputFormat {
    pub fn from_path(path: &Path) -> Result<Self, FormatError> {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        match extension.to_ascii_lowercase().as_str() {
            "vellum" => Ok(Self::Vellum),
            "zpl" => Ok(Self::Zpl),
            "epl" | "epl2" => Ok(Self::Epl),
            "tspl" | "tspl2" => Ok(Self::Tspl),
            "cpcl" => Ok(Self::Cpcl),
            "svg" => Ok(Self::Svg),
            "pdf" => Ok(Self::Pdf),
            "dymo" | "label" => Ok(Self::Dymo),
            "lbx" => Ok(Self::Brother),
            "glabels" => Ok(Self::Glabels),
            "nlbl" => Ok(Self::Nicelabel),
            "prn" => Ok(Self::Prn),
            "btw" => Ok(Self::Btw),
            _ => Err(FormatError::UnknownExtension(extension.to_owned())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    Zpl,
    Epl,
    Tspl,
    Cpcl,
    Svg,
    Html,
    Pdf,
    Png,
}

impl OutputFormat {
    pub const fn is_thermal(self) -> bool {
        matches!(self, Self::Zpl | Self::Epl | Self::Tspl | Self::Cpcl)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Warning,
    Unsupported,
    Info,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    /// Command/element/page/object location in the source or target.
    pub location: String,
    pub message: String,
}

impl Diagnostic {
    fn new(
        severity: Severity,
        code: &str,
        location: impl ToString,
        message: impl ToString,
    ) -> Self {
        Self {
            severity,
            code: code.into(),
            location: location.to_string(),
            message: message.to_string(),
        }
    }

    fn unsupported(location: impl ToString, message: impl ToString) -> Self {
        Self::new(
            Severity::Unsupported,
            "unsupported_feature",
            location,
            message,
        )
    }

    fn warning(code: &str, location: impl ToString, message: impl ToString) -> Self {
        Self::new(Severity::Warning, code, location, message)
    }

    fn info(code: &str, location: impl ToString, message: impl ToString) -> Self {
        Self::new(Severity::Info, code, location, message)
    }
}

#[derive(Debug, Error)]
pub enum FormatError {
    #[error("unrecognized input extension: {0}")]
    UnknownExtension(String),
    #[error("input exceeds the maximum supported byte length")]
    InputTooLarge,
    #[error("malformed {format:?} at {location}: {message}")]
    Parse {
        format: InputFormat,
        location: String,
        message: String,
    },
    #[error(
        "Unrecognized .btw file. Choose an original, unprotected design. For a separate capture, use Print to File with a ZPL driver."
    )]
    BarTenderBinary,
    #[error("binding failed for {element}: {source}")]
    Binding {
        element: String,
        #[source]
        source: expr::BindingError,
    },
    #[error("invalid barcode for {element}: {source}")]
    Barcode {
        element: String,
        #[source]
        source: barcode::BarcodeError,
    },
    #[error("cannot render {location}: {message}")]
    Render { location: String, message: String },
    #[error("migration blocked at {location}: {message}")]
    Migration { location: String, message: String },
    #[error("strict import refused unsupported features")]
    StrictImport,
    #[error(transparent)]
    Invalid(#[from] ir::Invalid),
}

impl FormatError {
    fn parse(format: InputFormat, location: impl ToString, message: impl ToString) -> Self {
        Self::Parse {
            format,
            location: location.to_string(),
            message: message.to_string(),
        }
    }

    fn render(location: impl ToString, message: impl ToString) -> Self {
        Self::Render {
            location: location.to_string(),
            message: message.to_string(),
        }
    }

    /// Legacy row and visibility errors have human-readable context. Review
    /// needs the same typed capacity refusal as an ordinary field expression.
    fn contextual_binding(
        element: &str,
        source: expr::BindingError,
        review: bool,
        context: impl FnOnce() -> String,
    ) -> Self {
        if review && matches!(source, expr::BindingError::Limit) {
            Self::Binding {
                element: element.into(),
                source,
            }
        } else if review {
            Self::render(element, context())
        } else {
            Self::render(element, format!("{}: {source}", context()))
        }
    }
}

#[derive(Clone, Debug)]
pub struct ImportOptions {
    pub dpi: Dpi,
    /// Exact, case-sensitive print-capture tokens mapped to text variables.
    pub tokens: BTreeMap<String, String>,
    /// One-based page index for PDF files.
    pub pdf_page: u32,
    /// Optional Zebra capture accompanying a NiceLabel document.
    pub nicelabel_fallback: Option<Vec<u8>>,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            dpi: Dpi::THERMAL,
            tokens: BTreeMap::new(),
            pdf_page: 1,
            nicelabel_fallback: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CompileOptions {
    pub dpi: Dpi,
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self { dpi: Dpi::THERMAL }
    }
}

#[derive(Clone, Debug)]
pub struct Imported {
    pub template: Template,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug)]
pub struct Compiled {
    pub format: OutputFormat,
    pub bytes: Vec<u8>,
    pub sha256: Sha256Digest,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn import(
    format: InputFormat,
    bytes: &[u8],
    options: &ImportOptions,
) -> Result<Imported, FormatError> {
    import_with_font_map(format, bytes, options, &FontMap::new())
}

/// Import an editable layout with explicit source font substitutions.
pub fn import_with_font_map(
    format: InputFormat,
    bytes: &[u8],
    options: &ImportOptions,
    fonts: &FontMap,
) -> Result<Imported, FormatError> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(FormatError::InputTooLarge);
    }
    if !fonts.is_empty() && !matches!(format, InputFormat::Glabels | InputFormat::Btw) {
        return Err(FormatError::Migration {
            location: "font map".into(),
            message: "Font mapping requires a .glabels or .btw layout.".into(),
        });
    }
    let imported = match format {
        InputFormat::Vellum => Imported {
            template: Template::from_json(bytes)?,
            diagnostics: vec![],
        },
        InputFormat::Zpl
        | InputFormat::Epl
        | InputFormat::Tspl
        | InputFormat::Cpcl
        | InputFormat::Prn => thermal::import(format, bytes, options)?,
        InputFormat::Svg => return import_svg_with_assets(bytes, &|_| Ok(None)),
        InputFormat::Pdf => pdf::import(bytes, options.pdf_page)?,
        InputFormat::Dymo
        | InputFormat::Brother
        | InputFormat::Glabels
        | InputFormat::Nicelabel => vendor::import(format, bytes, options, fonts)?,
        InputFormat::Btw => compatibility::import(bytes, fonts)?,
    };
    imported.template.validate()?;
    Ok(imported)
}

/// Supplies operator-selected PNG bytes by exact SVG image reference.
pub type SvgAssetLookup<'a> = dyn Fn(&str) -> Result<Option<Vec<u8>>, FormatError> + 'a;

/// Import SVG using an explicit lookup for linked PNGs. Reference strings are
/// lookup keys; the importer never opens a path or fetches a URL.
pub fn import_svg_with_assets(
    bytes: &[u8],
    lookup: &SvgAssetLookup<'_>,
) -> Result<Imported, FormatError> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(FormatError::InputTooLarge);
    }
    let imported = svg::import(bytes, lookup)?;
    imported.template.validate()?;
    Ok(imported)
}

/// Choose a whole-dot module width that leaves room for the symbol's quiet zones.
pub fn fit_barcode_module_width(
    symbology: ir::Symbology,
    payload: &str,
    width: ir::Length,
    preferred: ir::Length,
    dpi: Dpi,
) -> Result<ir::Length, FormatError> {
    let modules = barcode::encode(symbology, payload).map_err(|source| FormatError::Barcode {
        element: "barcode".into(),
        source,
    })?;
    let [_, right, _, left] = modules.quiet();
    let dots = ir::Unit::Dots(dpi);
    let fit = (width.in_unit(dots) / (modules.width() + left + right) as f64).floor();
    if fit < 1.0 {
        return Err(FormatError::render(
            "barcode",
            format!(
                "the barcode and quiet zones need more width at {} DPI",
                dpi.get()
            ),
        ));
    }
    let preferred = f64::from(preferred.dots(dpi).max(1));
    Ok(ir::Length::new(fit.min(preferred), dots)?)
}

pub fn compile(
    template: &Template,
    data: &Record,
    format: OutputFormat,
    options: CompileOptions,
) -> Result<Compiled, FormatError> {
    let mut scene = scene::Scene::new(template, data, format)?;
    compile_scene(&mut scene, format, options)
}

fn compile_scene(
    scene: &mut scene::Scene<'_>,
    format: OutputFormat,
    options: CompileOptions,
) -> Result<Compiled, FormatError> {
    let bytes = match format {
        OutputFormat::Zpl | OutputFormat::Epl | OutputFormat::Tspl | OutputFormat::Cpcl => {
            thermal::compile(scene, format, options.dpi)?
        }
        OutputFormat::Svg | OutputFormat::Html => svg::export(scene, format == OutputFormat::Html)?,
        OutputFormat::Pdf => pdf::export(scene)?,
        OutputFormat::Png => raster::export(scene, options.dpi)?,
    };
    Ok(Compiled {
        format,
        sha256: Sha256Digest::of(&bytes),
        bytes,
        diagnostics: std::mem::take(&mut scene.diagnostics),
    })
}

pub use typography::{span_boundaries, validate_font, validate_span_boundaries};
