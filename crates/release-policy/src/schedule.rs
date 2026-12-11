use std::time::SystemTime;

use uuid::Uuid;

use crate::{Action, Actor, Decision, Denial, Expected, Release};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduledAction {
    Publish,
    Withdraw,
}

impl ScheduledAction {
    fn action(self) -> Action {
        match self {
            Self::Publish => Action::Publish,
            Self::Withdraw => Action::Withdraw,
        }
    }
}

/// Persist this intent with the actor and reason that authorized it. Only an
/// execution decision may update the publication pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub at: SystemTime,
    pub actor: Uuid,
    pub action: ScheduledAction,
    pub expected: Expected,
    pub reason: String,
}

impl Schedule {
    pub fn create(
        release: &Release,
        expected: &Expected,
        actor: Actor<'_>,
        action: ScheduledAction,
        reason: &str,
        now: SystemTime,
        at: SystemTime,
    ) -> Result<Self, Denial> {
        if at <= now {
            return Err(Denial::FutureTime);
        }
        let decision = release.decide(expected, actor, action.action(), reason)?;
        Ok(Self {
            at,
            actor: decision.audit.actor,
            action,
            expected: expected.clone(),
            reason: decision.audit.reason,
        })
    }

    /// Read the scheduler clock and the scheduled actor's current grant on
    /// the service. A revoked grant or intervening edit cancels this intent.
    pub fn due(
        &self,
        release: &Release,
        actor: Actor<'_>,
        now: SystemTime,
    ) -> Result<Decision, Denial> {
        if now < self.at {
            return Err(Denial::NotDue);
        }
        if actor.id != self.actor {
            return Err(Denial::Actor);
        }
        let expected = match self.action {
            ScheduledAction::Publish => self.expected.clone(),
            ScheduledAction::Withdraw if self.expected.published == release.published => {
                // A draft edit must not postpone an exact publication's withdrawal.
                release.expected()
            }
            ScheduledAction::Withdraw => return Err(Denial::Stale),
        };
        release.decide(&expected, actor, self.action.action(), &self.reason)
    }
}
