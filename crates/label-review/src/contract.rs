//! Transport-independent v1 request and report types shared by CLI, HTTP and SDK.
//! IR lengths are millimetres. Stream and artifact digests cover decoded bytes;
//! translation document digests cover typed JSON, including any base64 strings.

mod case;
mod report;
mod source;
mod validation;

pub use case::*;
pub use report::*;
pub use source::*;
pub use validation::{canonical_sha256, check_response_size};

use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

/// Suffixes relative to the authenticated `/v1/tenants/{tenant}` origin.
pub const INSPECTIONS_PATH: &str = "/label-inspections";
pub const PREVIEWS_PATH: &str = "/label-previews";
pub const VERIFICATIONS_PATH: &str = "/label-verifications";

pub const MAX_REQUEST_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ARTIFACT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CASES: usize = 16;
pub const MAX_REQUIREMENTS: usize = 64;
pub const MAX_INPUT_ROWS: usize = 256;
pub const MAX_RASTER_PIXELS: usize = 32_000_000;
pub const REVIEW_DEADLINE_SECS: u64 = 5;

/// Sanitized JSON body used by the three HTTP operations. Rely on the HTTP
/// status for retry policy: several client errors share `invalid_request`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewErrorBody {
    pub error: ReviewErrorCode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewErrorCode {
    InvalidRequest,
    Unauthenticated,
    Forbidden,
    NotFound,
    Conflict,
    ReviewBusy,
    Unavailable,
}

/// Whole-request failures. Domain findings are reports, not these errors. All
/// detail strings here are static contract identifiers, never parser messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ReviewError {
    #[error("invalid review request at {0}")]
    InvalidRequest(&'static str),
    #[error("review capacity exceeded: {0}")]
    LimitExceeded(&'static str),
    #[error("a stored version requires an authorized service snapshot")]
    StoredVersionRequired,
    #[error("the stored version differs from the requested pin")]
    VersionMismatch,
    #[error("the authorized snapshot could not be verified")]
    InvalidSnapshot,
    #[error("review cancelled or deadline reached")]
    Cancelled,
    #[error("review serialization failed")]
    Serialization,
}

// Optional request members can be absent, not null. This keeps defaults and
// hashes unambiguous, especially for case scopes and output selectors.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn strict_default() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetFormat {
    Png,
    Zpl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub format: TargetFormat,
    pub dpi: ir::Dpi,
}

impl Default for Target {
    fn default() -> Self {
        Self {
            format: TargetFormat::Png,
            dpi: ir::Dpi::THERMAL,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectRequest {
    pub source: Source,
    #[serde(default = "strict_default")]
    pub strict: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    pub source: Source,
    #[serde(default, deserialize_with = "case::unique_map")]
    pub data: ir::Record,
    #[serde(default)]
    pub target: Target,
    #[serde(default = "strict_default")]
    pub strict: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyRequest {
    pub source: Source,
    pub suite: VerificationSuite,
}
