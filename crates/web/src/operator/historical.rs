use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::carton::JobState;

#[derive(Clone, Copy)]
pub struct JobRoute {
    tenant: Uuid,
    pub job: Uuid,
}

impl JobRoute {
    pub fn from_query(tenant: Option<String>, job: Option<String>) -> Result<Self, &'static str> {
        let valid = |value: Option<String>| {
            value
                .and_then(|value| value.parse::<Uuid>().ok())
                .filter(|value| !value.is_nil())
        };
        Ok(Self {
            tenant: valid(tenant).ok_or("Open a job with a valid tenant ID.")?,
            job: valid(job).ok_or("Open a job with a valid job ID.")?,
        })
    }

    pub fn path(self, job: Uuid) -> String {
        format!("/v1/tenants/{}/jobs/{job}", self.tenant)
    }
}

#[derive(Deserialize)]
pub struct Job {
    pub job_id: Uuid,
    pub original_job_id: Option<Uuid>,
    pub revision_id: Uuid,
    pub site_id: Uuid,
    pub printer_id: String,
    pub state: JobState,
    pub attempt_id: Option<Uuid>,
    pub agent_outcome: Option<AgentOutcome>,
    pub disposition: Option<Finding>,
    can_record_disposition: bool,
    reprint_eligible: bool,
    can_reprint: bool,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentOutcome {
    Captured,
    Accepted,
    Uncertain,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Conclusion {
    Unresolved,
    ConfirmedOutput,
    ConfirmedNoOutput,
}

impl Conclusion {
    pub fn description(self) -> &'static str {
        match self {
            Self::Unresolved => "Unresolved — keep held",
            Self::ConfirmedOutput => "Output confirmed",
            Self::ConfirmedNoOutput => "Confirmed no output",
        }
    }
}

#[derive(Deserialize)]
pub struct Finding {
    pub id: Uuid,
    pub actor_id: Uuid,
    pub recorded_at: String,
    pub finding: Conclusion,
    pub evidence_ref: String,
}

#[derive(Clone, Serialize)]
pub struct FindingRequest {
    site_id: Uuid,
    finding: Conclusion,
    evidence_ref: String,
    previous_disposition_id: Option<Uuid>,
}

#[derive(Clone)]
pub struct RecordFinding {
    pub path: String,
    pub key: Uuid,
    pub body: FindingRequest,
}

impl Job {
    fn conclusion(&self) -> Option<Conclusion> {
        self.disposition.as_ref().map(|record| record.finding)
    }

    pub fn recordable_attempt(&self) -> Option<Uuid> {
        self.attempt_id.filter(|id| {
            !id.is_nil()
                && self.original_job_id.is_none()
                && self.can_record_disposition
                && self.state == JobState::Uncertain
                && self.agent_outcome == Some(AgentOutcome::Uncertain)
                && matches!(self.conclusion(), None | Some(Conclusion::Unresolved))
        })
    }

    pub fn record(
        &self,
        route: JobRoute,
        finding: Conclusion,
        evidence: &str,
        key: Uuid,
    ) -> Result<RecordFinding, &'static str> {
        let attempt = self
            .recordable_attempt()
            .filter(|_| route.job == self.job_id)
            .ok_or("Refresh the original attempt before recording a finding.")?;
        if evidence.trim().is_empty()
            || evidence.chars().count() > 500
            || evidence.chars().any(char::is_control)
        {
            return Err("Enter a single-line evidence reference of 1–500 characters.");
        }
        Ok(RecordFinding {
            path: format!(
                "{}/attempts/{attempt}/dispositions",
                route.path(self.job_id)
            ),
            key,
            body: FindingRequest {
                site_id: self.site_id,
                finding,
                evidence_ref: evidence.to_owned(),
                previous_disposition_id: self.disposition.as_ref().map(|record| record.id),
            },
        })
    }

    pub fn allows_selection(&self) -> bool {
        self.original_job_id.is_none() && self.reprint_eligible && self.can_reprint
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Instance {
    pub instance_id: Uuid,
    pub record_id: String,
    pub serial: String,
    pub copy_number: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Selection {
    instance_ids: Vec<Uuid>,
    reason: String,
}

#[derive(Clone, Debug)]
pub struct Attempt {
    pub key: Uuid,
    pub request: Selection,
    pub replacement_job: Option<Uuid>,
    selected: Vec<Instance>,
}

impl Attempt {
    pub fn new(
        original: &Job,
        instances: &[Instance],
        selected: &BTreeSet<Uuid>,
        reason: &str,
        key: Uuid,
    ) -> Result<Self, &'static str> {
        if !original.allows_selection() {
            return Err("This job is not available for historical reprint.");
        }
        let reason = reason.trim();
        if reason.is_empty() || reason.chars().take(1001).count() > 1000 {
            return Err("Enter a reason of at most 1000 characters.");
        }
        let mut remaining = selected.clone();
        let mut labels = Vec::with_capacity(selected.len());
        for instance in instances {
            if selected.contains(&instance.instance_id) {
                if !remaining.remove(&instance.instance_id) {
                    return Err("The service returned a duplicate instance ID.");
                }
                labels.push(instance.clone());
            }
        }
        if labels.is_empty() || !remaining.is_empty() {
            return Err("Select retained labels from this job.");
        }
        Ok(Self {
            key,
            request: Selection {
                instance_ids: labels.iter().map(|label| label.instance_id).collect(),
                reason: reason.to_owned(),
            },
            replacement_job: None,
            selected: labels,
        })
    }

    pub fn verify(
        &self,
        original: &Job,
        replacement: &Job,
        instances: &[Instance],
    ) -> Result<(), &'static str> {
        if self.replacement_job != Some(replacement.job_id)
            || replacement.job_id == original.job_id
            || replacement.original_job_id != Some(original.job_id)
            || replacement.revision_id != original.revision_id
            || replacement.site_id != original.site_id
            || replacement.printer_id != original.printer_id
            || self.selected.as_slice() != instances
        {
            return Err("The service receipt does not match the selected historical labels.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const TENANT: Uuid = Uuid::from_u128(1);
    const ORIGINAL: Uuid = Uuid::from_u128(2);
    const REPRINT: Uuid = Uuid::from_u128(3);
    const REVISION: Uuid = Uuid::from_u128(4);
    const SITE: Uuid = Uuid::from_u128(5);
    const KEY: Uuid = Uuid::from_u128(8);

    fn job(id: Uuid, original: Option<Uuid>, state: &str) -> Job {
        serde_json::from_value(json!({
            "job_id": id, "original_job_id": original, "state": state, "revision_id":REVISION,
            "site_id": SITE, "printer_id": "carton-capture",
            "attempt_id": Uuid::from_u128(9),
            "agent_outcome": match state { "captured" | "accepted" | "uncertain" => Some(state), _ => None },
            "disposition":null, "can_record_disposition":state=="uncertain",
            "reprint_eligible":state=="captured", "can_reprint":state=="captured",
        }))
        .unwrap()
    }

    #[test]
    fn uncertain_finding_is_bound_to_original_attempt_and_expected_record() {
        let route = JobRoute {
            tenant: TENANT,
            job: ORIGINAL,
        };
        let mut original = job(ORIGINAL, None, "uncertain");
        let request =
            |job: &Job, evidence: &str| job.record(route, Conclusion::Unresolved, evidence, KEY);
        let first = request(&original, "inspection-7").unwrap();
        assert_eq!(first.key, KEY);
        assert_eq!(
            first.path,
            format!(
                "/v1/tenants/{TENANT}/jobs/{ORIGINAL}/attempts/{}/dispositions",
                Uuid::from_u128(9)
            )
        );
        assert_eq!(
            serde_json::to_value(first.body).unwrap(),
            json!({
                "site_id":SITE,"finding":"unresolved","evidence_ref":"inspection-7","previous_disposition_id":null
            })
        );
        for bad in ["  ", "check\nagain", &"文".repeat(501)] {
            assert!(request(&original, bad).is_err());
        }
        assert!(request(&original, &"文".repeat(500)).is_ok());
        let prior = Uuid::from_u128(11);
        original.disposition = Some(
            serde_json::from_value(json!({
                "id":prior,"actor_id":Uuid::from_u128(12),"recorded_at":"2026-12-11T19:00:00Z",
                "finding":"unresolved","evidence_ref":"inspection-7"
            }))
            .unwrap(),
        );
        let displayed = original.disposition.as_ref().unwrap();
        assert_eq!(displayed.actor_id, Uuid::from_u128(12));
        assert_eq!(displayed.recorded_at, "2026-12-11T19:00:00Z");
        assert_eq!(displayed.evidence_ref, "inspection-7");
        assert_eq!(displayed.finding.description(), "Unresolved — keep held");
        let next = original
            .record(
                route,
                Conclusion::ConfirmedOutput,
                "audit-8",
                Uuid::from_u128(13),
            )
            .unwrap();
        assert_eq!(
            serde_json::to_value(next.body).unwrap(),
            json!({
                "site_id":SITE,"finding":"confirmed_output","evidence_ref":"audit-8","previous_disposition_id":prior
            })
        );
        assert!(!original.allows_selection());
        for conclusion in [
            Conclusion::Unresolved,
            Conclusion::ConfirmedNoOutput,
            Conclusion::ConfirmedOutput,
        ] {
            original.disposition.as_mut().unwrap().finding = conclusion;
            assert_eq!(
                original.recordable_attempt().is_some(),
                conclusion == Conclusion::Unresolved
            );
            assert!(!original.allows_selection());
        }
        original.reprint_eligible = true;
        original.can_reprint = true;
        assert!(original.allows_selection());
        original.can_reprint = false;
        assert!(!original.allows_selection());
        original.can_reprint = true;
        original.reprint_eligible = false;
        assert!(!original.allows_selection());
    }

    #[test]
    fn authority_and_uncertain_original_are_both_required() {
        for state in ["held", "accepted", "pending", "captured"] {
            let mut original = job(ORIGINAL, None, state);
            original.can_record_disposition = true;
            assert!(original.recordable_attempt().is_none());
        }
        let mut original = job(ORIGINAL, None, "uncertain");
        original.can_record_disposition = false;
        assert!(original.recordable_attempt().is_none());
        original.can_record_disposition = true;
        original.agent_outcome = None;
        assert!(original.recordable_attempt().is_none());
        assert!(
            job(REPRINT, Some(ORIGINAL), "uncertain")
                .recordable_attempt()
                .is_none()
        );
    }

    #[test]
    fn reprint_verifies_the_exact_selected_copies_in_retained_order() {
        let route =
            JobRoute::from_query(Some(TENANT.to_string()), Some(ORIGINAL.to_string())).unwrap();
        assert_eq!(route.job, ORIGINAL);
        assert_eq!(
            route.path(ORIGINAL),
            format!("/v1/tenants/{TENANT}/jobs/{ORIGINAL}")
        );
        let older = Uuid::from_u128(7);
        let newer = Uuid::from_u128(6);
        let instances: Vec<Instance> = serde_json::from_value(json!([
            {"instance_id":older,"record_id":"SO-482613","serial":"000123456789012343","copy_number":1},
            {"instance_id":newer,"record_id":"SO-482613","serial":"000123456789012343","copy_number":2},
        ]))
        .unwrap();
        let original = job(ORIGINAL, None, "captured");
        let mut attempt = Attempt::new(
            &original,
            &instances,
            &BTreeSet::from([newer, older]),
            "  Damaged label  ",
            KEY,
        )
        .unwrap();
        assert_eq!(attempt.key, KEY);
        assert_eq!(
            serde_json::to_value(&attempt.request).unwrap(),
            json!({"instance_ids":[older,newer],"reason":"Damaged label"})
        );
        attempt.replacement_job = Some(REPRINT);
        let mut replacement = job(REPRINT, Some(ORIGINAL), "pending");
        assert!(attempt.verify(&original, &replacement, &instances).is_ok());
        assert!(
            attempt
                .verify(&original, &replacement, &instances[..1])
                .is_err()
        );
        replacement.revision_id = Uuid::from_u128(99);
        assert!(attempt.verify(&original, &replacement, &instances).is_err());
    }

    #[test]
    fn ambiguous_handoff_and_reprint_of_reprint_are_read_only() {
        let ids = BTreeSet::from([Uuid::from_u128(7)]);
        let instance = Instance {
            instance_id: *ids.first().unwrap(),
            record_id: "SO-482613".into(),
            serial: "000123456789012343".into(),
            copy_number: 1,
        };
        for state in ["held", "uncertain", "accepted"] {
            assert!(
                Attempt::new(
                    &job(ORIGINAL, None, state),
                    std::slice::from_ref(&instance),
                    &ids,
                    "Damage",
                    KEY,
                )
                .is_err()
            );
        }
        assert!(
            Attempt::new(
                &job(REPRINT, Some(ORIGINAL), "captured"),
                &[instance],
                &ids,
                "Damage",
                KEY,
            )
            .is_err()
        );
    }
}
