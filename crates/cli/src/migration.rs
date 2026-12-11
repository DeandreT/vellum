use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use clap::Args;
use formats::{FormatError, ImportOptions, Imported, InputFormat, MigrationOrigin};
use ir::{Dpi, RevisionPackage, Sha256Digest};
use serde_json::{Value, json};

use crate::{Result, diagnostics, is_package, json_file, load_template, read, save, stdout};

#[derive(Args)]
pub(super) struct Source {
    #[arg(long, default_value_t = 203)]
    dpi: u16,
    /// JSON object mapping exact capture tokens to variable names.
    #[arg(long)]
    token_map: Option<PathBuf>,
    /// JSON object mapping source field names to local record keys.
    #[arg(long)]
    field_map: Option<PathBuf>,
    /// JSON object mapping exact gLabels font families to "monospace".
    #[arg(long)]
    font_map: Option<PathBuf>,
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
    #[arg(short, long)]
    output_dir: PathBuf,
    /// Refuse all unsupported features, in addition to unresolved required inputs.
    #[arg(long)]
    strict: bool,
    #[command(flatten)]
    source: Source,
}

impl Source {
    fn load(&self, path: &Path) -> Result<(Imported, MigrationOrigin)> {
        let (mut imported, origin) = if is_package(path) {
            if self.font_map.is_some() {
                return Err(
                    io::Error::other("font mapping requires the original gLabels layout").into(),
                );
            }
            (
                Imported {
                    template: load_template(path)?,
                    diagnostics: Vec::new(),
                },
                MigrationOrigin::Editable,
            )
        } else {
            let format = InputFormat::from_path(path)?;
            // Some formats are refused based on extension without examining their bytes.
            let input = if format == InputFormat::Btw {
                Vec::new()
            } else {
                read(path)?
            };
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
            let imported = if let Some(path) = &self.font_map {
                if format != InputFormat::Glabels {
                    return Err(io::Error::other("font mapping requires a gLabels layout").into());
                }
                formats::import_with_font_map(format, &input, &options, &json_file(path)?)?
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
    let (imported, origin) = source.load(path)?;
    let mut result = json!({ "template": imported.template, "diagnostics": imported.diagnostics });
    if report {
        result["migration"] = json!(imported.migration_report(origin, false));
    }
    stdout(&result)
}

pub(super) fn convert(
    input: &Path,
    output: &Path,
    source: &Source,
    strict: bool,
    report: bool,
) -> Result<()> {
    let (imported, origin) = source.load(input)?;
    diagnostics(&imported.diagnostics)?;
    let mut result = write(&imported, output, strict)?;
    if report {
        result["migration"] = json!(imported.migration_report(origin, strict));
    }
    stdout(&result)
}

fn write(imported: &Imported, output: &Path, strict: bool) -> Result<Value> {
    imported.require_conversion(strict)?;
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
        if !self.output_dir.is_dir() {
            return Err(io::Error::other("batch output directory must already exist").into());
        }
        let mut failed = 0;
        let results: Vec<_> = self
            .inputs
            .iter()
            .map(|input| {
                let mut result = json!({ "input": input.to_string_lossy() });
                match self.convert_one(input, &mut result) {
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

    fn convert_one(&self, input: &Path, result: &mut Value) -> Result<()> {
        reportable_path(input)?;
        let mut name = input
            .file_name()
            .ok_or_else(|| io::Error::other("batch input must name a file"))?
            .to_os_string();
        name.push(".vellum");
        let output = self.output_dir.join(name);
        let (imported, origin) = self.source.load(input)?;
        result["migration"] = json!(imported.migration_report(origin, self.strict));
        result["output"] = write(&imported, &output, self.strict)?;
        Ok(())
    }
}
