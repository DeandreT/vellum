use std::{fs::File, io, path::Path, time::Duration};

use thiserror::Error;
use ureq::{
    Body,
    http::{Response, header},
};

use crate::{
    client::{bearer_header, http_agent},
    snapshot::{MAX_SNAPSHOT_BYTES, Snapshot},
};

#[derive(Debug, Error)]
pub enum HttpSourceError {
    #[error("source URL must use HTTPS, or HTTP on a loopback IP, without credentials or fragment")]
    Url,
    #[error("source bearer token is empty or invalid")]
    Token,
    #[error("source download did not complete")]
    Transport,
    #[error("source returned HTTP {0}")]
    Http(u16),
    #[error(
        "source must return an uncompressed response with one Content-Length and no Transfer-Encoding"
    )]
    Framing,
    #[error("source snapshot exceeds 64 MiB")]
    TooLarge,
    #[error("could not retain source snapshot: {0}")]
    Snapshot(#[from] io::Error),
}

/// Download and retain the entire CSV before admitting any job. The caller
/// supplies a new destination in its private intake directory for each batch.
pub fn fetch_csv_snapshot(
    url: &str,
    token: Option<&str>,
    destination: &Path,
) -> Result<File, HttpSourceError> {
    let agent = http_agent(url, true, Duration::from_secs(30)).ok_or(HttpSourceError::Url)?;
    let snapshot = Snapshot::new(destination)?;
    let mut request = agent
        .get(url)
        .header(header::ACCEPT, "text/csv")
        .header(header::ACCEPT_ENCODING, "identity");
    if let Some(token) = token {
        request = request.header(
            header::AUTHORIZATION,
            bearer_header(token).ok_or(HttpSourceError::Token)?,
        );
    }
    let response = request.call().map_err(|_| HttpSourceError::Transport)?;
    retain_http_response(response, snapshot)
}

pub(crate) fn retain_http_response(
    mut response: Response<Body>,
    mut snapshot: Snapshot<'_>,
) -> Result<File, HttpSourceError> {
    if response.status() != 200 {
        return Err(HttpSourceError::Http(response.status().as_u16()));
    }
    let headers = response.headers();
    if headers
        .get(header::CONTENT_ENCODING)
        .is_some_and(|value| value != "identity")
    {
        return Err(HttpSourceError::Framing);
    }
    let lengths = headers.get_all(header::CONTENT_LENGTH);
    let mut lengths = lengths.iter();
    let length = lengths
        .next()
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or(HttpSourceError::Framing)?;
    if lengths.next().is_some() || headers.contains_key(header::TRANSFER_ENCODING) {
        return Err(HttpSourceError::Framing);
    }
    if length > MAX_SNAPSHOT_BYTES {
        return Err(HttpSourceError::TooLarge);
    }

    let count = snapshot.copy(response.body_mut().as_reader(), length)?;
    if count != length {
        return Err(HttpSourceError::Transport);
    }
    Ok(snapshot.publish()?)
}
