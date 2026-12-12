//! Rules for a controlled label release. The service owns actor authentication,
//! tenant and label scoping, storage and audit. Apply a decision and its audit
//! together in the transaction that compares the expected generation.

mod diff;
mod reprint;
mod rollback;
mod schedule;

pub use diff::{Change, Inventory, PackageDiff, diff_packages};
pub use reprint::{HistoricalLabel, OriginalJob, Outcome, Reprint, authorize_reprint};
pub use rollback::{RetainedRelease, RollbackReview};
pub use schedule::{Schedule, ScheduledAction};

use ir::Sha256Digest;
use thiserror::Error;
use uuid::Uuid;

/// An exact immutable package and its ordering within the label library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    pub id: Uuid,
    pub package_sha256: Sha256Digest,
    pub number: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Draft,
    InReview,
    Rejected,
    Approved { reviewer: Uuid },
    Released { reviewer: Uuid, publisher: Uuid },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub revision: Revision,
    pub author: Uuid,
    pub stage: Stage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Publication {
    pub revision: Revision,
    /// Changes with every activation, including reactivation of the same bytes.
    pub activation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub generation: u64,
    pub candidate: Candidate,
    pub published: Option<Publication>,
}

/// Values the caller saw when preparing the controlled action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expected {
    pub generation: u64,
    pub candidate: Revision,
    pub published: Option<Publication>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Author,
    Reviewer,
    Publisher,
    Reprint,
}

/// The service maps the authenticated subject and scoped permissions to these roles.
pub struct Actor<'a> {
    pub id: Uuid,
    pub roles: &'a [Role],
}

pub enum Action {
    Revise(Revision),
    SubmitForReview,
    Approve,
    Reject,
    Publish,
    Withdraw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Revised,
    SubmittedForReview,
    Approved,
    Rejected,
    Published,
    Withdrawn,
    RolledBack,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Audit {
    pub operation: Operation,
    pub actor: Uuid,
    pub reason: String,
    pub revision: Revision,
    pub previous_publication: Option<Publication>,
    pub publication: Option<Publication>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub expected_generation: u64,
    pub next: Release,
    pub audit: Audit,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum Denial {
    #[error("The label changed. Open the current revision before continuing.")]
    Stale,
    #[error("Enter a reason of at most 1000 characters.")]
    Reason,
    #[error("This actor does not have the required role.")]
    Role,
    #[error("A distinct authorized actor is required.")]
    Actor,
    #[error("This action is unavailable at the current release stage.")]
    Stage,
    #[error("A newer immutable revision is required.")]
    Revision,
    #[error("This label has no current publication.")]
    Unpublished,
    #[error("The schedule must specify a future time.")]
    FutureTime,
    #[error("The scheduled time has not arrived.")]
    NotDue,
    #[error("This historical job is not eligible for reprint.")]
    ReprintUnavailable,
    #[error("Select distinct labels retained from the original job.")]
    ReprintSelection,
    #[error("This publication is not an eligible rollback target.")]
    RollbackUnavailable,
}

fn checked_reason(reason: &str) -> Result<&str, Denial> {
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().take(1001).count() > 1000 {
        return Err(Denial::Reason);
    }
    Ok(reason)
}

impl Release {
    pub fn expected(&self) -> Expected {
        Expected {
            generation: self.generation,
            candidate: self.candidate.revision.clone(),
            published: self.published.clone(),
        }
    }

    pub fn decide(
        &self,
        expected: &Expected,
        actor: Actor<'_>,
        action: Action,
        reason: &str,
    ) -> Result<Decision, Denial> {
        if expected != &self.expected() {
            return Err(Denial::Stale);
        }
        let reason = checked_reason(reason)?;
        let role = match action {
            Action::Revise(_) | Action::SubmitForReview => Role::Author,
            Action::Approve | Action::Reject => Role::Reviewer,
            Action::Publish | Action::Withdraw => Role::Publisher,
        };
        if !actor.roles.contains(&role) {
            return Err(Denial::Role);
        }
        let mut next = self.clone();
        next.generation = self.generation.checked_add(1).ok_or(Denial::Stale)?;
        let candidate = &mut next.candidate;
        let (operation, revision) = match action {
            Action::Revise(revision) => {
                if actor.id != candidate.author {
                    return Err(Denial::Actor);
                }
                if revision.number <= candidate.revision.number
                    || revision.id == candidate.revision.id
                    || revision.package_sha256 == candidate.revision.package_sha256
                {
                    return Err(Denial::Revision);
                }
                candidate.revision = revision;
                candidate.stage = Stage::Draft;
                (Operation::Revised, candidate.revision.clone())
            }
            Action::SubmitForReview => {
                if actor.id != candidate.author {
                    return Err(Denial::Actor);
                }
                if candidate.stage != Stage::Draft {
                    return Err(Denial::Stage);
                }
                candidate.stage = Stage::InReview;
                (Operation::SubmittedForReview, candidate.revision.clone())
            }
            Action::Approve | Action::Reject => {
                if actor.id == candidate.author {
                    return Err(Denial::Actor);
                }
                if candidate.stage != Stage::InReview {
                    return Err(Denial::Stage);
                }
                let operation = if matches!(action, Action::Approve) {
                    candidate.stage = Stage::Approved { reviewer: actor.id };
                    Operation::Approved
                } else {
                    candidate.stage = Stage::Rejected;
                    Operation::Rejected
                };
                (operation, candidate.revision.clone())
            }
            Action::Publish => {
                let Stage::Approved { reviewer } = candidate.stage else {
                    return Err(Denial::Stage);
                };
                if actor.id == candidate.author || actor.id == reviewer {
                    return Err(Denial::Actor);
                }
                if next
                    .published
                    .as_ref()
                    .is_some_and(|active| candidate.revision.number <= active.revision.number)
                {
                    return Err(Denial::Revision);
                }
                candidate.stage = Stage::Released {
                    reviewer,
                    publisher: actor.id,
                };
                next.published = Some(Publication {
                    revision: candidate.revision.clone(),
                    activation: next.generation,
                });
                (Operation::Published, candidate.revision.clone())
            }
            Action::Withdraw => {
                let revision = next.published.take().ok_or(Denial::Unpublished)?;
                (Operation::Withdrawn, revision.revision)
            }
        };
        let audit = Audit {
            operation,
            actor: actor.id,
            reason: reason.to_owned(),
            revision,
            previous_publication: self.published.clone(),
            publication: next.published.clone(),
        };
        Ok(Decision {
            expected_generation: self.generation,
            next,
            audit,
        })
    }

    /// Compare a completed proof to the current publication in the transaction
    /// committing new work. The service resolves an authorized, exact replay
    /// of an accepted job first; replay returns the original job without
    /// applying this rule or creating another job against withdrawn output.
    pub fn check_print(&self, proof: &Publication) -> Result<&Revision, Denial> {
        let active = self.published.as_ref().ok_or(Denial::Unpublished)?;
        if active != proof {
            return Err(Denial::Stale);
        }
        Ok(&active.revision)
    }
}
