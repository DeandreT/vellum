use std::{io, path::PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use clap::{Args, Subcommand};
use formats::{Compiled, OutputFormat};
use ir::Sha256Digest;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(target_os = "linux")]
mod handoff;

use super::{Client, Connection, ReceiptOutcome, receipt_outcome};
use crate::{
    Result, json_file,
    managed::{
        Destination, Event, Journal, Outcome, Payload, Profile, Routes, journal::unix_ms, lookup,
        submit,
    },
    stdout,
};

// Offline checkout is intentionally limited to a single bounded, pre-rendered item.
const MAX_CONTENT_BYTES: usize = 1024 * 1024;
const MAX_CHECKOUT_BYTES: usize = MAX_CONTENT_BYTES * 2;

#[derive(Args)]
pub(super) struct Offline {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Request one approved staged job over the local operator socket.
    #[cfg(target_os = "linux")]
    Select {
        #[arg(long)]
        socket: PathBuf,
        #[arg(long)]
        job_id: Uuid,
    },
    /// Handle one operator socket connection on stdin/stdout as the enrolled agent.
    #[cfg(target_os = "linux")]
    Handoff {
        #[arg(long)]
        journal: PathBuf,
        #[arg(long)]
        routes: PathBuf,
        /// Agent-controlled selection file. Repeat for each permitted order.
        #[arg(long, required = true, value_name = "SELECTION")]
        allow: Vec<PathBuf>,
    },
    /// Check out a centrally prepared job to this enrolled journal while connected.
    Stage {
        #[arg(long)]
        journal: PathBuf,
        #[arg(long)]
        routes: PathBuf,
        #[arg(long)]
        request: PathBuf,
        #[command(flatten)]
        connection: Connection,
    },
    /// Consume an exact prepared order locally. Does not contact the service.
    Print {
        #[arg(long)]
        journal: PathBuf,
        #[arg(long)]
        routes: PathBuf,
        #[arg(long)]
        request: PathBuf,
    },
    /// Deliver the original offline outcomes without submitting printer work.
    Sync {
        #[arg(long)]
        journal: PathBuf,
        #[command(flatten)]
        connection: Connection,
    },
}

/// The caller names the complete prepared scope instead of taking scope or
/// authority from a live request or inferred route on the disconnected host.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    job_id: Uuid,
    request_key: Uuid,
    scope: PrintScope,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct PrintScope {
    tenant_id: Uuid,
    site_id: Uuid,
    agent_id: Uuid,
    requested_by: Uuid,
    revision_id: Uuid,
    revision_sha256: Sha256Digest,
    printer_id: String,
    stock_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::managed) struct Manifest {
    pub journal_id: Uuid,
    attempt_id: Uuid,
    selection: Selection,
    not_before_unix_ms: u64,
    expires_unix_ms: u64,
    content_format: OutputFormat,
    content_sha256: Sha256Digest,
    content_length: usize,
    reservation_job_id: Uuid,
    serial_values: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Checkout {
    manifest: Manifest,
    payload: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::managed) struct PreparedPrint {
    checkout: Checkout,
    profile_sha256: Sha256Digest,
}

impl PreparedPrint {
    pub fn job_id(&self) -> Uuid {
        self.manifest().selection.job_id
    }

    pub fn manifest(&self) -> &Manifest {
        &self.checkout.manifest
    }

    pub fn check_start(
        &self,
        now: u64,
        route: &str,
        payload: &Payload,
        attempt_id: Option<Uuid>,
    ) -> Result<()> {
        let grant = self.manifest();
        if route != grant.selection.scope.printer_id
            || attempt_id != Some(grant.attempt_id)
            || payload.sha256 != grant.content_sha256
            || payload.bytes != grant.content_length
            || payload.format != grant.content_format
        {
            return Err(io::Error::other("offline handoff differs from the prepared item").into());
        }
        grant.check_window(now)
    }

    fn check_selection(&self, selection: &Selection) -> Result<()> {
        if self.manifest().selection != *selection {
            return Err(io::Error::other("request is outside the prepared offline scope").into());
        }
        Ok(())
    }
}

impl Manifest {
    fn check_window(&self, now: u64) -> Result<()> {
        if now < self.not_before_unix_ms {
            return Err(io::Error::other("offline grant is not yet valid").into());
        }
        if now >= self.expires_unix_ms {
            return Err(io::Error::other("offline grant expired").into());
        }
        Ok(())
    }
}

impl Checkout {
    fn compile(&self) -> Result<Compiled> {
        let grant = &self.manifest;
        if !(1..=MAX_CONTENT_BYTES).contains(&grant.content_length)
            || self.payload.len() > MAX_CONTENT_BYTES.div_ceil(3) * 4
        {
            return Err(io::Error::other("offline payload exceeds the allowed size").into());
        }
        let bytes = STANDARD.decode(&self.payload)?;
        if bytes.len() != grant.content_length || Sha256Digest::of(&bytes) != grant.content_sha256 {
            return Err(
                io::Error::other("offline payload does not match its length and SHA-256").into(),
            );
        }
        Ok(Compiled {
            format: grant.content_format,
            bytes,
            sha256: grant.content_sha256.clone(),
            diagnostics: Vec::new(),
        })
    }
}

#[derive(Serialize)]
struct JournalBinding<'a> {
    journal_id: Uuid,
    selection: &'a Selection,
}

#[derive(Serialize)]
struct OfflineReceipt {
    journal_id: Uuid,
    started_unix_ms: u64,
    finished_unix_ms: u64,
    outcome: ReceiptOutcome,
}

impl Offline {
    pub(super) fn run(self) -> Result<()> {
        match self.command {
            #[cfg(target_os = "linux")]
            Action::Select { socket, job_id } => handoff::select(&socket, job_id),
            #[cfg(target_os = "linux")]
            Action::Handoff {
                journal,
                routes,
                allow,
            } => handoff::accept(
                io::stdin().lock(),
                io::stdout().lock(),
                &journal,
                &routes,
                &allow,
            ),
            Action::Stage {
                journal,
                routes,
                request,
                connection,
            } => {
                let client = Client::new(&connection)?;
                let mut journal = Journal::open(&journal)?;
                journal.require_scope(&connection.scope())?;
                let selection: Selection = json_file(&request)?;
                let routes: Routes = json_file(&routes)?;
                stage(&mut journal, &routes, &selection, &client)
            }
            Action::Print {
                journal,
                routes,
                request,
            } => {
                let mut journal = Journal::open(&journal)?;
                print(&mut journal, &json_file(&routes)?, &json_file(&request)?)
            }
            Action::Sync {
                journal,
                connection,
            } => {
                let client = Client::new(&connection)?;
                let mut journal = Journal::open(&journal)?;
                journal.require_scope(&connection.scope())?;
                sync(&mut journal, &client)
            }
        }
    }
}

fn stage(
    journal: &mut Journal,
    routes: &Routes,
    selection: &Selection,
    client: &Client<'_>,
) -> Result<()> {
    let job_id = selection.job_id.to_string();
    if let Some(prepared) = journal.offline_prepared.get(&job_id) {
        prepared.check_selection(selection)?;
        return stdout(prepared.manifest());
    }
    let profile = lookup(routes, &selection.scope.printer_id)?;
    // Check the fixed service format and paired storage before binding a
    // checkout. The normal submit path checks them again at handoff.
    profile.check_format(OutputFormat::Zpl)?;
    match (&profile.destination, journal.prepared.is_some()) {
        (Destination::CaptureLedger, false) => {
            return Err(io::Error::other("capture ledger requires a prepared journal").into());
        }
        (Destination::CaptureFile { .. }, true) => {
            return Err(io::Error::other("prepared capture must use capture_ledger").into());
        }
        _ => {}
    }
    journal.preflight_handoff()?;
    let journal_id = match journal.offline_journal {
        Some(id) => id,
        None => {
            let id = Uuid::new_v4();
            journal.append(Event::OfflineJournal { id })?;
            id
        }
    };
    let body = serde_json::to_string(&JournalBinding {
        journal_id,
        selection,
    })?;
    let response = client.request(
        "POST",
        &format!("/v1/agent/offline/{job_id}/checkout"),
        None,
        Some(&body),
        MAX_CHECKOUT_BYTES,
    )?;
    let checkout: Checkout =
        serde_json::from_slice(response.expect_status(200, "stage offline job")?)?;
    let manifest = &checkout.manifest;
    if manifest.selection != *selection
        || manifest.journal_id != journal_id
        || manifest.not_before_unix_ms >= manifest.expires_unix_ms
        || manifest.reservation_job_id != selection.job_id
        || manifest.serial_values.is_empty()
    {
        return Err(
            io::Error::other("checkout does not match the prepared scope and journal").into(),
        );
    }
    profile.check(&checkout.compile()?)?;
    let prepared = PreparedPrint {
        checkout,
        profile_sha256: profile_digest(profile)?,
    };
    journal.append(Event::OfflinePrepared {
        print: Box::new(prepared),
    })?;
    stdout(journal.offline_prepared[&job_id].manifest())
}

fn profile_digest(profile: &Profile) -> Result<Sha256Digest> {
    Ok(Sha256Digest::of(&serde_json::to_vec(profile)?))
}

fn print(journal: &mut Journal, routes: &Routes, selection: &Selection) -> Result<()> {
    print_with(journal, routes, selection, stdout)
}

fn print_with(
    journal: &mut Journal,
    routes: &Routes,
    selection: &Selection,
    report: impl FnOnce(&crate::managed::Entry) -> Result<()>,
) -> Result<()> {
    let job_id = selection.job_id.to_string();
    let prepared = journal.offline_prepared.get(&job_id).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "order was not prepared for offline print",
        )
    })?;
    let grant = prepared.manifest();
    if selection.scope != grant.selection.scope {
        return Err(io::Error::other("request is outside the prepared offline scope").into());
    }
    if selection.request_key != grant.selection.request_key {
        grant.check_window(unix_ms()?)?;
        return Err(io::Error::other("order was not prepared for offline print").into());
    }
    if !journal.entries.contains_key(&job_id) {
        let profile = lookup(routes, &selection.scope.printer_id)?;
        if profile_digest(profile)? != prepared.profile_sha256 {
            return Err(io::Error::other("local route changed since offline preparation").into());
        }
        let compiled = prepared.checkout.compile()?;
        submit(
            journal,
            &job_id,
            Some(prepared.manifest().attempt_id),
            &selection.scope.printer_id,
            profile,
            &compiled,
        )?;
    }
    journal.finish_interrupted(&job_id)?;
    let entry = journal.entry(&job_id)?;
    // Like connected receipt delivery, verify a committed ledger range
    // before returning success, including on a replay without submission.
    receipt_outcome(journal, entry)?;
    report(entry)?;
    if !matches!(entry.outcome, Some(Outcome::Submitted { .. })) {
        return Err(io::Error::other(
            "submission did not complete; inspect the durable journal record",
        )
        .into());
    }
    Ok(())
}

fn sync(journal: &mut Journal, client: &Client<'_>) -> Result<()> {
    let mut reconciled = 0;
    if let Some(journal_id) = journal.offline_journal {
        let pending = journal
            .offline_prepared
            .keys()
            .filter(|id| {
                journal.entries.contains_key(*id) && !journal.offline_acknowledged.contains(*id)
            })
            .cloned()
            .collect::<Vec<_>>();
        for job_id in pending {
            journal.finish_interrupted(&job_id)?;
            let entry = journal.entry(&job_id)?;
            let finished_unix_ms = entry.finished_unix_ms.ok_or_else(|| {
                io::Error::other("offline attempt has no journaled completion time")
            })?;
            let body = serde_json::to_string(&OfflineReceipt {
                journal_id,
                started_unix_ms: entry.started_unix_ms,
                finished_unix_ms,
                outcome: receipt_outcome(journal, entry)?,
            })?;
            client
                .request(
                    "PUT",
                    &format!("/v1/agent/offline/{job_id}/receipt"),
                    None,
                    Some(&body),
                    16_384,
                )?
                .expect_status(204, "reconcile offline receipt")?;
            journal.append(Event::Acknowledged { job_id })?;
            reconciled += 1;
        }
    }
    stdout(&serde_json::json!({ "reconciled": reconciled }))
}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs, path::Path};

    use super::*;
    use crate::managed::Scope;

    const PAYLOAD: &[u8] = b"^XA^FO10,10^FD000042^FS^XZ";
    const PRINTER: &str = "carton-capture";

    fn journal(dir: &Path) -> Journal {
        Journal::create(
            &dir.join("agent.jsonl"),
            Scope::Agent {
                endpoint: "https://agent.example.test".into(),
                agent_id: "site-b".into(),
            },
        )
        .unwrap()
    }

    fn paired(dir: &Path) -> Journal {
        let path = dir.join("agent.jsonl");
        let ledger = dir.join("capture.bin");
        fs::write(&path, []).unwrap();
        fs::write(&ledger, []).unwrap();
        Journal::prepare(
            &path,
            &ledger,
            Scope::Agent {
                endpoint: "https://agent.example.test".into(),
                agent_id: "site-b".into(),
            },
        )
        .unwrap()
    }

    fn stage_fixture(
        journal: &mut Journal,
        dir: &Path,
        not_before_unix_ms: u64,
        expires_unix_ms: u64,
    ) -> (Selection, Routes) {
        let selection = Selection {
            job_id: Uuid::new_v4(),
            request_key: Uuid::new_v4(),
            scope: PrintScope {
                tenant_id: Uuid::new_v4(),
                site_id: Uuid::new_v4(),
                agent_id: Uuid::new_v4(),
                requested_by: Uuid::new_v4(),
                revision_id: Uuid::new_v4(),
                revision_sha256: Sha256Digest::of(b"release package"),
                printer_id: PRINTER.into(),
                stock_id: "carton-4x6".into(),
            },
        };
        let journal_id = Uuid::new_v4();
        journal
            .append(Event::OfflineJournal { id: journal_id })
            .unwrap();
        let profile = Profile {
            format: OutputFormat::Zpl,
            destination: if journal.prepared.is_some() {
                Destination::CaptureLedger
            } else {
                Destination::CaptureFile {
                    directory: dir.to_owned(),
                }
            },
        };
        let checkout = Checkout {
            manifest: Manifest {
                journal_id,
                attempt_id: Uuid::new_v4(),
                selection: selection.clone(),
                not_before_unix_ms,
                expires_unix_ms,
                content_format: OutputFormat::Zpl,
                content_length: PAYLOAD.len(),
                content_sha256: Sha256Digest::of(PAYLOAD),
                reservation_job_id: selection.job_id,
                serial_values: vec!["000042".into()],
            },
            payload: STANDARD.encode(PAYLOAD),
        };
        journal
            .append(Event::OfflinePrepared {
                print: Box::new(PreparedPrint {
                    checkout,
                    profile_sha256: profile_digest(&profile).unwrap(),
                }),
            })
            .unwrap();
        (selection, Routes::from([(PRINTER.into(), profile)]))
    }

    #[test]
    fn paired_capture_replay_verifies_bytes_and_preserves_the_connected_claim_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = paired(dir.path());
        let key = Uuid::new_v4();
        agent.append(Event::ClaimKey { key }).unwrap();
        let (selection, routes) = stage_fixture(&mut agent, dir.path(), 0, u64::MAX);
        let id = selection.job_id.to_string();
        print(&mut agent, &routes, &selection).unwrap();
        drop(agent);

        let ledger = dir.path().join("capture.bin");
        let mut bytes = fs::read(&ledger).unwrap();
        let mut agent = Journal::open(&dir.path().join("agent.jsonl")).unwrap();
        print(&mut agent, &routes, &selection).unwrap();
        assert_eq!(fs::read(&ledger).unwrap(), bytes);
        let entry = agent.entry(&id).unwrap();
        assert_eq!(agent.capture(entry).unwrap(), PAYLOAD);
        assert!(matches!(
            receipt_outcome(&agent, entry).unwrap(),
            ReceiptOutcome::Captured
        ));
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&ledger, &bytes).unwrap();
        assert!(receipt_outcome(&agent, entry).is_err());
        assert!(print(&mut agent, &routes, &selection).is_err());
        assert_eq!(fs::read(&ledger).unwrap(), bytes);
        assert_eq!(agent.claim_key, Some(key));
        assert!(agent.active_job.is_none());
    }

    #[test]
    fn offline_start_blocks_another_prepared_handoff_until_recovered_without_resend() {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = paired(dir.path());
        let (selection, routes) = stage_fixture(&mut agent, dir.path(), 0, u64::MAX);
        let id = selection.job_id.to_string();
        let staged = &agent.offline_prepared[&id];
        agent
            .append(Event::Started {
                job_id: id.clone(),
                route: PRINTER.into(),
                destination: Destination::CaptureLedger,
                payload: Payload::from(&staged.checkout.compile().unwrap()),
                attempt_id: Some(staged.manifest().attempt_id),
            })
            .unwrap();
        drop(agent);
        let ledger = dir.path().join("capture.bin");
        let before = fs::read(&ledger).unwrap();
        let mut agent = Journal::open(&dir.path().join("agent.jsonl")).unwrap();
        assert!(agent.preflight_handoff().is_err());
        assert!(print(&mut agent, &routes, &selection).is_err());
        assert!(matches!(
            agent.entry(&id).unwrap().outcome,
            Some(Outcome::Uncertain { .. })
        ));
        assert_eq!(fs::read(&ledger).unwrap(), before);
        agent.preflight_handoff().unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn handoff_accepts_only_an_exact_allowed_staged_job_and_returns_no_private_data() {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = journal(dir.path());
        let now = unix_ms().unwrap();
        let (selection, profiles) = stage_fixture(&mut agent, dir.path(), now - 1000, now + 60_000);
        drop(agent);
        let routes = dir.path().join("routes.json");
        fs::write(&routes, serde_json::to_vec(&profiles).unwrap()).unwrap();
        let allow = [dir.path().join("allowed.json")];
        let run = |input: &[u8], reply: &mut Vec<u8>| {
            handoff::accept(
                input,
                reply,
                &dir.path().join("agent.jsonl"),
                &routes,
                &allow,
            )
        };
        let mut reply = Vec::new();
        let mut wrong = selection.clone();
        wrong.request_key = Uuid::new_v4();
        fs::write(&allow[0], serde_json::to_vec(&wrong).unwrap()).unwrap();
        let id = selection.job_id.as_bytes();
        assert!(run(id, &mut reply).is_err());
        fs::write(&allow[0], serde_json::to_vec(&selection).unwrap()).unwrap();
        assert!(run(&[id.as_slice(), id.as_slice()].concat(), &mut reply).is_err());
        assert!(run(Uuid::new_v4().as_bytes(), &mut reply).is_err());
        assert!(reply.is_empty());
        let capture = dir.path().join(format!("{}.print", selection.job_id));
        assert!(!capture.exists());
        run(id, &mut reply).unwrap();
        assert_eq!(fs::read(&capture).unwrap(), PAYLOAD);
        fs::remove_file(&capture).unwrap();
        run(id, &mut reply).unwrap();
        assert_eq!(reply, [1, 1]);
        assert!(!capture.exists());
    }

    #[test]
    fn validates_exact_scope_before_capture_and_reopens_without_a_second_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = journal(dir.path());
        let time = unix_ms().unwrap();
        let (mut selection, routes) =
            stage_fixture(&mut journal, dir.path(), time - 1000, time + 60_000);
        let site = selection.scope.site_id;
        selection.scope.site_id = Uuid::new_v4();
        assert!(print(&mut journal, &routes, &selection).is_err());
        assert!(journal.entries.is_empty());
        selection.scope.site_id = site;

        let path = dir.path().join(format!("{}.print", selection.job_id));
        assert!(!path.exists());
        print(&mut journal, &routes, &selection).unwrap();
        assert_eq!(fs::read(&path).unwrap(), PAYLOAD);
        fs::remove_file(&path).unwrap();
        drop(journal);

        let mut journal = Journal::open(&dir.path().join("agent.jsonl")).unwrap();
        print(&mut journal, &routes, &selection).unwrap();
        assert!(!path.exists());
        assert_eq!(journal.entries.len(), 1);
    }

    #[test]
    fn enforces_the_f07_expiry_boundary_without_admitting_expired_work() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = journal(dir.path());
        let expiry = unix_ms().unwrap() - 1000;
        let (mut selection, routes) =
            stage_fixture(&mut journal, dir.path(), expiry - 5000, expiry);
        let prepared = &journal.offline_prepared[&selection.job_id.to_string()];
        let payload = Payload::from(&prepared.checkout.compile().unwrap());
        let id = Some(prepared.manifest().attempt_id);
        assert!(
            prepared
                .check_start(expiry - 1000, PRINTER, &payload, id)
                .is_ok()
        );
        assert!(
            prepared
                .check_start(expiry + 1000, PRINTER, &payload, id)
                .is_err()
        );
        let error = print(&mut journal, &routes, &selection).unwrap_err();
        assert_eq!(error.to_string(), "offline grant expired");
        #[cfg(target_os = "linux")]
        {
            let profiles = dir.path().join("routes.json");
            let allowed = dir.path().join("allowed.json");
            fs::write(&profiles, serde_json::to_vec(&routes).unwrap()).unwrap();
            fs::write(&allowed, serde_json::to_vec(&selection).unwrap()).unwrap();
            drop(journal);
            let error = handoff::accept(
                &selection.job_id.as_bytes()[..],
                io::sink(),
                &dir.path().join("agent.jsonl"),
                &profiles,
                &[allowed],
            )
            .unwrap_err();
            assert_eq!(error.to_string(), "offline grant expired");
            journal = Journal::open(&dir.path().join("agent.jsonl")).unwrap();
        }
        selection.request_key = Uuid::new_v4();
        let error = print(&mut journal, &routes, &selection).unwrap_err();
        assert_eq!(error.to_string(), "offline grant expired");
        assert!(journal.entries.is_empty());
        assert!(
            !dir.path()
                .join(format!("{}.print", selection.job_id))
                .exists()
        );
    }

    #[test]
    fn interrupted_started_event_is_uncertain_and_never_resends() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = journal(dir.path());
        let time = unix_ms().unwrap();
        let (selection, routes) =
            stage_fixture(&mut journal, dir.path(), time - 1000, time + 60_000);
        let job_id = selection.job_id.to_string();
        let prepared = &journal.offline_prepared[&job_id];
        journal
            .append(Event::Started {
                job_id: job_id.clone(),
                route: PRINTER.into(),
                destination: routes[PRINTER].destination.clone(),
                payload: Payload::from(&prepared.checkout.compile().unwrap()),
                attempt_id: Some(prepared.manifest().attempt_id),
            })
            .unwrap();
        drop(journal);

        let mut journal = Journal::open(&dir.path().join("agent.jsonl")).unwrap();
        assert!(print(&mut journal, &routes, &selection).is_err());
        assert!(matches!(
            journal.entries[&job_id].outcome,
            Some(Outcome::Uncertain { .. })
        ));
        assert!(!dir.path().join(format!("{job_id}.print")).exists());
    }

    #[test]
    fn rejects_changed_prepared_payload_before_the_first_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = journal(dir.path());
        let time = unix_ms().unwrap();
        let (selection, routes) =
            stage_fixture(&mut journal, dir.path(), time - 1000, time + 60_000);
        let job_id = selection.job_id.to_string();
        let prepared = journal.offline_prepared.get_mut(&job_id).unwrap();
        let mut changed = PAYLOAD.to_vec();
        changed[0] = b'!';
        prepared.checkout.payload = STANDARD.encode(changed);
        let error = print(&mut journal, &routes, &selection).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("does not match its length and SHA-256")
        );
        assert!(journal.entries.is_empty());
        assert!(!dir.path().join(format!("{job_id}.print")).exists());
    }
}
