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
        #[serde(skip_serializing_if = "Option::is_none")]
        retry_after_seconds: Option<u64>,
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
    let Some(quotes) = read_line(&mut input, &mut line, false, true)? else {
        return Err(BatchError::Header("empty CSV file"));
    };
    let header = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&line);
    let headers = decode(header, &quotes).map_err(BatchError::Header)?;
    mapping.check_columns(headers.iter())?;
    let index: BTreeMap<_, _> = headers
        .iter()
        .enumerate()
        .map(|(i, name)| (name, i))
        .collect();
    let mut all_admitted = true;

    let mut row = 0;
    let mut continuation = false;
    while let Some(quotes) = read_line(&mut input, &mut line, continuation, false)? {
        row += 1;
        let interior = continuation;
        continuation = quotes.is_open();
        if interior {
            continue;
        }
        let record = decode(&line, &quotes);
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

fn read_line(
    input: &mut impl BufRead,
    line: &mut Vec<u8>,
    continuation: bool,
    header: bool,
) -> io::Result<Option<Quoting>> {
    line.clear();
    input
        .take((MAX_ROW_BYTES + 1) as u64)
        .read_until(b'\n', line)?;
    if line.is_empty() {
        return Ok(None);
    }

    let mut quotes = Quoting {
        position: if continuation {
            FieldPosition::Quoted
        } else {
            FieldPosition::Start
        },
        malformed: false,
    };
    let scan = if header {
        line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line)
    } else {
        line.as_slice()
    };
    quotes.scan(scan.strip_suffix(b"\n").unwrap_or(scan));

    if line.len() > MAX_ROW_BYTES && !line.ends_with(b"\n") {
        // Drain the remainder without allocating it. Even an over-size line
        // can start or end a quoted field that continues across later lines.
        loop {
            let buffered = input.fill_buf()?;
            if buffered.is_empty() {
                break;
            }
            let end = buffered.iter().position(|byte| *byte == b'\n');
            let consumed = end.map_or(buffered.len(), |end| end + 1);
            quotes.scan(&buffered[..end.unwrap_or(consumed)]);
            input.consume(consumed);
            if end.is_some() {
                break;
            }
        }
    }
    Ok(Some(quotes))
}

fn decode(line: &[u8], quotes: &Quoting) -> Result<StringRecord, &'static str> {
    if line.len() > MAX_ROW_BYTES {
        return Err("CSV line exceeds 64 KiB");
    }
    if line.starts_with(b"\xef\xbb\xbf") {
        return Err("unexpected UTF-8 byte order mark in CSV body");
    }
    let body = line.strip_suffix(b"\n").unwrap_or(line);
    let body = body.strip_suffix(b"\r").unwrap_or(body);
    if body.contains(&b'\r') || quotes.malformed || quotes.is_open() {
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

#[derive(Clone, Copy)]
enum FieldPosition {
    Start,
    Bare,
    Quoted,
    AfterQuote,
}

struct Quoting {
    position: FieldPosition,
    malformed: bool,
}

impl Quoting {
    fn is_open(&self) -> bool {
        matches!(self.position, FieldPosition::Quoted)
    }

    // Only find record boundaries; the CSV parser decodes the actual fields.
    fn scan(&mut self, bytes: &[u8]) {
        use FieldPosition::*;
        for &byte in bytes {
            self.position = match (self.position, byte) {
                (position, b'\r') => position,
                (Start | AfterQuote, b'"') => Quoted,
                (Quoted, b'"') => AfterQuote,
                (Quoted, _) => Quoted,
                (_, b',') => Start,
                (Bare, b'"') => {
                    // An invalid opener may still enclose physical continuation
                    // lines. Keep them out of intake until the quote closes.
                    self.malformed = true;
                    Quoted
                }
                (AfterQuote, _) => {
                    self.malformed = true;
                    Bare
                }
                (Start | Bare, _) => Bare,
            };
        }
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
                retry_after_seconds: error.retry_after().map(|delay| {
                    delay
                        .as_secs()
                        .saturating_add(u64::from(delay.subsec_nanos() != 0))
                }),
                error: error.to_string(),
            },
        },
    }
}
