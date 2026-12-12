use uuid::Uuid;

use crate::{
    Actor, Audit, Decision, Denial, Expected, Operation, Publication, Release, Role, checked_reason,
};

/// A retained publication from the same label's authoritative history.
pub struct RetainedRelease {
    pub publication: Publication,
    pub author: Uuid,
    pub withdrawn: bool,
}

/// The audit evidence for independently reviewing a rollback of one exact
/// publication from the stated current release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollbackReview {
    pub expected: Expected,
    pub target: Publication,
    pub reviewer: Uuid,
    pub reason: String,
}

impl RollbackReview {
    pub fn approve(
        release: &Release,
        expected: &Expected,
        target: &RetainedRelease,
        actor: Actor<'_>,
        reason: &str,
    ) -> Result<Self, Denial> {
        if expected != &release.expected() {
            return Err(Denial::Stale);
        }
        if !actor.roles.contains(&Role::Reviewer) {
            return Err(Denial::Role);
        }
        if actor.id == target.author {
            return Err(Denial::Actor);
        }
        check_target(release, target)?;
        Ok(Self {
            expected: expected.clone(),
            target: target.publication.clone(),
            reviewer: actor.id,
            reason: checked_reason(reason)?.to_owned(),
        })
    }

    pub fn publish(
        &self,
        release: &Release,
        target: &RetainedRelease,
        actor: Actor<'_>,
        reason: &str,
    ) -> Result<Decision, Denial> {
        if self.expected != release.expected() || self.target != target.publication {
            return Err(Denial::Stale);
        }
        if !actor.roles.contains(&Role::Publisher) {
            return Err(Denial::Role);
        }
        if actor.id == target.author || actor.id == self.reviewer {
            return Err(Denial::Actor);
        }
        check_target(release, target)?;
        let activation = release.generation.checked_add(1).ok_or(Denial::Stale)?;
        let revision = target.publication.revision.clone();
        let publication = Some(Publication {
            revision: revision.clone(),
            activation,
        });
        let mut next = release.clone();
        next.generation = activation;
        next.published = publication.clone();
        Ok(Decision {
            expected_generation: release.generation,
            next,
            audit: Audit {
                operation: Operation::RolledBack,
                actor: actor.id,
                reason: checked_reason(reason)?.to_owned(),
                revision,
                previous_publication: release.published.clone(),
                publication,
            },
        })
    }
}

fn check_target(release: &Release, target: &RetainedRelease) -> Result<(), Denial> {
    if target.withdrawn
        || target.publication.activation >= release.generation
        || release
            .published
            .as_ref()
            .is_some_and(|active| active.revision == target.publication.revision)
    {
        return Err(Denial::RollbackUnavailable);
    }
    Ok(())
}
