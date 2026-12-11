mod agent;
mod journal;
mod ledger;
mod routes;

use std::{collections::BTreeMap, io, path::PathBuf};

use clap::Args;
use formats::{Compiled, OutputFormat};
use ir::Sha256Digest;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use self::journal::{Event, Journal, Scope};
use self::routes::{Destination, Profile};
use crate::{Result, json_file, stdout};

pub(crate) use agent::Agent;

type Routes = BTreeMap<String, Profile>;

#[derive(Args)]
pub(crate) struct LocalPrint {
    /// Use an explicitly configured local route.
    #[arg(long, requires_all = ["routes", "journal", "job_id"])]
    pub route: Option<String>,
    #[arg(long, requires = "route")]
    routes: Option<PathBuf>,
    #[arg(long, requires = "route")]
    journal: Option<PathBuf>,
    /// Require an already prepared journal and its capture ledger.
    #[arg(long, requires = "route")]
    prepared: bool,
    /// Stable logical ID. Repeating it returns the journal record without submitting again.
    #[arg(long, requires = "route")]
    job_id: Option<String>,
}

impl LocalPrint {
    pub fn submit(&self, compiled: &Compiled) -> Result<()> {
        let (Some(route), Some(routes), Some(path), Some(job_id)) =
            (&self.route, &self.routes, &self.journal, &self.job_id)
        else {
            return Err(io::Error::other("managed print arguments are incomplete").into());
        };
        if !valid_id(job_id) {
            return Err(io::Error::other(
                "invalid job ID: use 1–64 ASCII letters, digits, '.', '_' or '-'",
            )
            .into());
        }
        let mut journal = Journal::local(path, self.prepared)?;
        let payload = Payload::from(compiled);
        if let Some(entry) = journal.entries.get(job_id) {
            if &entry.route != route || entry.payload != payload {
                return Err(io::Error::other(
                    "this job ID belongs to different print content or route",
                )
                .into());
            }
        } else {
            let routes: Routes = json_file(routes)?;
            let profile = lookup(&routes, route)?;
            submit(&mut journal, job_id, None, route, profile, compiled)?;
        }
        journal.finish_interrupted(job_id)?;
        let entry = journal.entry(job_id)?;
        if let Some(Outcome::Submitted {
            evidence: Evidence::CaptureLedger { .. },
        }) = entry.outcome
        {
            journal.capture(entry)?;
        }
        stdout(entry)?;
        match entry.outcome {
            Some(Outcome::Submitted { .. }) => Ok(()),
            _ => Err(io::Error::other(
                "submission did not complete; see the durable journal record",
            )
            .into()),
        }
    }
}

fn valid_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn lookup<'a>(routes: &'a Routes, route: &str) -> Result<&'a Profile> {
    if valid_id(route)
        && let Some(profile) = routes.get(route)
    {
        return Ok(profile);
    }
    Err(io::Error::other("the requested printer ID has no configured local route").into())
}

fn submit(
    journal: &mut Journal,
    job_id: &str,
    attempt_id: Option<Uuid>,
    route: &str,
    profile: &Profile,
    compiled: &Compiled,
) -> Result<()> {
    profile.check(compiled)?;
    if matches!(profile.destination, Destination::CaptureLedger) {
        journal.pair()?;
    }
    if journal.prepared.is_some() && matches!(profile.destination, Destination::CaptureFile { .. })
    {
        return Err(io::Error::other("prepared capture must use capture_ledger").into());
    }
    let job = spooler::PrintJob::new(compiled)?;
    journal.append(Event::Started {
        job_id: job_id.to_owned(),
        route: route.to_owned(),
        destination: profile.destination.clone(),
        payload: Payload::from(compiled),
        attempt_id,
    })?;
    let entry = journal.entry(job_id)?;
    let outcome = match &journal.prepared {
        Some(pair) => {
            let capture = matches!(entry.destination, Destination::CaptureLedger);
            let bytes = if capture {
                compiled.bytes.as_slice()
            } else {
                &[]
            };
            match pair.append(entry, journal.ledger_end(), bytes) {
                Ok(offset) if capture => Outcome::Submitted {
                    evidence: Evidence::CaptureLedger {
                        ledger_id: pair.id,
                        offset,
                    },
                },
                Ok(_) => profile.destination.submit(entry, compiled, &job),
                Err(error) => Outcome::Uncertain {
                    detail: error.to_string(),
                },
            }
        }
        None => profile.destination.submit(entry, compiled, &job),
    };
    journal.finish(job_id, outcome)
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Payload {
    format: OutputFormat,
    bytes: usize,
    sha256: Sha256Digest,
}

impl From<&Compiled> for Payload {
    fn from(compiled: &Compiled) -> Self {
        Self {
            format: compiled.format,
            bytes: compiled.bytes.len(),
            sha256: compiled.sha256.clone(),
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct Entry {
    job_id: String,
    attempt_id: Option<Uuid>,
    route: String,
    destination: Destination,
    payload: Payload,
    started_unix_ms: u64,
    outcome: Option<Outcome>,
    finished_unix_ms: Option<u64>,
    reconciliation: Vec<Reconciliation>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Outcome {
    Submitted { evidence: Evidence },
    Uncertain { detail: String },
    NotSubmitted { detail: String },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Evidence {
    CaptureFile { path: PathBuf },
    CaptureLedger { ledger_id: Uuid, offset: u64 },
    LocalStream,
    QueueAccepted { spool_id: String },
}

#[derive(Debug, Deserialize, Serialize)]
struct Reconciliation {
    recorded_unix_ms: u64,
    disposition: Disposition,
    note: String,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Disposition {
    ConfirmedOutput,
    ConfirmedNoOutput,
    Unresolved,
}
