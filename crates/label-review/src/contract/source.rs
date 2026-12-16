use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::STANDARD};
use ir::{Dpi, Length, RevisionPackage, Sha256Digest, Template};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    BindingUse, MAX_REQUEST_BYTES, ReviewError, canonical_sha256, case::unique_map, present,
};

/// These variants are intentionally closed. In particular a document cannot
/// supply a storage path, an arbitrary revision ID or a second, nested source.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Source {
    Template { template: Box<Template> },
    Package { package: RevisionPackage },
    Thermal(ThermalSource),
    Translation { translation: Box<TranslationV1> },
    StoredVersion(StoredVersion),
}

impl Source {
    pub fn stored_version(&self) -> Option<&StoredVersion> {
        match self {
            Self::StoredVersion(pin) => Some(pin),
            _ => None,
        }
    }

    pub fn kind(&self) -> SourceKind {
        match self {
            Self::Template { .. } => SourceKind::Template,
            Self::Package { .. } => SourceKind::Package,
            Self::Thermal(_) => SourceKind::Thermal,
            Self::Translation { .. } => SourceKind::Translation,
            Self::StoredVersion(_) => SourceKind::StoredVersion,
        }
    }
}

impl From<Template> for Source {
    fn from(template: Template) -> Self {
        Self::Template {
            template: Box::new(template),
        }
    }
}

impl From<RevisionPackage> for Source {
    fn from(package: RevisionPackage) -> Self {
        Self::Package { package }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Template,
    Package,
    Thermal,
    Translation,
    StoredVersion,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredVersion {
    pub label_id: Uuid,
    pub revision_number: u64,
    pub package_sha256: Sha256Digest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThermalFormat {
    Zpl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StockMm {
    pub width: Length,
    pub height: Length,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThermalSource {
    pub format: ThermalFormat,
    pub source_dpi: Dpi,
    pub bytes_base64: String,
    #[serde(default, deserialize_with = "unique_map")]
    pub tokens: BTreeMap<String, String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub stock_mm: Option<StockMm>,
}

impl ThermalSource {
    pub fn decode(&self) -> Result<Vec<u8>, ReviewError> {
        if self.bytes_base64.len() > MAX_REQUEST_BYTES {
            return Err(ReviewError::LimitExceeded("request_bytes"));
        }
        if self.bytes_base64.is_empty() {
            return Err(ReviewError::InvalidRequest("/source/bytes_base64"));
        }
        STANDARD
            .decode(&self.bytes_base64)
            .map_err(|_| ReviewError::InvalidRequest("/source/bytes_base64"))
    }
}

/// Local adapter interface, not a remote plugin or script protocol.
pub trait LabelTranslator {
    type Mapping;
    type Error;

    fn translate(
        &self,
        bytes: &[u8],
        mapping: &Self::Mapping,
    ) -> Result<TranslationV1, Self::Error>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TranslationSchema {
    #[default]
    #[serde(rename = "vellum.translation.v1")]
    V1,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationV1 {
    pub schema: TranslationSchema,
    pub translator: Translator,
    pub original_sha256: Sha256Digest,
    pub mapping_sha256: Sha256Digest,
    pub document_sha256: Sha256Digest,
    pub document: TranslationDocument,
    #[serde(default)]
    pub metadata: TranslationMetadata,
    #[serde(default)]
    pub fragments: Vec<SourceFragment>,
    #[serde(default)]
    pub diagnostics: Vec<TranslationIssue>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Translator {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranslationDocument {
    Template { template: Box<Template> },
    Thermal(ThermalSource),
}

impl TranslationDocument {
    /// Hash the compact typed document, including its `kind`, not the translation
    /// envelope or the original input JSON. See `TranslationDocument` in
    /// `service/openapi.json` for the v1 ordering, defaults and exact byte vectors.
    pub fn sha256(&self) -> Result<Sha256Digest, ReviewError> {
        canonical_sha256(self)
    }
}

/// Descriptive, adapter-reported facts only. The document is authoritative for
/// layout and binding. Do not copy arbitrary wrapper metadata into the report.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationMetadata {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub language: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub stream_sha256: Option<Sha256Digest>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub stock: Option<StockProvenance>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StockProvenance {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_dpi: Option<Dpi>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub declared_width_mm: Option<Length>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub declared_height_mm: Option<Length>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub supplied_mm: Option<StockMm>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub effective_mm: Option<StockMm>,
}

/// Zero-based half-open byte offsets into the original, not the normalized IR.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSpan {
    pub start: u64,
    pub end: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceFragment {
    pub id: String,
    pub span: SourceSpan,
    pub state: FragmentState,
    #[serde(default)]
    pub bindings: Vec<BindingUse>,
    #[serde(default)]
    pub element_ids: Vec<String>,
    #[serde(default)]
    pub diagnostics: Vec<TranslationIssue>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FragmentState {
    Active,
    Inactive,
    Unsupported,
}

/// Adapter diagnostics are a closed vocabulary, never free-form parser text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslationIssue {
    UnsupportedConstruct,
    MissingStock,
    StockConflict,
    UnusedToken,
    UnresolvedBinding,
    Approximation,
}
