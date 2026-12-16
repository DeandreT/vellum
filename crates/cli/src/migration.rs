use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use clap::Args;
use formats::{FontMap, FormatError, ImportOptions, Imported, InputFormat, MigrationOrigin};
use ir::{Dpi, RevisionPackage, Sha256Digest};
use serde_json::{Value, json};

use crate::{Result, diagnostics, is_package, json_file, load_template, read, save, stdout};

mod compatibility;
pub(super) use compatibility::{LocalFonts, require_ready};

#[derive(Args)]
pub(super) struct Source {
    /// Check compatibility without writing. A blocked report exits with status 1.
    #[arg(long)]
    preflight: bool,
    /// Print preflight as JSON instead of text.
    #[arg(long, requires = "preflight")]
    json: bool,
    /// Include exact installed matches and optional bundled replacements, without selecting any.
    #[arg(long, requires = "preflight")]
    discover: bool,
    #[command(flatten)]
    local: LocalFonts,
    #[arg(long, default_value_t = 203)]
    dpi: u16,
    /// JSON object mapping exact capture tokens to variable names.
    #[arg(long)]
    token_map: Option<PathBuf>,
    /// JSON object mapping source field names to local record keys.
    #[arg(long)]
    field_map: Option<PathBuf>,
    /// JSON keyed by original face: "monospace", embedded, linked, substitute or symbols.
    /// For .vellum/.vpack, relink by original name into a new editable copy.
    #[arg(long)]
    font_map: Option<PathBuf>,
    /// Approve only explicit substitute identities in --font-map. Never choose a fallback.
    #[arg(long, requires = "font_map")]
    allow_substitutes: bool,
    /// JSON object with normalized `from` and replacement `to` stock.
    #[arg(long)]
    stock_map: Option<PathBuf>,
    /// JSON mapping exact SVG image references to local PNG paths relative to the map.
    #[arg(long)]
    asset_map: Option<PathBuf>,
    /// PDF page to import (one-based).
    #[arg(long, default_value_t = 1)]
    pdf_page: u32,
    /// Zebra Print-to-File capture accompanying a source layout.
    #[arg(long)]
    nicelabel_fallback: Option<PathBuf>,
}

#[derive(Args)]
pub(super) struct ImportBatch {
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    /// Existing directory that receives one `<input filename>.vellum` per successful input.
    #[arg(
        short,
        long,
        required_unless_present = "preflight",
        conflicts_with = "preflight"
    )]
    output_dir: Option<PathBuf>,
    /// Refuse all unsupported features, in addition to unresolved required inputs.
    #[arg(long)]
    strict: bool,
    #[command(flatten)]
    source: Source,
}

impl Source {
    fn load(&self, path: &Path, fonts: &FontMap) -> Result<(Imported, MigrationOrigin)> {
        let (mut imported, origin) =
            if is_package(path) || InputFormat::from_path(path)? == InputFormat::Vellum {
                let mut template = load_template(path)?;
                if self.font_map.is_some() {
                    template = formats::relink(&template, fonts)?;
                }
                (
                    Imported {
                        template,
                        diagnostics: Vec::new(),
                    },
                    MigrationOrigin::Editable,
                )
            } else {
                let format = InputFormat::from_path(path)?;
                let input = read(path)?;
                let options = ImportOptions {
                    dpi: Dpi::try_from(self.dpi)?,
                    tokens: self
                        .token_map
                        .as_deref()
                        .map(json_file::<BTreeMap<String, String>>)
                        .transpose()?
                        .unwrap_or_default(),
                    pdf_page: self.pdf_page,
                    nicelabel_fallback: self.nicelabel_fallback.as_deref().map(read).transpose()?,
                };
                let imported = if self.font_map.is_some() {
                    if !matches!(format, InputFormat::Glabels | InputFormat::Btw) {
                        return Err(io::Error::other(
                            "font mapping requires a .glabels or .btw layout",
                        )
                        .into());
                    }
                    formats::import_with_font_map(format, &input, &options, fonts)?
                } else if format == InputFormat::Svg
                    && let Some(path) = &self.asset_map
                {
                    import_svg(&input, path)?
                } else {
                    formats::import(format, &input, &options)?
                };
                let origin = if matches!(
                    format,
                    InputFormat::Zpl
                        | InputFormat::Epl
                        | InputFormat::Tspl
                        | InputFormat::Cpcl
                        | InputFormat::Prn
                        | InputFormat::Svg
                        | InputFormat::Pdf
                ) || imported
                    .diagnostics
                    .iter()
                    .any(|item| item.code == "nicelabel_fallback")
                {
                    MigrationOrigin::RenderedCapture
                } else {
                    MigrationOrigin::Editable
                };
                (imported, origin)
            };
        if let Some(map) = &self.field_map {
            imported = imported.map_fields(&json_file(map)?)?;
        }
        if let Some(map) = &self.stock_map {
            imported = imported.map_stock(&json_file(map)?)?;
        }
        Ok((imported, origin))
    }
}

fn import_svg(bytes: &[u8], map_path: &Path) -> Result<Imported> {
    let map: BTreeMap<String, PathBuf> = json_file(map_path)?;
    let root = map_path.parent().unwrap_or(Path::new("."));
    Ok(formats::import_svg_with_assets(bytes, &|reference| {
        let Some(path) = map.get(reference) else {
            return Ok(None);
        };
        let path = root.join(path);
        let error = |message: String| FormatError::Migration {
            location: reference.to_owned(),
            message,
        };
        let metadata = fs::metadata(&path).map_err(|err| error(err.to_string()))?;
        if !metadata.is_file() {
            return Err(error("mapped PNG must be a regular file".into()));
        }
        read(&path).map(Some).map_err(|err| error(err.to_string()))
    })?)
}

pub(super) fn inspect(path: &Path, source: &Source, report: bool) -> Result<()> {
    if source.preflight {
        return source.check(&[path.to_owned()], false);
    }
    source.local.register()?;
    if is_package(path) {
        if source.field_map.is_some() || source.stock_map.is_some() || source.font_map.is_some() {
            return Err(io::Error::other(
                "inspect shows the package as stored; use import to map fields or stock",
            )
            .into());
        }
        let package: RevisionPackage = json_file(path)?;
        let imported = Imported {
            template: package.verify()?,
            diagnostics: Vec::new(),
        };
        let mut result = json!({ "manifest": package.manifest(), "template": imported.template });
        if report {
            result["migration"] =
                json!(imported.migration_report(MigrationOrigin::Editable, false));
        }
        return stdout(&result);
    }
    let (imported, origin) = source.load(path, &source.approved_fonts()?)?;
    let mut result = json!({ "template": imported.template, "diagnostics": imported.diagnostics });
    if report {
        result["migration"] = json!(imported.migration_report(origin, false));
    }
    stdout(&result)
}

pub(super) fn convert(
    input: &Path,
    output: Option<&Path>,
    source: &Source,
    strict: bool,
    report: bool,
) -> Result<()> {
    if source.preflight {
        return source.check(&[input.to_owned()], strict);
    }
    let output = output.ok_or("Specify --output or --preflight.")?;
    source.local.register()?;
    let (imported, origin) = source.load(input, &source.approved_fonts()?)?;
    diagnostics(&imported.diagnostics)?;
    let mut result = write(&imported, output, strict)?;
    if report {
        result["migration"] = json!(imported.migration_report(origin, strict));
    }
    stdout(&result)
}

fn write(imported: &Imported, output: &Path, strict: bool) -> Result<Value> {
    imported.require_conversion(strict)?;
    require_ready(&imported.template)?;
    let path = reportable_path(output)?;
    let bytes = imported.template.canonical_json()?;
    save(output, &bytes)?;
    Ok(json!({ "path": path, "bytes": bytes.len(), "sha256": Sha256Digest::of(&bytes) }))
}

fn reportable_path(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::other(format!("path is not valid UTF-8: {}", path.display())))
}

impl ImportBatch {
    pub(super) fn run(self) -> Result<()> {
        if self.source.preflight {
            return self.source.check(&self.inputs, self.strict);
        }
        let dir = self
            .output_dir
            .as_deref()
            .ok_or("Specify --output-dir or --preflight.")?;
        if !dir.is_dir() {
            return Err(io::Error::other("batch output directory must already exist").into());
        }
        self.source.local.register()?;
        let fonts = self.source.approved_fonts()?;
        let mut failed = 0;
        let results: Vec<_> = self
            .inputs
            .iter()
            .map(|input| {
                let mut result = json!({ "input": input.to_string_lossy() });
                match self.convert_one(input, dir, &fonts, &mut result) {
                    Ok(()) => {}
                    Err(error) => {
                        failed += 1;
                        result["error"] = json!(error.to_string());
                    }
                }
                result
            })
            .collect();
        stdout(&json!({ "results": results }))?;
        if failed != 0 {
            return Err(
                io::Error::other(format!("{failed} batch input(s) were not converted")).into(),
            );
        }
        Ok(())
    }

    fn convert_one(
        &self,
        input: &Path,
        dir: &Path,
        fonts: &FontMap,
        result: &mut Value,
    ) -> Result<()> {
        reportable_path(input)?;
        let mut name = input
            .file_name()
            .ok_or_else(|| io::Error::other("batch input must name a file"))?
            .to_os_string();
        name.push(".vellum");
        let output = dir.join(name);
        let (imported, origin) = self.source.load(input, fonts)?;
        result["migration"] = json!(imported.migration_report(origin, self.strict));
        result["output"] = write(&imported, &output, self.strict)?;
        Ok(())
    }
}
