use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Seek, SeekFrom, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(target_os = "linux")]
use super::agent::offline::PreparedPrint;
use super::{
    Destination, Disposition, Entry, Evidence, Outcome, Payload, Reconciliation,
    ledger::{HEADER_LEN, Pair, TAG_LEN, check_payload_size},
    routes::sync_directory,
};
use crate::Result;

const JOURNAL_VERSION: u8 = 1;
const PREPARED_JOURNAL_VERSION: u8 = 2;

pub(super) fn unix_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub(super) enum Scope {
    Local,
    Agent { endpoint: String, agent_id: String },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(super) enum Event {
    Initialized {
        version: u8,
        scope: Scope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prepared: Option<Pair>,
    },
    ClaimKey {
        key: Uuid,
    },
    EmptyClaim {
        key: Uuid,
    },
    #[cfg(target_os = "linux")]
    OfflineJournal {
        id: Uuid,
    },
    #[cfg(target_os = "linux")]
    OfflinePrepared {
        print: Box<PreparedPrint>,
    },
    Started {
        job_id: String,
        route: String,
        destination: Destination,
        payload: Payload,
        attempt_id: Option<Uuid>,
    },
    Finished {
        job_id: String,
        outcome: Outcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ledger_end: Option<u64>,
    },
    Acknowledged {
        job_id: String,
    },
    Reconciled {
        job_id: String,
        disposition: Disposition,
        note: String,
    },
}

#[derive(Deserialize, Serialize)]
struct Record {
    unix_ms: u64,
    #[serde(flatten)]
    event: Event,
}

pub(super) struct Journal {
    file: File,
    scope: Option<Scope>,
    pub prepared: Option<Pair>,
    ledger_writer: Option<File>,
    ledger_end: u64,
    prepared_job: Option<String>,
    pub claim_key: Option<Uuid>,
    pub active_job: Option<String>,
    pub entries: BTreeMap<String, Entry>,
    #[cfg(target_os = "linux")]
    pub offline_journal: Option<Uuid>,
    #[cfg(target_os = "linux")]
    pub offline_prepared: BTreeMap<String, PreparedPrint>,
    #[cfg(target_os = "linux")]
    pub offline_acknowledged: std::collections::BTreeSet<String>,
}

#[cfg(test)]
pub(super) mod restart;

impl Journal {
    pub fn local(path: &Path, prepared: bool) -> Result<Self> {
        let journal = match Self::open(path) {
            Err(error)
                if !prepared
                    && error
                        .downcast_ref::<io::Error>()
                        .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
            {
                match Self::create(path, Scope::Local) {
                    Err(error)
                        if error
                            .downcast_ref::<io::Error>()
                            .is_some_and(|e| e.kind() == io::ErrorKind::AlreadyExists) =>
                    {
                        Self::open(path)?
                    }
                    result => result?,
                }
            }
            result => result?,
        };
        journal.require_scope(&Scope::Local)?;
        if journal.prepared.is_some() != prepared {
            return Err(
                io::Error::other("--prepared must match the journal's configured profile").into(),
            );
        }
        Ok(journal)
    }

    pub fn create(path: &Path, scope: Scope) -> Result<Self> {
        Self::require_writable_platform()?;
        let parent = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let pending = tempfile::NamedTempFile::new_in(parent)?;
        let mut journal = Self::locked(pending.reopen()?, true)?;
        journal.append(Event::Initialized {
            version: JOURNAL_VERSION,
            scope,
            prepared: None,
        })?;
        pending
            .persist_noclobber(path)
            .map_err(|error| error.error)?;
        sync_directory(parent)?;
        Ok(journal)
    }

    pub fn prepare(path: &Path, ledger: &Path, scope: Scope) -> Result<Self> {
        Self::require_prepared_platform()?;
        Self::prepare_existing(path, ledger, scope)
    }

    fn prepare_existing(path: &Path, ledger: &Path, scope: Scope) -> Result<Self> {
        if !path.metadata()?.is_file() {
            return Err(
                io::Error::other("prepared journal must be an existing regular file").into(),
            );
        }
        let mut journal =
            Self::locked(OpenOptions::new().read(true).write(true).open(path)?, true)?;
        if journal.file.metadata()?.len() != 0 {
            return Err(io::Error::other("prepare requires an existing empty journal").into());
        }
        let pair = Pair::prepare(ledger)?;
        journal.append(Event::Initialized {
            version: PREPARED_JOURNAL_VERSION,
            scope,
            prepared: Some(pair),
        })?;
        Ok(journal)
    }

    pub fn open(path: &Path) -> Result<Self> {
        Self::require_prepared_platform()?;
        Self::load(OpenOptions::new().read(true).write(true).open(path)?, true)
    }

    pub fn read(path: &Path) -> Result<Self> {
        Self::load(File::open(path)?, false)
    }

    pub fn require_writable_platform() -> Result<()> {
        if !cfg!(unix) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "managed print needs durable journal publication, which is unavailable on this platform",
            ).into());
        }
        Ok(())
    }

    pub fn require_prepared_platform() -> Result<()> {
        if !cfg!(any(unix, windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "managed print needs durable prepared storage, which is unavailable on this platform",
            )
            .into());
        }
        Ok(())
    }

    fn load(file: File, writable: bool) -> Result<Self> {
        let mut journal = Self::locked(file, writable)?;
        let mut reader = BufReader::new(journal.file.try_clone()?);
        let mut line = Vec::new();
        let mut offset = 0;
        let mut torn = false;
        while reader.read_until(b'\n', &mut line)? > 0 {
            if !line.ends_with(b"\n") {
                // No terminal newline can have been committed by append(). A torn
                // result leaves its previously synced Started record intact.
                torn = true;
                break;
            }
            journal.apply(serde_json::from_slice(&line)?)?;
            offset += line.len() as u64;
            line.clear();
        }
        drop(reader);
        if journal.scope.is_none() {
            return Err(io::Error::other("journal has no initialized scope").into());
        }
        if writable {
            if !cfg!(unix) && journal.prepared.is_none() {
                Self::require_writable_platform()?;
            }
            if let Some(pair) = &journal.prepared {
                // A missing ledger is not a missing journal. Preserve the
                // existing history and stop before taking another attempt.
                let len = pair.len().map_err(|error| {
                    io::Error::other(format!("prepared print storage is unavailable: {error}"))
                })?;
                let limit = match &journal.prepared_job {
                    Some(id) => journal.ledger_limit(journal.entry(id)?)?,
                    None => journal.ledger_end,
                };
                if !(journal.ledger_end..=limit).contains(&len) {
                    return Err(io::Error::other(
                        "prepared journal and ledger contain different attempt histories",
                    )
                    .into());
                }
            }
            if torn {
                journal.file.set_len(offset)?;
            }
            journal.file.seek(SeekFrom::End(0))?;
            // Commit records a previous writer may have written but not synced
            // before using them to choose an action.
            journal.file.sync_all()?;
        }
        Ok(journal)
    }

    fn locked(file: File, writable: bool) -> Result<Self> {
        let lock = if writable {
            file.try_lock()
        } else {
            file.try_lock_shared()
        };
        lock.map_err(|error| io::Error::other(format!("cannot lock print journal: {error}")))?;
        Ok(Self {
            file,
            scope: None,
            prepared: None,
            ledger_writer: None,
            ledger_end: HEADER_LEN,
            prepared_job: None,
            claim_key: None,
            active_job: None,
            entries: BTreeMap::new(),
            #[cfg(target_os = "linux")]
            offline_journal: None,
            #[cfg(target_os = "linux")]
            offline_prepared: BTreeMap::new(),
            #[cfg(target_os = "linux")]
            offline_acknowledged: Default::default(),
        })
    }

    pub fn require_scope(&self, scope: &Scope) -> Result<()> {
        if self.scope.as_ref() == Some(scope) {
            Ok(())
        } else {
            Err(io::Error::other(
                "this journal belongs to another agent, endpoint, or local print mode",
            )
            .into())
        }
    }

    pub fn append(&mut self, event: Event) -> Result<()> {
        let record = Record {
            unix_ms: unix_ms()?,
            event,
        };
        let mut bytes = serde_json::to_vec(&record)?;
        bytes.push(b'\n');
        self.apply(record)?;
        self.file.write_all(&bytes)?;
        self.file.sync_all()?;
        Ok(())
    }

    pub fn entry(&self, job_id: &str) -> Result<&Entry> {
        self.entries.get(job_id).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "unknown job ID in this journal").into()
        })
    }

    pub fn pair(&self) -> io::Result<&Pair> {
        self.prepared
            .as_ref()
            .ok_or_else(|| io::Error::other("capture ledger requires a prepared journal"))
    }

    pub fn preflight_handoff(&mut self) -> Result<()> {
        #[cfg(target_os = "linux")]
        if self
            .prepared_job
            .as_ref()
            .is_some_and(|id| self.offline_prepared.contains_key(id))
        {
            return Err(io::Error::other(
                "recover the interrupted offline job before another handoff",
            )
            .into());
        }
        if let Some(pair) = &self.prepared
            && self.ledger_writer.is_none()
        {
            let writer = pair.open_writer()?;
            if writer.metadata()?.len() != self.ledger_end {
                return Err(io::Error::other(
                    "prepared capture ledger changed before possible handoff",
                )
                .into());
            }
            // Hold the pair's writer lock through the claim and handoff.
            self.ledger_writer = Some(writer);
        }
        Ok(())
    }

    pub fn append_prepared(&self, entry: &Entry, bytes: &[u8]) -> Result<u64> {
        let writer = self
            .ledger_writer
            .as_ref()
            .ok_or_else(|| io::Error::other("prepared ledger is not open for writing"))?;
        Ok(self.pair()?.append(writer, entry, self.ledger_end, bytes)?)
    }

    pub fn capture_outcome(&self, entry: &Entry, bytes: &[u8]) -> Result<Outcome> {
        Ok(Outcome::Submitted {
            evidence: Evidence::CaptureLedger {
                ledger_id: self.pair()?.id,
                offset: self.append_prepared(entry, bytes)?,
            },
        })
    }

    fn ledger_limit(&self, entry: &Entry) -> io::Result<u64> {
        // Queue handoffs commit a fixed attempt marker. A capture also stores
        // its exact payload before the journal can refer to its location.
        let bytes = if matches!(entry.destination, Destination::CaptureLedger) {
            check_payload_size(entry.payload.bytes)?;
            entry.payload.bytes as u64
        } else {
            0
        };
        self.ledger_end
            .checked_add(TAG_LEN + bytes)
            .ok_or_else(|| io::Error::other("prepared ledger range overflow"))
    }

    pub fn capture(&self, entry: &Entry) -> Result<Vec<u8>> {
        match &entry.outcome {
            Some(Outcome::Submitted {
                evidence: Evidence::CaptureLedger { ledger_id, offset },
            }) => Ok(self.pair()?.read(entry, *ledger_id, *offset)?),
            _ => Err(io::Error::other("job has no committed capture-ledger range").into()),
        }
    }

    pub fn finish_interrupted(&mut self, job_id: &str) -> Result<()> {
        if self.entry(job_id)?.outcome.is_none() {
            self.finish(job_id, Outcome::Uncertain {
                    detail: "previous process stopped after recording a possible handoff; inspect the destination".into(),
                    spool_id: None,
            })?;
        }
        Ok(())
    }

    pub fn finish(&mut self, job_id: &str, outcome: Outcome) -> Result<()> {
        let ledger_end = match (&self.prepared, &self.ledger_writer) {
            // Normal submission has already flushed the marker (and any capture).
            (Some(_), Some(writer)) => Some(writer.metadata()?.len()),
            (Some(pair), None) => Some(pair.sync_interrupted_tail(self.ledger_end)?),
            (None, _) => None,
        };
        self.append(Event::Finished {
            job_id: job_id.to_owned(),
            outcome,
            ledger_end,
        })?;
        self.ledger_writer = None;
        Ok(())
    }

    fn apply(&mut self, Record { unix_ms, event }: Record) -> Result<()> {
        let invalid = || io::Error::other("invalid print journal transition");
        match event {
            Event::Initialized {
                version,
                scope,
                prepared,
            } if self.scope.is_none()
                && matches!(
                    (version, prepared.is_some()),
                    (JOURNAL_VERSION, false) | (PREPARED_JOURNAL_VERSION, true)
                ) =>
            {
                self.scope = Some(scope);
                self.prepared = prepared;
            }
            Event::ClaimKey { key }
                if matches!(self.scope, Some(Scope::Agent { .. })) && self.claim_key.is_none() =>
            {
                self.claim_key = Some(key);
            }
            Event::EmptyClaim { key }
                if self.claim_key == Some(key) && self.active_job.is_none() =>
            {
                self.claim_key = None;
            }
            #[cfg(target_os = "linux")]
            Event::OfflineJournal { id }
                if matches!(self.scope, Some(Scope::Agent { .. }))
                    && self.offline_journal.is_none() =>
            {
                self.offline_journal = Some(id);
            }
            #[cfg(target_os = "linux")]
            Event::OfflinePrepared { print }
                if matches!(self.scope, Some(Scope::Agent { .. }))
                    && self.offline_journal == Some(print.manifest().journal_id) =>
            {
                let job_id = print.job_id().to_string();
                if self.entries.contains_key(&job_id) || self.offline_prepared.contains_key(&job_id)
                {
                    return Err(invalid().into());
                }
                self.offline_prepared.insert(job_id, *print);
            }
            Event::Started {
                job_id,
                route,
                destination,
                payload,
                attempt_id,
            } if self.prepared_job.is_none() && !self.entries.contains_key(&job_id) => {
                match self.scope {
                    Some(Scope::Local) if attempt_id.is_none() => {}
                    #[cfg(target_os = "linux")]
                    Some(Scope::Agent { .. }) if self.offline_prepared.contains_key(&job_id) => {
                        self.offline_prepared[&job_id]
                            .check_start(unix_ms, &route, &payload, attempt_id)?;
                    }
                    Some(Scope::Agent { .. })
                        if attempt_id.is_some()
                            && self.claim_key.is_some()
                            && self.active_job.is_none() =>
                    {
                        self.active_job = Some(job_id.clone());
                    }
                    _ => return Err(invalid().into()),
                }
                if self.prepared.is_some() {
                    self.prepared_job = Some(job_id.clone());
                }
                self.entries.insert(
                    job_id.clone(),
                    Entry {
                        job_id,
                        route,
                        destination,
                        payload,
                        attempt_id,
                        started_unix_ms: unix_ms,
                        outcome: None,
                        finished_unix_ms: None,
                        reconciliation: Vec::new(),
                    },
                );
            }
            Event::Finished {
                job_id,
                outcome,
                ledger_end,
            } => {
                let entry = self.entry(&job_id)?;
                if entry.outcome.is_some() {
                    return Err(invalid().into());
                }
                match (&self.prepared, ledger_end) {
                    (Some(pair), Some(end)) if self.prepared_job.as_ref() == Some(&job_id) => {
                        let limit = self.ledger_limit(entry)?;
                        if !(self.ledger_end..=limit).contains(&end)
                            || (matches!(outcome, Outcome::Submitted { .. }) && end != limit)
                        {
                            return Err(invalid().into());
                        }
                        if let Outcome::Submitted { evidence } = &outcome {
                            match (&entry.destination, evidence) {
                                (
                                    Destination::CaptureLedger,
                                    Evidence::CaptureLedger { ledger_id, offset },
                                ) if pair.id == *ledger_id && *offset == self.ledger_end => {}
                                (Destination::CaptureLedger, _)
                                | (_, Evidence::CaptureLedger { .. }) => {
                                    return Err(invalid().into());
                                }
                                _ => {}
                            }
                        }
                        self.ledger_end = end;
                        self.prepared_job = None;
                    }
                    (None, None)
                        if !matches!(
                            outcome,
                            Outcome::Submitted {
                                evidence: Evidence::CaptureLedger { .. },
                            }
                        ) => {}
                    _ => return Err(invalid().into()),
                }
                let entry = self.entries.get_mut(&job_id).ok_or_else(invalid)?;
                entry.outcome = Some(outcome);
                entry.finished_unix_ms = Some(unix_ms);
            }
            Event::Acknowledged { job_id } if self.active_job.as_ref() == Some(&job_id) => {
                if self.entry(&job_id)?.outcome.is_none() {
                    return Err(invalid().into());
                }
                self.claim_key = None;
                self.active_job = None;
            }
            #[cfg(target_os = "linux")]
            Event::Acknowledged { job_id } if self.offline_prepared.contains_key(&job_id) => {
                if self.entry(&job_id)?.outcome.is_none()
                    || !self.offline_acknowledged.insert(job_id)
                {
                    return Err(invalid().into());
                }
            }
            Event::Reconciled {
                job_id,
                disposition,
                note,
            } => {
                let entry = self.entries.get_mut(&job_id).ok_or_else(invalid)?;
                if !matches!(entry.outcome, Some(Outcome::Uncertain { .. })) {
                    return Err(invalid().into());
                }
                entry.reconciliation.push(Reconciliation {
                    recorded_unix_ms: unix_ms,
                    disposition,
                    note,
                });
            }
            _ => return Err(invalid().into()),
        }
        Ok(())
    }
}
