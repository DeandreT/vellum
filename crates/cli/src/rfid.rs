use std::{io, path::PathBuf};

use clap::{Args, Subcommand};
use expr::{Bindings, gs1::Gs1Data};
use formats::{CompileOptions, MAX_INPUT_BYTES, OutputFormat};
use ir::{Content, Dpi, Record, Sha256Digest, Symbology, Template};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Result, diagnostics, json_file, load_template, save, stdout};

pub(crate) const VERSION: u8 = 1;

#[derive(Args)]
pub(crate) struct Rfid {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Bundle unchanged ZPL and six EPC payload words. Does not submit or encode.
    Prepare(Prepare),
}

#[derive(Args)]
struct Prepare {
    input: PathBuf,
    #[arg(long)]
    data: PathBuf,
    /// Typed record for the distinct adjacent control label.
    #[arg(long)]
    control_data: PathBuf,
    #[arg(long)]
    profile: PathBuf,
    #[arg(long)]
    attempt_id: String,
    #[arg(long)]
    target_item: String,
    #[arg(long)]
    control_item: String,
    #[arg(long)]
    target_tid: Option<String>,
    #[arg(long)]
    control_tid: Option<String>,
    #[arg(short, long)]
    output: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    schema_version: u8,
    id: String,
    epc_scheme: Scheme,
    device: Device,
    label_dpi: u16,
    barcode_element: String,
    company_prefix: String,
    partition: u8,
    filter: u8,
}

#[derive(Serialize, Deserialize)]
enum Scheme {
    #[serde(rename = "sscc-96")]
    Sscc96,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Device {
    Gen2EpcPayload,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Artifact {
    schema_version: u8,
    profile: Profile,
    pub attempt_id: String,
    pub label: Label,
    pub target: ExpectedItem,
    pub control: ExpectedItem,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Label {
    pub format: OutputFormat,
    pub sha256: Sha256Digest,
    pub zpl: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExpectedItem {
    pub item_id: String,
    pub tid_hex: Option<String>,
    pub sscc: String,
    pub epc_hex: String,
}

impl Rfid {
    pub fn run(self) -> Result<()> {
        match self.command {
            Command::Prepare(args) => args.run(),
        }
    }
}

impl Prepare {
    fn run(self) -> Result<()> {
        let profile: Profile = json_file(&self.profile)?;
        profile.validate()?;
        let template = load_template(&self.input)?;
        let record = json_file(&self.data)?;
        let target = profile.item(&template, &record, self.target_item, self.target_tid)?;
        let control = profile.item(
            &template,
            &json_file(&self.control_data)?,
            self.control_item,
            self.control_tid,
        )?;
        let compiled = formats::compile(
            &template,
            &record,
            OutputFormat::Zpl,
            CompileOptions {
                dpi: Dpi::try_from(profile.label_dpi)?,
            },
        )?;
        diagnostics(&compiled.diagnostics)?;
        let artifact = Artifact {
            schema_version: VERSION,
            profile,
            attempt_id: self.attempt_id,
            label: Label {
                format: compiled.format,
                sha256: compiled.sha256,
                zpl: String::from_utf8(compiled.bytes)?,
            },
            target,
            control,
        };
        artifact.validate()?;
        let bytes = serde_json::to_vec_pretty(&artifact)?;
        require(
            bytes.len() <= MAX_INPUT_BYTES,
            "RFID artifact exceeds the input limit",
        )?;
        save(&self.output, &bytes)?;
        stdout(&json!({
            "status": "encode_ready",
            "artifact": self.output,
            "artifact_sha256": Sha256Digest::of(&bytes),
            "label_sha256": artifact.label.sha256,
            "target_epc_hex": artifact.target.epc_hex,
        }))
    }
}

// TDS SSCC-96 company-prefix widths; the prefix and serial share 58 bits.
const PREFIX_BITS: [u8; 7] = [40, 37, 34, 30, 27, 24, 20];

impl Profile {
    fn validate(&self) -> Result<()> {
        require(
            self.schema_version == VERSION,
            "unsupported RFID profile version",
        )?;
        require(
            identity(&self.id) && identity(&self.barcode_element),
            "invalid RFID profile or barcode ID",
        )?;
        Dpi::try_from(self.label_dpi)?;
        require(
            usize::from(self.partition) < PREFIX_BITS.len()
                && self.company_prefix.len() == 12 - usize::from(self.partition)
                && self.company_prefix.bytes().all(|b| b.is_ascii_digit()),
            "RFID partition and company prefix length/digits do not agree",
        )?;
        require(self.filter <= 7, "RFID filter must fit in three bits")
    }

    fn epc(&self, sscc: &str) -> Result<String> {
        Gs1Data::parse_hri(&format!("(00){sscc}"))?;
        require(
            sscc.len() == 18 && sscc.bytes().all(|b| b.is_ascii_digit()),
            "expected one 18-digit AI (00) SSCC",
        )?;
        let prefix_end = 1 + self.company_prefix.len();
        let prefix = &sscc[1..prefix_end];
        require(
            prefix == self.company_prefix,
            "bound SSCC does not use the RFID profile company prefix",
        )?;
        // The extension digit leads the serial reference, and the check digit is not encoded.
        let serial = format!("{}{}", &sscc[..1], &sscc[prefix_end..17]).parse::<u128>()?;
        let serial_bits = 58 - PREFIX_BITS[usize::from(self.partition)];
        let bits = (0x31_u128 << 88)
            | (u128::from(self.filter) << 85)
            | (u128::from(self.partition) << 82)
            | (prefix.parse::<u128>()? << (24 + serial_bits))
            | (serial << 24);
        Ok(format!("{bits:024X}"))
    }

    fn item(
        &self,
        template: &Template,
        record: &Record,
        item_id: String,
        tid_hex: Option<String>,
    ) -> Result<ExpectedItem> {
        let Some(Content::Barcode { value, style }) = template
            .elements
            .iter()
            .find(|element| element.id == self.barcode_element)
            .map(|element| &element.content)
        else {
            return Err(
                io::Error::other("RFID profile must select a printed barcode element").into(),
            );
        };
        require(
            style.symbology == Symbology::Gs1128,
            "RFID profile requires a GS1-128 barcode",
        )?;
        let bound = Bindings::new(&template.variables, record)?.evaluate(value)?;
        let sscc = bound
            .strip_prefix("(00)")
            .ok_or_else(|| io::Error::other("RFID barcode must contain AI (00)"))?;
        Ok(ExpectedItem {
            item_id,
            tid_hex,
            sscc: sscc.to_owned(),
            epc_hex: self.epc(sscc)?,
        })
    }
}

impl Artifact {
    pub fn validate(&self) -> Result<()> {
        require(
            self.schema_version == VERSION,
            "unsupported RFID artifact version",
        )?;
        self.profile.validate()?;
        require(
            self.label.format == OutputFormat::Zpl
                && !self.label.zpl.is_empty()
                && self.label.sha256 == Sha256Digest::of(self.label.zpl.as_bytes()),
            "RFID artifact does not match its original ZPL digest",
        )?;
        require(identity(&self.attempt_id), "invalid RFID attempt ID")?;
        for item in [&self.target, &self.control] {
            require(identity(&item.item_id), "invalid RFID item ID")?;
            require(
                item.tid_hex.as_deref().is_none_or(valid_tid),
                "invalid RFID tag TID",
            )?;
            require(
                item.epc_hex == self.profile.epc(&item.sscc)?,
                "RFID artifact EPC does not match the bound SSCC and profile",
            )?;
        }
        require(
            self.target.item_id != self.control.item_id
                && self.target.epc_hex != self.control.epc_hex
                && !same_tid(
                    self.target.tid_hex.as_deref(),
                    self.control.tid_hex.as_deref(),
                ),
            "RFID target and control must be distinct items, SSCCs and known tags",
        )
    }
}

pub(crate) fn valid_tid(tid: &str) -> bool {
    (4..=128).contains(&tid.len())
        && tid.len().is_multiple_of(4)
        && tid.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn same_tid(a: Option<&str>, b: Option<&str>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b))
}

pub(crate) fn identity(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

pub(crate) fn require(condition: bool, message: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::other(message).into())
    }
}
