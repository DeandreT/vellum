//! EdgeAgent document custody and printer-command serialization.

use base64::{Engine, engine::general_purpose::STANDARD};
use ir::Sha256Digest;
use serde::Serialize;
use thiserror::Error;

use crate::{Compiled, OutputFormat};

const EDGE_LIMIT: usize = 10 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum EdgeError {
    #[error("output {0:?} is not supported by EdgeAgent")]
    Format(OutputFormat),
    #[error("payload is empty or does not match its SHA-256 digest")]
    Digest,
    #[error("invalid EdgeAgent document ID, copies, encoding or content size")]
    Payload,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Receipt {
    pub bytes: usize,
    pub sha256: Sha256Digest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeFormat {
    Zpl,
    Pdf,
    Png,
    Html,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentEncoding {
    Utf8,
    Base64,
}

/// The digest covers decoded document bytes. Forward only `device_command`
/// inside the EdgeAgent request; the remaining fields belong to document custody.
/// Serialize this type directly to retain .NET's discriminator-first property order.
#[derive(Debug, Serialize)]
pub struct EdgePayload {
    pub payload: Receipt,
    pub content_encoding: ContentEncoding,
    pub device_command: EdgeDeviceCommand,
}

#[derive(Debug, Serialize)]
pub struct EdgeDeviceCommand {
    device_class: &'static str,
    command: EdgePrintDocument,
}

#[derive(Debug, Serialize)]
struct EdgePrintDocument {
    operation: &'static str,
    document_id: String,
    format: EdgeFormat,
    content: String,
    copies: u16,
}

impl EdgePayload {
    pub fn from_compiled(
        job: &Compiled,
        document_id: String,
        copies: u16,
    ) -> Result<Self, EdgeError> {
        if document_id.trim().is_empty() || document_id.len() > 200 || copies == 0 {
            return Err(EdgeError::Payload);
        }
        let (format, content_encoding) = match job.format {
            OutputFormat::Zpl => (EdgeFormat::Zpl, ContentEncoding::Utf8),
            OutputFormat::Html => (EdgeFormat::Html, ContentEncoding::Utf8),
            OutputFormat::Pdf => (EdgeFormat::Pdf, ContentEncoding::Base64),
            OutputFormat::Png => (EdgeFormat::Png, ContentEncoding::Base64),
            other => return Err(EdgeError::Format(other)),
        };
        let bytes = &job.bytes;
        let content = match content_encoding {
            ContentEncoding::Utf8 if bytes.len() <= EDGE_LIMIT => std::str::from_utf8(bytes)
                .map_err(|_| EdgeError::Payload)?
                .to_owned(),
            ContentEncoding::Base64 if bytes.len() <= EDGE_LIMIT / 4 * 3 => STANDARD.encode(bytes),
            _ => return Err(EdgeError::Payload),
        };
        if bytes.is_empty() || Sha256Digest::of(bytes) != job.sha256 {
            return Err(EdgeError::Digest);
        }
        Ok(Self {
            payload: Receipt {
                bytes: bytes.len(),
                sha256: job.sha256.clone(),
            },
            content_encoding,
            device_command: EdgeDeviceCommand {
                device_class: "printer",
                command: EdgePrintDocument {
                    operation: "print_document",
                    document_id,
                    format,
                    content,
                    copies,
                },
            },
        })
    }
}
