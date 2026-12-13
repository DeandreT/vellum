use std::{fs::File, io::Read, path::Path, time::Duration};

use thiserror::Error;
use ureq::http::header;

use crate::{
    BatchError, HttpSourceError, SoapVersion,
    client::{bearer_header, http_agent},
    http_csv::retain_http_response,
    snapshot::Snapshot,
    source::{has_soap_operation, parse_xml, read_xml},
};

#[derive(Debug, Error)]
pub enum SoapSourceError {
    #[error(transparent)]
    Http(#[from] HttpSourceError),
    #[error("invalid SOAP request: {0}")]
    Request(#[from] BatchError),
    #[error("SOAP request must contain one operation in the selected envelope version")]
    Envelope,
    #[error("SOAP action must be a nonempty visible ASCII value without quotes or whitespace")]
    Action,
}

/// Execute a configured SOAP export and retain its complete envelope before mapping.
pub fn fetch_soap_snapshot(
    url: &str,
    token: Option<&str>,
    version: SoapVersion,
    action: &str,
    envelope: impl Read,
    destination: &Path,
) -> Result<File, SoapSourceError> {
    if action.is_empty()
        || action.len() > 1024
        || !action
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'"' | b'\\'))
    {
        return Err(SoapSourceError::Action);
    }
    let envelope = read_xml(envelope)?;
    let doc = parse_xml(&envelope).map_err(BatchError::from)?;
    if !has_soap_operation(doc.root_element(), version) {
        return Err(SoapSourceError::Envelope);
    }
    let agent = http_agent(url, true, Duration::from_secs(30)).ok_or(HttpSourceError::Url)?;
    let snapshot = Snapshot::new(destination).map_err(HttpSourceError::from)?;
    let mut request = agent.post(url).header(header::ACCEPT_ENCODING, "identity");
    request = match version {
        SoapVersion::V11 => request
            .header(header::ACCEPT, "text/xml")
            .header(header::CONTENT_TYPE, "text/xml; charset=utf-8")
            .header("SOAPAction", format!("\"{action}\"")),
        SoapVersion::V12 => request
            .header(header::ACCEPT, "application/soap+xml")
            .header(
                header::CONTENT_TYPE,
                format!("application/soap+xml; charset=utf-8; action=\"{action}\""),
            ),
    };
    if let Some(token) = token {
        request = request.header(
            header::AUTHORIZATION,
            bearer_header(token).ok_or(HttpSourceError::Token)?,
        );
    }
    // An upstream export may have side effects. Never retry its POST here.
    let response = request
        .send(envelope.as_bytes())
        .map_err(|_| HttpSourceError::Transport)?;
    Ok(retain_http_response(response, snapshot)?)
}
