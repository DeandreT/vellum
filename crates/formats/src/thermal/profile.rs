use std::collections::BTreeMap;

use ir::{Dpi, Record, Sha256Digest, Template};
use serde::{Deserialize, Serialize};

use super::{ZplMedia, export, resident, resident_lines};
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
    ResidentRecall(LineResident),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResidentDialect {
    Tspl2Basic,
    Epl2PageMode,
    CpclFormatFile,
}

impl ResidentDialect {
    pub(super) fn format(self) -> OutputFormat {
        match self {
            Self::Tspl2Basic => OutputFormat::Tspl,
            Self::Epl2PageMode => OutputFormat::Epl,
            Self::CpclFormatFile => OutputFormat::Cpcl,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineResident {
    pub dialect: ResidentDialect,
    pub form: String,
    pub field_widths: BTreeMap<String, usize>,
    #[serde(default)]
    pub graphics: BTreeMap<String, String>,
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
                    "zpl_recall requires ZPL output",
                ));
            }
            ThermalOutput::ResidentRecall(profile) => {
                check_dialect(profile, format, self.dpi)?;
                let bytes = resident_lines::recall(&scene, profile, self.dpi, inventory)?;
                scene.diagnostics.push(Diagnostic::warning(
                    "resident_inventory",
                    "thermal profile",
                    "Recall used the supplied station inventory; verify the resident objects on the printer.",
                ));
                bytes
            }
            ThermalOutput::Native | ThermalOutput::Raster => {
                if inventory.is_some() {
                    return Err(FormatError::render(
                        "thermal profile",
                        "an inventory is only applicable to stored form recall",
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
        super::require_monochrome(template)?;
        if self.media.is_some() {
            return Err(unsupported_media());
        }
        match &self.output {
            ThermalOutput::ZplRecall(profile) if self.format == OutputFormat::Zpl => {
                template.validate()?;
                resident::provision(template, profile, self.dpi, font)
            }
            ThermalOutput::ResidentRecall(profile) => {
                check_dialect(profile, self.format, self.dpi)?;
                if font.is_some() {
                    return Err(FormatError::render(
                        "thermal profile",
                        "this resident dialect uses built-in fonts; font download is unsupported",
                    ));
                }
                template.validate()?;
                resident_lines::provision(template, profile, self.dpi)
            }
            _ => Err(FormatError::render(
                "thermal profile",
                "provisioning requires a matching resident form profile",
            )),
        }
    }
}

fn check_dialect(
    profile: &LineResident,
    format: OutputFormat,
    dpi: Dpi,
) -> Result<(), FormatError> {
    if profile.dialect.format() != format {
        return Err(FormatError::render(
            "thermal profile",
            "declared resident dialect does not match the output language",
        ));
    }
    if matches!(profile.dialect, ResidentDialect::CpclFormatFile) && dpi != Dpi::THERMAL {
        return Err(FormatError::render(
            "thermal profile",
            "the CPCL format-file profile requires 203 dpi stock and the 200/200 CPCL header",
        ));
    }
    Ok(())
}

fn unsupported_media() -> FormatError {
    FormatError::render(
        "thermal profile media",
        "media requests require native or raster ZPL",
    )
}
