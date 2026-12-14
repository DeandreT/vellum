mod http;
#[cfg(target_os = "linux")]
pub(super) mod offline;
mod rfid;

use std::{
    io::{self, Write},
    path::PathBuf,
    thread,
    time::Duration,
};

use clap::{Args, Subcommand};
use formats::{Compiled, MAX_INPUT_BYTES, OutputFormat};
use ir::Sha256Digest;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Disposition, Event, Evidence, Journal, Outcome, Routes, Scope, lookup, submit};
use crate::{Result, json_file, stdout};
use http::Client;

#[derive(Args)]
pub(crate) struct Agent {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Stage, consume and reconcile a centrally prepared offline print.
    #[cfg(target_os = "linux")]
    Offline(offline::Offline),
    /// Initialize a new journal for an enrolled agent with no unresolved grants.
    Init {
        #[arg(long)]
        journal: PathBuf,
        /// Prepare this existing empty journal and capture ledger in place.
        #[arg(long)]
        prepared_ledger: Option<PathBuf>,
        #[command(flatten)]
        connection: Connection,
    },
    /// Pair existing empty files for durable local printing.
    PrepareLocal {
        #[arg(long)]
        journal: PathBuf,
        #[arg(long)]
        ledger: PathBuf,
    },
    /// Claim, locally submit, and acknowledge authorized print jobs.
    Run {
        #[arg(long)]
        journal: PathBuf,
        #[arg(long)]
        routes: PathBuf,
        /// Process one claim or pending receipt, and exit.
        #[arg(long)]
        once: bool,
        #[command(flatten)]
        connection: Connection,
    },
    /// List server-side unresolved grants without authorizing output.
    Unresolved {
        #[command(flatten)]
        connection: Connection,
    },
    /// Inspect local attempts without contacting the service or printer.
    Status {
        #[arg(long)]
        journal: PathBuf,
        #[arg(long)]
        job_id: Option<String>,
    },
    /// Export exact bytes for a committed capture-ledger job to stdout.
    ExportCapture {
        #[arg(long)]
        journal: PathBuf,
        #[arg(long)]
        job_id: String,
    },
    /// List installed and connected queues through the Windows spooler.
    #[cfg(windows)]
    WindowsQueues,
    /// Inspect an exact spooler job on a queue already known to Windows.
    #[cfg(windows)]
    WindowsJob {
        #[arg(long)]
        queue: String,
        #[arg(long)]
        spool_id: std::num::NonZeroU32,
    },
    /// Record the operator's finding on an uncertain local handoff. Does not print.
    Reconcile {
        #[arg(long)]
        journal: PathBuf,
        #[arg(long)]
        job_id: String,
        #[arg(long, value_enum)]
        disposition: Disposition,
        #[arg(long)]
        note: String,
    },
    /// Compare independent RFID observations offline. Does not submit or edit a journal.
    ReconcileRfid(rfid::Reconcile),
}

#[derive(Args)]
struct Connection {
    /// API origin, without a path.
    #[arg(long)]
    endpoint: String,
    /// Stable local name for this enrollment. The credential identifies it to the service.
    #[arg(long)]
    agent_id: String,
    /// Read the site-bound bearer credential from this private file.
    #[arg(long)]
    token_file: PathBuf,
    /// Trusted absolute curl executable path, required for HTTPS on Windows.
    #[arg(long, value_name = "ABSOLUTE_PATH")]
    curl_path: Option<PathBuf>,
    /// PEM client certificate for HTTPS.
    #[arg(long, requires = "key")]
    cert: Option<PathBuf>,
    /// PEM client key for HTTPS.
    #[arg(long, requires = "cert")]
    key: Option<PathBuf>,
    /// Permit a literal loopback HTTP endpoint for a local fixture.
    #[arg(long, conflicts_with_all = ["cert", "key"])]
    allow_insecure_loopback: bool,
}

#[derive(Deserialize, Serialize)]
struct Claim {
    job_id: Uuid,
    attempt_id: Uuid,
    printer_id: String,
    content_format: OutputFormat,
    content_sha256: Sha256Digest,
    content_length: usize,
}

#[derive(Serialize)]
struct Receipt {
    outcome: ReceiptOutcome,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ReceiptOutcome {
    Captured,
    Accepted,
    Uncertain,
}

impl Agent {
    pub fn run(self) -> Result<()> {
        match self.command {
            #[cfg(target_os = "linux")]
            Action::Offline(offline) => offline.run(),
            Action::Init {
                journal,
                prepared_ledger,
                connection,
            } => {
                if prepared_ledger.is_some() {
                    Journal::require_prepared_platform()?;
                } else {
                    Journal::require_writable_platform()?;
                }
                let client = Client::new(&connection)?;
                if !unresolved(&client)?.is_empty() {
                    return Err(io::Error::other("enrollment has unresolved grants; recover the original journal or reconcile them in the service").into());
                }
                if let Some(ledger) = prepared_ledger {
                    Journal::prepare(&journal, &ledger, connection.scope())?;
                } else {
                    Journal::create(&journal, connection.scope())?;
                }
                stdout(&serde_json::json!({ "initialized": journal }))
            }
            Action::PrepareLocal { journal, ledger } => {
                Journal::prepare(&journal, &ledger, Scope::Local)?;
                stdout(&serde_json::json!({ "initialized": journal }))
            }
            Action::Run {
                journal,
                routes,
                once,
                connection,
            } => {
                Journal::require_prepared_platform()?;
                let client = Client::new(&connection)?;
                let scope = connection.scope();
                Journal::open(&journal)?.require_scope(&scope)?;
                loop {
                    let result = step(&journal, &routes, &client, &scope);
                    if once {
                        return result.map(|_| ());
                    }
                    match result {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(error) => eprintln!("vellum agent: {error}"),
                    }
                    thread::sleep(Duration::from_secs(5));
                }
            }
            Action::Unresolved { connection } => stdout(&unresolved(&Client::new(&connection)?)?),
            Action::Status { journal, job_id } => {
                let journal = Journal::read(&journal)?;
                match job_id {
                    Some(id) => stdout(journal.entry(&id)?),
                    None => stdout(&journal.entries.values().collect::<Vec<_>>()),
                }
            }
            Action::ExportCapture { journal, job_id } => {
                let journal = Journal::read(&journal)?;
                let bytes = journal.capture(journal.entry(&job_id)?)?;
                Ok(io::stdout().lock().write_all(&bytes)?)
            }
            #[cfg(windows)]
            Action::WindowsQueues => {
                let queues = windows_print::installed_queues()?.into_iter().map(|queue| {
                    serde_json::json!({"queue": queue.name, "server": queue.server, "attributes": queue.attributes})
                }).collect::<Vec<_>>();
                stdout(&queues)
            }
            #[cfg(windows)]
            Action::WindowsJob { queue, spool_id } => {
                let job = windows_print::spool_job(&queue, spool_id)?;
                stdout(&serde_json::json!({
                    "queue": queue,
                    "spool_id": job.id,
                    "status_flags": job.status_flags,
                    "status_text": job.status_text,
                    "spooler_total_pages": job.spooler_total_pages,
                    "spooler_pages_printed": job.spooler_pages_printed,
                }))
            }
            Action::Reconcile {
                journal,
                job_id,
                disposition,
                note,
            } => {
                let note = note.trim();
                if note.is_empty() || note.len() > 2000 {
                    return Err(
                        io::Error::other("reconciliation requires a note of 1–2000 bytes").into(),
                    );
                }
                let mut journal = Journal::open(&journal)?;
                journal.finish_interrupted(&job_id)?;
                journal.append(Event::Reconciled {
                    job_id: job_id.clone(),
                    disposition,
                    note: note.to_owned(),
                })?;
                stdout(journal.entry(&job_id)?)
            }
            Action::ReconcileRfid(args) => args.run(),
        }
    }
}

impl Connection {
    fn scope(&self) -> Scope {
        Scope::Agent {
            endpoint: self.endpoint.clone(),
            agent_id: self.agent_id.clone(),
        }
    }
}

fn step(
    path: &std::path::Path,
    routes_path: &std::path::Path,
    client: &Client<'_>,
    scope: &Scope,
) -> Result<bool> {
    let mut journal = Journal::open(path)?;
    journal.require_scope(scope)?;
    if let Some(job_id) = journal.active_job.clone() {
        recover(&mut journal, client, job_id)?;
        return Ok(true);
    }

    let routes: Routes = json_file(routes_path)?;
    journal.preflight_handoff()?;
    let claim_key = match journal.claim_key {
        Some(key) => key,
        None => {
            let key = Uuid::new_v4();
            journal.append(Event::ClaimKey { key })?;
            key
        }
    };
    let claim = client.request("POST", "/v1/agent/claims", Some(claim_key), None, 16_384)?;
    if claim.status == 204 {
        journal.append(Event::EmptyClaim { key: claim_key })?;
        return Ok(false);
    }
    let claim: Claim = serde_json::from_slice(claim.expect_status(200, "claim")?)?;
    let job_id = claim.job_id.to_string();
    if journal.entries.contains_key(&job_id) {
        return Err(io::Error::other(
            "service offered a new grant for a job already in this journal",
        )
        .into());
    }
    if !(1..=MAX_INPUT_BYTES).contains(&claim.content_length) {
        return Err(io::Error::other("service claimed an invalid payload length").into());
    }
    let profile = lookup(&routes, &claim.printer_id)?;
    if profile.format != claim.content_format {
        return Err(io::Error::other(
            "service claimed a format not supported by the local printer profile",
        )
        .into());
    }
    let path = format!("/v1/agent/attempts/{}/payload", claim.attempt_id);
    let response = client.request("GET", &path, None, None, claim.content_length)?;
    let bytes = response.into_body(200, "fetch payload")?;
    if bytes.len() != claim.content_length || Sha256Digest::of(&bytes) != claim.content_sha256 {
        return Err(
            io::Error::other("payload does not match the declared length and SHA-256").into(),
        );
    }
    let compiled = Compiled {
        format: claim.content_format,
        bytes,
        sha256: claim.content_sha256,
        diagnostics: Vec::new(),
    };
    submit(
        &mut journal,
        &job_id,
        Some(claim.attempt_id),
        &claim.printer_id,
        profile,
        &compiled,
    )?;
    acknowledge(&mut journal, client, job_id)?;
    Ok(true)
}

#[cfg(test)]
pub(super) fn loopback_receipt(journal: &mut Journal, port: u16) -> Result<()> {
    let mut token = tempfile::NamedTempFile::new()?;
    token.write_all(b"synthetic-restart")?;
    let connection = Connection {
        endpoint: format!("http://127.0.0.1:{port}"),
        agent_id: "restart-test".into(),
        token_file: token.path().to_owned(),
        cert: None,
        key: None,
        curl_path: None,
        allow_insecure_loopback: true,
    };
    journal.require_scope(&connection.scope())?;
    let job = journal.active_job.clone().expect("pending test attempt");
    recover(journal, &Client::new(&connection)?, job)
}

fn recover(journal: &mut Journal, client: &Client<'_>, job_id: String) -> Result<()> {
    journal.finish_interrupted(&job_id)?;
    acknowledge(journal, client, job_id)
}

fn acknowledge(journal: &mut Journal, client: &Client<'_>, job_id: String) -> Result<()> {
    let entry = journal.entry(&job_id)?;
    let attempt = entry
        .attempt_id
        .ok_or_else(|| io::Error::other("active job has no server attempt ID"))?;
    let outcome = receipt_outcome(journal, entry)?;
    let body = serde_json::to_string(&Receipt { outcome })?;
    client
        .request(
            "PUT",
            &format!("/v1/agent/attempts/{attempt}/receipt"),
            None,
            Some(&body),
            16_384,
        )?
        .expect_status(204, "acknowledge receipt")?;
    journal.append(Event::Acknowledged { job_id })
}

fn receipt_outcome(journal: &Journal, entry: &super::Entry) -> Result<ReceiptOutcome> {
    Ok(match &entry.outcome {
        Some(Outcome::Submitted {
            evidence: Evidence::CaptureFile { .. },
        }) => ReceiptOutcome::Captured,
        Some(Outcome::Submitted {
            evidence: Evidence::CaptureLedger { .. },
        }) => {
            journal.capture(entry)?;
            ReceiptOutcome::Captured
        }
        Some(Outcome::Submitted { .. }) => ReceiptOutcome::Accepted,
        _ => ReceiptOutcome::Uncertain,
    })
}

fn unresolved(client: &Client<'_>) -> Result<Vec<Claim>> {
    let response = client.request("GET", "/v1/agent/attempts", None, None, MAX_INPUT_BYTES)?;
    Ok(serde_json::from_slice(
        response.expect_status(200, "list unresolved grants")?,
    )?)
}
