use std::{collections::BTreeSet, io, path::PathBuf, str};

use clap::Args;
use ir::Sha256Digest;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::{Entry, Evidence, Journal, Outcome};
use crate::{
    Result, read,
    rfid::{Artifact, ExpectedItem, VERSION, identity, require, same_tid, valid_tid},
    save, stdout,
};

#[derive(Args)]
pub(super) struct Reconcile {
    #[arg(long)]
    artifact: PathBuf,
    #[arg(long)]
    observations: PathBuf,
    /// Optionally associate the original raw print receipt without changing it.
    #[arg(long, requires = "job_id")]
    journal: Option<PathBuf>,
    #[arg(long, requires = "journal")]
    job_id: Option<String>,
    #[arg(short, long)]
    output: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transcript {
    schema_version: u8,
    artifact_sha256: Sha256Digest,
    attempt_id: String,
    source: Source,
    handoff: Handoff,
    target_after: Option<Observation>,
    control_before: Option<Observation>,
    control_after: Option<Observation>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Source {
    Synthetic {
        fixture: String,
    },
    Measured {
        station_id: String,
        encoder_id: String,
        encoder_firmware: String,
        reader_id: String,
        scanner_id: String,
        inlay_model: String,
        inlay_lot: String,
    },
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Handoff {
    Complete,
    Interrupted,
    Uncertain,
    NotAttempted,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    item_id: String,
    acquisition_id: String,
    isolated: bool,
    complete: bool,
    scan: Option<String>,
    epc_hex: Option<String>,
    tid_hex: Option<String>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    TargetAfter,
    ControlBefore,
    ControlAfter,
}

#[derive(Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
enum Finding {
    ArtifactMismatch,
    AttemptMismatch,
    SourceAttribution,
    HandoffNotComplete,
    MissingObservation { phase: Phase },
    WrongItem { phase: Phase },
    UnattributedAcquisition { phase: Phase },
    NotIsolated { phase: Phase },
    IncompleteRead { phase: Phase },
    ScanMismatch { phase: Phase },
    EpcMismatch { phase: Phase },
    AdjacentEpc,
    TidMismatch { phase: Phase },
    ControlTagChanged,
    SameTag,
    RawPrintPayloadMismatch,
    RawPrintAttemptMismatch,
    RawPrintHandoffUnresolved,
    RawCaptureIsNotMeasurement,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    SyntheticMatch,
    IndependentReadbackConfirmed,
    Quarantined,
}

#[derive(Serialize)]
struct Receipt<'a> {
    schema_version: u8,
    status: Status,
    artifact_sha256: Sha256Digest,
    attempt_id: &'a str,
    target: &'a ExpectedItem,
    control: &'a ExpectedItem,
    source: &'a Source,
    observation_sha256: Sha256Digest,
    original_transcript: &'a str,
    raw_print_receipt: Option<RawPrintReceipt<'a>>,
    findings: Vec<Finding>,
    automatic_reencode: bool,
}

#[derive(Serialize)]
struct RawPrintReceipt<'a> {
    job_id: &'a str,
    attempt_id: Option<uuid::Uuid>,
    payload_sha256: &'a Sha256Digest,
    outcome: &'a Option<Outcome>,
}

impl Reconcile {
    pub fn run(self) -> Result<()> {
        let artifact_bytes = read(&self.artifact)?;
        let artifact: Artifact = serde_json::from_slice(&artifact_bytes)?;
        artifact.validate()?;
        let artifact_sha256 = Sha256Digest::of(&artifact_bytes);
        let observation_bytes = read(&self.observations)?;
        let transcript: Transcript = serde_json::from_slice(&observation_bytes)?;
        require(
            transcript.schema_version == VERSION,
            "unsupported RFID transcript version",
        )?;
        let journal = self.journal.as_deref().map(Journal::read).transpose()?;
        let raw = journal
            .as_ref()
            .zip(self.job_id.as_deref())
            .map(|(journal, job_id)| journal.entry(job_id))
            .transpose()?;

        let mut findings = transcript.compare(&artifact, &artifact_sha256);
        let synthetic = matches!(transcript.source, Source::Synthetic { .. });
        let raw_print_receipt =
            raw.map(|entry| raw_receipt(entry, &artifact, synthetic, &mut findings));
        let status = if !findings.is_empty() {
            Status::Quarantined
        } else if synthetic {
            Status::SyntheticMatch
        } else {
            Status::IndependentReadbackConfirmed
        };
        let receipt = Receipt {
            schema_version: VERSION,
            status,
            artifact_sha256,
            attempt_id: &artifact.attempt_id,
            target: &artifact.target,
            control: &artifact.control,
            source: &transcript.source,
            observation_sha256: Sha256Digest::of(&observation_bytes),
            original_transcript: str::from_utf8(&observation_bytes)?,
            raw_print_receipt,
            findings,
            automatic_reencode: false,
        };
        save(&self.output, &serde_json::to_vec_pretty(&receipt)?)?;
        stdout(&json!({
            "status": status,
            "receipt": self.output,
            "findings": receipt.findings,
        }))?;
        if matches!(status, Status::Quarantined) {
            return Err(io::Error::other("RFID evidence quarantined; see the receipt").into());
        }
        Ok(())
    }
}

impl Transcript {
    fn compare(&self, artifact: &Artifact, artifact_sha256: &Sha256Digest) -> Vec<Finding> {
        let mut findings = Vec::new();
        if &self.artifact_sha256 != artifact_sha256 {
            findings.push(Finding::ArtifactMismatch);
        }
        if self.attempt_id != artifact.attempt_id {
            findings.push(Finding::AttemptMismatch);
        }
        if !self.source.attributed() {
            findings.push(Finding::SourceAttribution);
        }
        if self.handoff != Handoff::Complete {
            findings.push(Finding::HandoffNotComplete);
        }

        let mut acquisitions = BTreeSet::new();
        for (phase, observation, expected) in [
            (Phase::TargetAfter, &self.target_after, &artifact.target),
            (
                Phase::ControlBefore,
                &self.control_before,
                &artifact.control,
            ),
            (Phase::ControlAfter, &self.control_after, &artifact.control),
        ] {
            if let Some(observation) = observation {
                if !identity(&observation.acquisition_id)
                    || !acquisitions.insert(&observation.acquisition_id)
                {
                    findings.push(Finding::UnattributedAcquisition { phase });
                }
                observation.compare(phase, expected, &mut findings);
            } else {
                findings.push(Finding::MissingObservation { phase });
            }
        }
        if self
            .target_after
            .as_ref()
            .and_then(|read| read.epc_hex.as_deref())
            .is_some_and(|epc| epc.eq_ignore_ascii_case(&artifact.control.epc_hex))
        {
            findings.push(Finding::AdjacentEpc);
        }
        if let (Some(before), Some(after)) = (&self.control_before, &self.control_after)
            && (before.tid_hex.is_some() || after.tid_hex.is_some())
            && !same_tid(before.tid(), after.tid())
        {
            findings.push(Finding::ControlTagChanged);
        }
        let target_tid = self
            .target_after
            .as_ref()
            .and_then(Observation::tid)
            .or(artifact.target.tid_hex.as_deref());
        if [&self.control_before, &self.control_after]
            .iter()
            .any(|control| same_tid(target_tid, control.as_ref().and_then(Observation::tid)))
            || same_tid(target_tid, artifact.control.tid_hex.as_deref())
        {
            findings.push(Finding::SameTag);
        }
        findings
    }
}

impl Source {
    fn attributed(&self) -> bool {
        match self {
            Self::Synthetic { fixture } => identity(fixture),
            Self::Measured {
                station_id,
                encoder_id,
                encoder_firmware,
                reader_id,
                scanner_id,
                inlay_model,
                inlay_lot,
            } => {
                [
                    station_id,
                    encoder_id,
                    encoder_firmware,
                    reader_id,
                    scanner_id,
                    inlay_model,
                    inlay_lot,
                ]
                .into_iter()
                .all(|value| identity(value))
                    && encoder_id != reader_id
                    && encoder_id != scanner_id
            }
        }
    }
}

impl Observation {
    fn tid(&self) -> Option<&str> {
        self.tid_hex.as_deref()
    }

    fn compare(&self, phase: Phase, expected: &ExpectedItem, findings: &mut Vec<Finding>) {
        if self.item_id != expected.item_id {
            findings.push(Finding::WrongItem { phase });
        }
        if !self.isolated {
            findings.push(Finding::NotIsolated { phase });
        }
        if !self.complete {
            findings.push(Finding::IncompleteRead { phase });
        }
        if self
            .scan
            .as_deref()
            .and_then(|scan| scan.strip_prefix("]C100"))
            != Some(expected.sscc.as_str())
        {
            findings.push(Finding::ScanMismatch { phase });
        }
        if !self
            .epc_hex
            .as_deref()
            .is_some_and(|epc| epc.eq_ignore_ascii_case(&expected.epc_hex))
        {
            findings.push(Finding::EpcMismatch { phase });
        }
        if self.tid().is_some_and(|tid| !valid_tid(tid))
            || (expected.tid_hex.is_some() && !same_tid(self.tid(), expected.tid_hex.as_deref()))
        {
            findings.push(Finding::TidMismatch { phase });
        }
    }
}

fn raw_receipt<'a>(
    entry: &'a Entry,
    artifact: &Artifact,
    synthetic: bool,
    findings: &mut Vec<Finding>,
) -> RawPrintReceipt<'a> {
    if entry.payload.format != artifact.label.format
        || entry.payload.bytes != artifact.label.zpl.len()
        || entry.payload.sha256 != artifact.label.sha256
    {
        findings.push(Finding::RawPrintPayloadMismatch);
    }
    if entry
        .attempt_id
        .is_some_and(|id| id.to_string() != artifact.attempt_id)
        || (entry.attempt_id.is_none() && entry.job_id != artifact.attempt_id)
    {
        findings.push(Finding::RawPrintAttemptMismatch);
    }
    match &entry.outcome {
        Some(Outcome::Submitted {
            evidence: Evidence::LocalStream | Evidence::QueueAccepted { .. },
        }) => {}
        Some(Outcome::Submitted { .. }) if synthetic => {}
        Some(Outcome::Submitted { .. }) => findings.push(Finding::RawCaptureIsNotMeasurement),
        _ => findings.push(Finding::RawPrintHandoffUnresolved),
    }
    RawPrintReceipt {
        job_id: &entry.job_id,
        attempt_id: entry.attempt_id,
        payload_sha256: &entry.payload.sha256,
        outcome: &entry.outcome,
    }
}
