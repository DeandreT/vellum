use std::{
    collections::BTreeMap,
    io::{self, BufRead, Read},
};

use csv::StringRecord;
use serde::Serialize;
use thiserror::Error;
use uuid::Uuid;

use crate::{Client, Mapping, MappingError};

const MAX_ROW_BYTES: usize = 64 * 1024;

#[derive(Debug, Error)]
pub enum BatchError {
    #[error(transparent)]
    Mapping(#[from] MappingError),
    #[error("could not read CSV input: {0}")]
    Input(#[from] io::Error),
    #[error("invalid CSV header: {0}")]
    Header(&'static str),
    #[error("could not write remaining item reports: {0}")]
    Report(#[source] io::Error),
}

#[derive(Debug, Serialize)]
pub struct ItemReport {
    pub row: u64,
    pub source_id: Uuid,
    pub mapping_version: u32,
    pub item_id: Option<String>,
    pub requested_copies: Option<u32>,
    pub idempotency_key: Option<Uuid>,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Submitted {
        job_id: Uuid,
        replayed: bool,
        attempts: usize,
    },
    InvalidRecord {
        error: String,
    },
    Rejected {
        http_status: u16,
    },
    Unconfirmed {
        http_status: Option<u16>,
        error: String,
    },
}

/// Consume a complete CSV batch. Returns true if every item was admitted or replayed.
pub fn submit_csv(
    client: &Client,
    mapping: &Mapping,
    input: impl io::Read,
    mut report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
    let mut input = io::BufReader::new(input);
    let mut line = Vec::new();
    read_line(&mut input, &mut line)?;
    let headers =
        decode(line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&line)).map_err(BatchError::Header)?;
    mapping.check_columns(headers.iter())?;
    let index: BTreeMap<_, _> = headers
        .iter()
        .enumerate()
        .map(|(i, name)| (name, i))
        .collect();
    let mut all_admitted = true;

    let mut row = 0;
    while read_line(&mut input, &mut line)? {
        row += 1;
        let record = decode(&line);
        let get = |name: &str| {
            let record = record.as_ref().ok()?;
            record.get(*index.get(name)?)
        };
        let identity =
            get(mapping.item_key_column()).and_then(|id| mapping.key(id).ok().map(|key| (id, key)));
        let requested_copies =
            get(mapping.copies_column()).and_then(|raw| mapping.copies(raw).ok());
        let outcome = match &record {
            Ok(record) if record.len() == headers.len() => match mapping.prepare(get) {
                Ok(job) => submit(client, mapping, job),
                Err(error) => Outcome::InvalidRecord {
                    error: error.to_string(),
                },
            },
            Ok(_) => Outcome::InvalidRecord {
                error: "CSV row does not match header width".into(),
            },
            Err(error) => Outcome::InvalidRecord {
                error: (*error).into(),
            },
        };
        all_admitted &= matches!(outcome, Outcome::Submitted { .. });
        report(ItemReport {
            row,
            source_id: mapping.source(),
            mapping_version: mapping.version(),
            item_id: identity.map(|(id, _)| id.to_owned()),
            requested_copies,
            idempotency_key: identity.map(|(_, key)| key),
            outcome,
        })
        .map_err(BatchError::Report)?;
    }
    Ok(all_admitted)
}

fn read_line(input: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    input
        .take((MAX_ROW_BYTES + 1) as u64)
        .read_until(b'\n', line)?;
    if line.len() > MAX_ROW_BYTES && !line.ends_with(b"\n") {
        input.skip_until(b'\n')?;
    }
    Ok(!line.is_empty())
}

// One physical record per line lets a damaged quoted record fail on its own.
// Validate quoting before handing the field decoding to the CSV parser.
fn decode(line: &[u8]) -> Result<StringRecord, &'static str> {
    if line.len() > MAX_ROW_BYTES {
        return Err("CSV line exceeds 64 KiB");
    }
    if line.starts_with(b"\xef\xbb\xbf") {
        return Err("unexpected UTF-8 byte order mark in CSV body");
    }
    let body = line.strip_suffix(b"\n").unwrap_or(line);
    let body = body.strip_suffix(b"\r").unwrap_or(body);
    if body.contains(&b'\r') || !valid_quoting(body) {
        return Err("invalid CSV quoting or embedded line break");
    }
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .from_reader(line);
    reader
        .records()
        .next()
        .ok_or("empty CSV line")?
        .map_err(|_| "CSV line is not UTF-8")
}

fn valid_quoting(mut field: &[u8]) -> bool {
    loop {
        if let Some(quoted) = field.strip_prefix(b"\"") {
            field = quoted;
            loop {
                let Some(end) = field.iter().position(|byte| *byte == b'"') else {
                    return false;
                };
                field = &field[end + 1..];
                let Some(escaped) = field.strip_prefix(b"\"") else {
                    break;
                };
                field = escaped;
            }
        } else {
            let end = field.iter().position(|byte| matches!(byte, b',' | b'"'));
            field = end.map_or(&[][..], |end| &field[end..]);
        }
        let Some(next) = field.strip_prefix(b",") else {
            return field.is_empty();
        };
        field = next;
    }
}

fn submit(client: &Client, mapping: &Mapping, job: crate::PreparedJob) -> Outcome {
    match client.submit(mapping.tenant(), job.key, &job.request) {
        Ok(receipt) => Outcome::Submitted {
            job_id: receipt.job_id,
            replayed: receipt.replayed,
            attempts: receipt.attempts,
        },
        Err(error) => match error.status() {
            Some(http_status @ 400..=499) if !error.can_retry() => {
                Outcome::Rejected { http_status }
            }
            http_status => Outcome::Unconfirmed {
                http_status,
                error: error.to_string(),
            },
        },
    }
}
