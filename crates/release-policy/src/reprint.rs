use std::collections::BTreeMap;

use ir::Sha256Digest;
use uuid::Uuid;

use crate::{Actor, Denial, Revision, Role, checked_reason};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Captured,
    PhysicalConfirmed,
    Accepted,
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoricalLabel {
    pub instance_id: Uuid,
    pub serial: Option<String>,
    pub payload_sha256: Sha256Digest,
}

/// A tenant- and site-scoped job and retained label instances resolved by the
/// service. `reprint_permitted` reflects the deployment's current policy for
/// those exact historical artifacts, including withdrawal and retention.
pub struct OriginalJob<'a> {
    pub job_id: Uuid,
    pub revision: &'a Revision,
    pub outcome: Outcome,
    pub reprint_permitted: bool,
    pub labels: &'a [HistoricalLabel],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reprint<'a> {
    pub original_job: Uuid,
    pub revision: &'a Revision,
    pub labels: Vec<&'a HistoricalLabel>,
    pub actor: Uuid,
    pub reason: String,
}

/// Bind a reasoned selection to retained identities in their original order.
/// This does not allocate serials, render new output, or enqueue a replacement.
pub fn authorize_reprint<'a>(
    job: OriginalJob<'a>,
    actor: Actor<'_>,
    requested: &[Uuid],
    reason: &str,
) -> Result<Reprint<'a>, Denial> {
    if !actor.roles.contains(&Role::Reprint) {
        return Err(Denial::Role);
    }
    if !job.reprint_permitted
        || !matches!(job.outcome, Outcome::Captured | Outcome::PhysicalConfirmed)
    {
        return Err(Denial::ReprintUnavailable);
    }
    let reason = checked_reason(reason)?;
    let mut selected: BTreeMap<_, _> = requested.iter().map(|id| (*id, false)).collect();
    if selected.is_empty() || selected.len() != requested.len() {
        return Err(Denial::ReprintSelection);
    }
    let mut labels = Vec::with_capacity(selected.len());
    for label in job.labels {
        if let Some(found) = selected.get_mut(&label.instance_id) {
            if *found {
                return Err(Denial::ReprintSelection);
            }
            *found = true;
            labels.push(label);
        }
    }
    if labels.len() != selected.len() {
        return Err(Denial::ReprintSelection);
    }
    Ok(Reprint {
        original_job: job.job_id,
        revision: job.revision,
        labels,
        actor: actor.id,
        reason: reason.to_owned(),
    })
}
