use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::STANDARD};
use ir::{Bounds, Rotation, Sha256Digest, Symbology, ValueType};
use serde::{Deserialize, Serialize};

use super::{
    Binding, BindingUse, Channel, MAX_ARTIFACT_BYTES, ReviewError, Role, SourceFragment,
    SourceKind, SourceSpan, StockMm, StockProvenance, Target, Translator,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub contract_version: String,
    pub engine_version: String,
    pub source_kind: SourceKind,
    pub strict: bool,
    pub input_sha256: Sha256Digest,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub template_sha256: Option<Sha256Digest>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub package_sha256: Option<Sha256Digest>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub thermal_sha256: Option<Sha256Digest>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub translation: Option<TranslationIdentity>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub stock: Option<StockProvenance>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationIdentity {
    pub translator: Translator,
    pub original_sha256: Sha256Digest,
    pub mapping_sha256: Sha256Digest,
    pub document_sha256: Sha256Digest,
    pub adapter_reported: bool,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub stream_sha256: Option<Sha256Digest>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub stock: Option<StockProvenance>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectResponse {
    pub status: InspectStatus,
    pub identity: Identity,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub stock_mm: Option<StockMm>,
    pub variables: BTreeMap<String, InputDefinition>,
    /// Back to front in paint order. Never expose the text of literal layers.
    pub layers: Vec<Layer>,
    pub fragments: Vec<SourceFragment>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectStatus {
    Ready,
    Blocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputDefinition {
    pub kind: ValueType,
    pub has_default: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub element_id: String,
    pub kind: LayerKind,
    pub bounds_mm: Bounds,
    pub rotation: Rotation,
    pub conditional: bool,
    pub positioned: bool,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub symbology: Option<Symbology>,
    pub bindings: Vec<BindingUse>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerKind {
    Text,
    Field,
    ShapedText,
    RichText,
    RepeatRows,
    Barcode,
    Rectangle,
    Line,
    Ellipse,
    Raster,
    RgbRaster,
    Vector,
}

impl From<&ir::Element> for Layer {
    fn from(element: &ir::Element) -> Self {
        use ir::Content;
        let kind = match &element.content {
            Content::Text { .. } => LayerKind::Text,
            Content::Field { .. } => LayerKind::Field,
            Content::ShapedText { .. } => LayerKind::ShapedText,
            Content::RichText { .. } => LayerKind::RichText,
            Content::RepeatRows { .. } => LayerKind::RepeatRows,
            Content::Barcode { .. } => LayerKind::Barcode,
            Content::Rectangle { .. } => LayerKind::Rectangle,
            Content::Line { .. } => LayerKind::Line,
            Content::Ellipse { .. } => LayerKind::Ellipse,
            Content::Raster { .. } => LayerKind::Raster,
            Content::RgbRaster { .. } => LayerKind::RgbRaster,
            Content::Vector { .. } => LayerKind::Vector,
        };
        Self {
            element_id: element.id.clone(),
            kind,
            bounds_mm: element.bounds,
            rotation: element.rotation,
            conditional: element.show_when.is_some(),
            positioned: element.position.is_some(),
            symbology: match &element.content {
                Content::Barcode { style, .. } => Some(style.symbology),
                _ => None,
            },
            bindings: element.dependencies().into_iter().map(Into::into).collect(),
        }
    }
}

/// A blocked response cannot carry image bytes or a successful target receipt.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum PreviewResponse {
    Rendered {
        identity: Identity,
        target: Target,
        preview: PreviewImage,
        output: OutputReceipt,
        evidence: Vec<Evidence>,
        diagnostics: Vec<Diagnostic>,
    },
    Blocked {
        identity: Identity,
        target: Target,
        diagnostics: Vec<Diagnostic>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreviewMediaType {
    #[serde(rename = "image/png")]
    Png,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewImage {
    pub media_type: PreviewMediaType,
    pub width_px: u32,
    pub height_px: u32,
    pub content_length: usize,
    pub content_sha256: Sha256Digest,
    pub bytes_base64: String,
}

impl PreviewImage {
    pub fn from_png(bytes: &[u8], width_px: u32, height_px: u32) -> Result<Self, ReviewError> {
        check_artifact_size(bytes.len())?;
        Ok(Self {
            media_type: PreviewMediaType::Png,
            width_px,
            height_px,
            content_length: bytes.len(),
            content_sha256: Sha256Digest::of(bytes),
            bytes_base64: STANDARD.encode(bytes),
        })
    }

    /// Validate the receipt before handing bytes to a caller's image decoder.
    pub fn decode(&self) -> Result<Vec<u8>, ReviewError> {
        check_artifact_size(self.content_length)?;
        if self.bytes_base64.len() != self.content_length.div_ceil(3) * 4 {
            return Err(ReviewError::InvalidRequest("/preview/content_length"));
        }
        let bytes = STANDARD
            .decode(&self.bytes_base64)
            .map_err(|_| ReviewError::InvalidRequest("/preview/bytes_base64"))?;
        if bytes.len() != self.content_length || Sha256Digest::of(&bytes) != self.content_sha256 {
            return Err(ReviewError::InvalidRequest("/preview/content_sha256"));
        }
        Ok(bytes)
    }
}

fn check_artifact_size(length: usize) -> Result<(), ReviewError> {
    if length > MAX_ARTIFACT_BYTES {
        return Err(ReviewError::LimitExceeded("artifact_bytes"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    Png,
    Native,
    Raster,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputReceipt {
    pub mode: OutputMode,
    pub content_length: usize,
    pub content_sha256: Sha256Digest,
}

impl OutputReceipt {
    pub fn from_bytes(bytes: &[u8], mode: OutputMode) -> Result<Self, ReviewError> {
        check_artifact_size(bytes.len())?;
        Ok(Self {
            mode,
            content_length: bytes.len(),
            content_sha256: Sha256Digest::of(bytes),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyResponse {
    pub identity: Identity,
    pub target: Target,
    pub verdict: Verdict,
    pub cases: Vec<CaseResult>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseResult {
    pub id: String,
    pub render_status: RenderStatus,
    pub verdict: Verdict,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub output: Option<OutputReceipt>,
    pub excluded: Vec<String>,
    pub checks: Vec<CheckResult>,
    pub evidence: Vec<Evidence>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderStatus {
    Rendered,
    Blocked,
    Failed,
}

/// Maximum severity wins, but an empty set of checks can never certify a case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Inconclusive,
    Fail,
}

impl Verdict {
    pub fn aggregate(verdicts: impl IntoIterator<Item = Self>) -> Self {
        verdicts.into_iter().max().unwrap_or(Self::Inconclusive)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckResult {
    pub requirement_id: String,
    pub verdict: Verdict,
    /// Stable machine code, e.g. `required_output_missing`.
    pub code: String,
    pub location: Location,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub binding: Option<Binding>,
    pub role: Role,
    pub source: ValueSource,
    pub outcome: Outcome,
    pub element_id: String,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub channel: Option<Channel>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_row: Option<usize>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_row: Option<usize>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub bounds_mm: Option<Bounds>,
    /// Zero-based within this preview or case. Row numbers are one-based.
    pub diagnostic_indices: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueSource {
    Sample,
    Default,
    Literal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Emitted,
    Hidden,
    Filtered,
    Omitted,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Source,
    Import,
    Translation,
    Validation,
    Binding,
    Layout,
    Render,
    Export,
    Verification,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub stage: Stage,
    /// JSON Pointer into the submitted request. Never include a raw value or row key.
    pub pointer: String,
    pub location: Location,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub case_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub requirement_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub element_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub field: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub table: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub column: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_row: Option<usize>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_row: Option<usize>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub channel: Option<Channel>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub fragment_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub span: Option<SourceSpan>,
}

impl From<&Binding> for Location {
    fn from(binding: &Binding) -> Self {
        let mut location = Self::default();
        match binding {
            Binding::Field { field } => location.field = Some(field.clone()),
            Binding::Column { table, column } => {
                location.table = Some(table.clone());
                location.column = Some(column.clone());
            }
        }
        location
    }
}
