use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Seek, SeekFrom, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    Destination, Disposition, Entry, Outcome, Payload, Reconciliation, routes::sync_directory,
};
use crate::Result;

const JOURNAL_VERSION: u8 = 1;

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
    },
    ClaimKey {
        key: Uuid,
    },
    EmptyClaim {
        key: Uuid,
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
    pub claim_key: Option<Uuid>,
    pub active_job: Option<String>,
    pub entries: BTreeMap<String, Entry>,
}

impl Journal {
    pub fn local(path: &Path) -> Result<Self> {
        let journal = match Self::open(path) {
            Err(error)
                if error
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
        })?;
        pending
            .persist_noclobber(path)
            .map_err(|error| error.error)?;
        sync_directory(parent)?;
        Ok(journal)
    }

    pub fn open(path: &Path) -> Result<Self> {
        Self::require_writable_platform()?;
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

    fn load(file: File, writable: bool) -> Result<Self> {
        let mut journal = Self::locked(file, writable)?;
        let mut reader = BufReader::new(journal.file.try_clone()?);
        let mut line = Vec::new();
        let mut offset = 0;
        while reader.read_until(b'\n', &mut line)? > 0 {
            if !line.ends_with(b"\n") {
                // No terminal newline can have been committed by append(). A torn
                // result leaves its previously synced Started record intact.
                if writable {
                    journal.file.set_len(offset)?;
                    journal.file.sync_all()?;
                }
                break;
            }
            journal.apply(serde_json::from_slice(&line)?)?;
            offset += line.len() as u64;
            line.clear();
        }
        drop(reader);
        if writable {
            journal.file.seek(SeekFrom::End(0))?;
            // Commit records a previous writer may have written but not synced
            // before using them to choose an action.
            journal.file.sync_all()?;
        }
        if journal.scope.is_none() {
            return Err(io::Error::other("journal has no initialized scope").into());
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
            claim_key: None,
            active_job: None,
            entries: BTreeMap::new(),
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
        let unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_millis()
            .try_into()?;
        let record = Record { unix_ms, event };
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

    pub fn finish_interrupted(&mut self, job_id: &str) -> Result<()> {
        if self.entry(job_id)?.outcome.is_none() {
            self.append(Event::Finished {
                job_id: job_id.to_owned(),
                outcome: Outcome::Uncertain {
                    detail: "previous process stopped after recording a possible handoff; inspect the destination".into(),
                    spool_id: None,
                },
            })?;
        }
        Ok(())
    }

    fn apply(&mut self, Record { unix_ms, event }: Record) -> Result<()> {
        let invalid = || io::Error::other("invalid print journal transition");
        match event {
            Event::Initialized { version, scope }
                if self.scope.is_none() && version == JOURNAL_VERSION =>
            {
                self.scope = Some(scope);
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
            Event::Started {
                job_id,
                route,
                destination,
                payload,
                attempt_id,
            } if !self.entries.contains_key(&job_id)
                && (match self.scope {
                    Some(Scope::Local) => attempt_id.is_none(),
                    Some(Scope::Agent { .. }) => {
                        attempt_id.is_some()
                            && self.claim_key.is_some()
                            && self.active_job.is_none()
                    }
                    None => false,
                }) =>
            {
                if attempt_id.is_some() {
                    self.active_job = Some(job_id.clone());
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
            Event::Finished { job_id, outcome } => {
                let entry = self.entries.get_mut(&job_id).ok_or_else(invalid)?;
                if entry.outcome.is_some() {
                    return Err(invalid().into());
                }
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
