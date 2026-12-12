use std::collections::BTreeMap;

use ir::{Dpi, Record, Sha256Digest, Template};
use serde::{Deserialize, Serialize};

use super::{ZplMedia, export, resident};
use crate::{CompileOptions, Compiled, Diagnostic, FormatError, OutputFormat, scene::Scene};

/// A declared station language, geometry, and rendering policy. This describes
/// intended capabilities; it does not detect or qualify printer firmware.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThermalProfile {
    pub format: OutputFormat,
    pub dpi: Dpi,
    pub output: ThermalOutput,
    pub media: Option<ZplMedia>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ThermalOutput {
    Native,
    Raster,
    ZplRecall(ZplResident),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZplResident {
    pub form: String,
    #[serde(default)]
    pub graphics: BTreeMap<String, String>,
    pub font: Option<ResidentFont>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResidentFont {
    pub name: String,
    pub sha256: Sha256Digest,
}

/// Operator-provided station inventory. Digests describe the exact provisioned
/// asset versions, not a software claim that a printer retained the objects.
#[derive(Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResidentInventory {
    pub assets: BTreeMap<String, Sha256Digest>,
}

pub struct Provisioning {
    pub bytes: Vec<u8>,
    pub inventory: ResidentInventory,
}

impl ThermalProfile {
    pub fn compile(
        &self,
        template: &Template,
        data: &Record,
        format: OutputFormat,
        options: CompileOptions,
        inventory: Option<&ResidentInventory>,
    ) -> Result<Compiled, FormatError> {
        if self.format != format || self.dpi != options.dpi || !format.is_thermal() {
            return Err(FormatError::render(
                "thermal profile",
                "declared language and DPI must match the requested thermal output",
            ));
        }
        let media_commands = match &self.media {
            Some(media)
                if format == OutputFormat::Zpl
                    && matches!(self.output, ThermalOutput::Native | ThermalOutput::Raster) =>
            {
                media.commands(&template.stock)?
            }
            Some(_) => return Err(unsupported_media()),
            None => String::new(),
        };
        let mut scene = Scene::new(template, data, format)?;
        let bytes = match &self.output {
            ThermalOutput::ZplRecall(profile) if format == OutputFormat::Zpl => {
                let bytes = resident::recall(&scene, profile, self.dpi, inventory)?;
                scene.diagnostics.push(Diagnostic::warning(
                    "resident_inventory",
                    "thermal profile",
                    "ZPL recall used the supplied station inventory; verify the resident objects on the printer.",
                ));
                bytes
            }
            ThermalOutput::ZplRecall(_) => {
                return Err(FormatError::render(
                    "thermal profile",
                    "stored form recall is supported only for ZPL",
                ));
            }
            ThermalOutput::Native | ThermalOutput::Raster => {
                if inventory.is_some() {
                    return Err(FormatError::render(
                        "thermal profile",
                        "an inventory is only applicable to ZPL stored form recall",
                    ));
                }
                let mode = match self.output {
                    ThermalOutput::Native => export::Policy::Native,
                    _ => export::Policy::Raster,
                };
                export::compile_with(&mut scene, format, self.dpi, mode, &media_commands)?
            }
        };
        Ok(Compiled {
            format,
            sha256: Sha256Digest::of(&bytes),
            bytes,
            diagnostics: scene.diagnostics,
        })
    }

    /// Build an offline, explicit provisioning artifact. It is not a print job.
    pub fn provision(
        &self,
        template: &Template,
        font: Option<&[u8]>,
    ) -> Result<Provisioning, FormatError> {
        if self.media.is_some() {
            return Err(unsupported_media());
        }
        match &self.output {
            ThermalOutput::ZplRecall(profile) if self.format == OutputFormat::Zpl => {
                template.validate()?;
                resident::provision(template, profile, self.dpi, font)
            }
            _ => Err(FormatError::render(
                "thermal profile",
                "provisioning requires a ZPL stored form profile",
            )),
        }
    }
}

fn unsupported_media() -> FormatError {
    FormatError::render(
        "thermal profile media",
        "media requests require native or raster ZPL",
    )
}
