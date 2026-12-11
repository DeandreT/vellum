use std::time::{Duration, SystemTime};

use ir::{RevisionPackage, Sha256Digest, Template, Value, ValueType};
use release_policy::{
    Action, Actor, Candidate, Change, Decision, Denial, HistoricalLabel, Operation, OriginalJob,
    Outcome, Publication, Release, RetainedRelease, Revision, Role, RollbackReview, Schedule,
    ScheduledAction, Stage, authorize_reprint, diff_packages,
};
use uuid::Uuid;

const AUTHOR: Uuid = Uuid::from_u128(21);
const REVIEWER: Uuid = Uuid::from_u128(22);
const PUBLISHER: Uuid = Uuid::from_u128(23);
const OPERATOR: Uuid = Uuid::from_u128(24);

fn actor(id: Uuid, roles: &[Role]) -> Actor<'_> {
    Actor { id, roles }
}

fn revision(number: u64) -> Revision {
    let mut template =
        Template::from_json(include_bytes!("../../../examples/carton-4x6.vellum")).unwrap();
    if number > 1 {
        template.name = format!("Carton revision {number}");
    }
    let bytes = package_bytes(&template);
    Revision {
        id: Uuid::from_u128(u128::from(number)),
        package_sha256: Sha256Digest::of(&bytes),
        number,
    }
}

fn draft() -> Release {
    Release {
        generation: 0,
        candidate: Candidate {
            revision: revision(1),
            author: AUTHOR,
            stage: Stage::Draft,
        },
        published: None,
    }
}

fn proof(number: u64, activation: u64) -> Publication {
    Publication {
        revision: revision(number),
        activation,
    }
}

fn decide(state: &Release, actor: Actor<'_>, action: Action, reason: &str) -> Decision {
    state
        .decide(&state.expected(), actor, action, reason)
        .unwrap()
}

fn review(state: &Release) -> Release {
    decide(
        state,
        actor(AUTHOR, &[Role::Author]),
        Action::SubmitForReview,
        "Check the GS1-128 carton proof.",
    )
    .next
}

fn approve(reviewed: &Release) -> Decision {
    decide(
        reviewed,
        actor(REVIEWER, &[Role::Reviewer]),
        Action::Approve,
        "Decoded SSCC matches the synthetic order.",
    )
}

fn publish(approved: &Release) -> Decision {
    decide(
        approved,
        actor(PUBLISHER, &[Role::Publisher]),
        Action::Publish,
        "Approved on the single-copy capture route.",
    )
}

#[test]
fn three_independent_actors_release_the_exact_carton_and_audit_why() {
    let draft = draft();
    assert_eq!(draft.check_print(&proof(1, 3)), Err(Denial::Unpublished));
    let reviewed = review(&draft);
    assert_eq!(
        reviewed.decide(
            &reviewed.expected(),
            actor(AUTHOR, &[Role::Author, Role::Reviewer]),
            Action::Approve,
            "Self review",
        ),
        Err(Denial::Actor),
    );
    let approved = approve(&reviewed);
    assert_eq!(approved.audit.operation, Operation::Approved);
    assert_eq!(approved.audit.actor, REVIEWER);
    assert_eq!(
        approved.audit.reason,
        "Decoded SSCC matches the synthetic order."
    );
    assert_eq!(approved.audit.revision, draft.candidate.revision);
    assert_eq!(approved.next.published, None);
    assert_eq!(
        approved.next.decide(
            &approved.next.expected(),
            actor(REVIEWER, &[Role::Reviewer, Role::Publisher]),
            Action::Publish,
            "Review and publish",
        ),
        Err(Denial::Actor),
    );
    assert_eq!(
        approved.next.decide(
            &approved.next.expected(),
            actor(OPERATOR, &[]),
            Action::Publish,
            "Operator tried to change the publication",
        ),
        Err(Denial::Role),
    );
    let released = publish(&approved.next);
    assert_eq!(released.expected_generation, approved.next.generation);
    assert_eq!(released.audit.operation, Operation::Published);
    assert_eq!(released.audit.actor, PUBLISHER);
    assert_eq!(released.audit.previous_publication, None);
    let active = proof(1, released.next.generation);
    assert_eq!(released.audit.publication.as_ref(), Some(&active));
    assert_eq!(released.next.check_print(&active), Ok(&revision(1)));
}

#[test]
fn rejected_and_edited_work_cannot_reuse_stale_review() {
    let reviewing = review(&draft());
    let rejection = decide(
        &reviewing,
        actor(REVIEWER, &[Role::Reviewer]),
        Action::Reject,
        "Update the handling text.",
    );
    assert_eq!(rejection.next.candidate.stage, Stage::Rejected);
    assert_eq!(rejection.audit.revision, revision(1));
    assert_eq!(
        rejection.next.decide(
            &reviewing.expected(),
            actor(REVIEWER, &[Role::Reviewer]),
            Action::Approve,
            "An old reviewer window disagreed.",
        ),
        Err(Denial::Stale),
    );
    let approved = approve(&reviewing);
    let revision = decide(
        &approved.next,
        actor(AUTHOR, &[Role::Author]),
        Action::Revise(revision(2)),
        "Revise handling wording after review.",
    );
    assert_eq!(revision.next.candidate.stage, Stage::Draft);
    assert_eq!(
        revision.next.decide(
            &approved.next.expected(),
            actor(PUBLISHER, &[Role::Publisher]),
            Action::Publish,
            "Attempting to publish the previous proof.",
        ),
        Err(Denial::Stale),
    );
    assert_eq!(
        revision.next.decide(
            &revision.next.expected(),
            actor(PUBLISHER, &[Role::Publisher]),
            Action::Publish,
            "Attempting to publish the updated draft.",
        ),
        Err(Denial::Stage),
    );
}

#[test]
fn replacing_and_withdrawing_a_publication_denies_stale_print_proofs() {
    let old = publish(&approve(&review(&draft())).next).next;
    let first_proof = old.published.as_ref().unwrap();
    let edited = decide(
        &old,
        actor(AUTHOR, &[Role::Author]),
        Action::Revise(revision(2)),
        "Prepare new carton revision.",
    );
    assert_eq!(edited.next.check_print(first_proof), Ok(&revision(1)));
    let newer = publish(&approve(&review(&edited.next)).next);
    let second_proof = newer.next.published.as_ref().unwrap();
    assert_eq!(newer.audit.previous_publication.as_ref(), Some(first_proof));
    assert_eq!(newer.next.check_print(first_proof), Err(Denial::Stale));
    assert_eq!(newer.next.check_print(second_proof), Ok(&revision(2)));
    assert_eq!(
        newer.next.decide(
            &old.expected(),
            actor(PUBLISHER, &[Role::Publisher]),
            Action::Withdraw,
            "Outdated withdrawal action",
        ),
        Err(Denial::Stale),
    );
    let withdrawn = decide(
        &newer.next,
        actor(PUBLISHER, &[Role::Publisher]),
        Action::Withdraw,
        "Remove the label pending stock investigation.",
    );
    assert_eq!(withdrawn.audit.operation, Operation::Withdrawn);
    assert_eq!(withdrawn.audit.revision, revision(2));
    assert_eq!(withdrawn.audit.publication, None);
    assert_eq!(
        withdrawn.next.check_print(second_proof),
        Err(Denial::Unpublished),
    );
}

#[test]
fn timed_publication_and_withdrawal_require_a_current_grant_and_snapshot() {
    let approved = approve(&review(&draft())).next;
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let noon = now + Duration::from_secs(60);
    let schedule = Schedule::create(
        &approved,
        &approved.expected(),
        actor(PUBLISHER, &[Role::Publisher]),
        ScheduledAction::Publish,
        "Publish at the beginning of the shift.",
        now,
        noon,
    )
    .unwrap();
    assert_eq!(approved.check_print(&proof(1, 3)), Err(Denial::Unpublished));
    assert_eq!(
        schedule.due(&approved, actor(PUBLISHER, &[Role::Publisher]), now),
        Err(Denial::NotDue),
    );
    assert_eq!(
        schedule.due(&approved, actor(PUBLISHER, &[]), noon),
        Err(Denial::Role),
    );
    let revised = decide(
        &approved,
        actor(AUTHOR, &[Role::Author]),
        Action::Revise(revision(2)),
        "Fix the published proof before the shift.",
    );
    assert_eq!(
        schedule.due(&revised.next, actor(PUBLISHER, &[Role::Publisher]), noon),
        Err(Denial::Stale),
    );
    let activated = schedule
        .due(&approved, actor(PUBLISHER, &[Role::Publisher]), noon)
        .unwrap();
    assert_eq!(activated.audit.revision, revision(1));
    assert_eq!(activated.audit.reason, schedule.reason);
    let end = noon + Duration::from_secs(3600);
    let withdrawal = Schedule::create(
        &activated.next,
        &activated.next.expected(),
        actor(PUBLISHER, &[Role::Publisher]),
        ScheduledAction::Withdraw,
        "Stop production after the shift.",
        noon,
        end,
    )
    .unwrap();
    let active = activated.next.published.as_ref().unwrap();
    assert_eq!(activated.next.check_print(active), Ok(&revision(1)));
    let next_draft = decide(
        &activated.next,
        actor(AUTHOR, &[Role::Author]),
        Action::Revise(revision(2)),
        "Prepare a new carton before cutoff.",
    );
    let withdrawn = withdrawal
        .due(&next_draft.next, actor(PUBLISHER, &[Role::Publisher]), end)
        .unwrap();
    assert_eq!(withdrawn.next.check_print(active), Err(Denial::Unpublished));
    assert_eq!(
        withdrawal.due(&withdrawn.next, actor(PUBLISHER, &[Role::Publisher]), end),
        Err(Denial::Stale),
    );
}

#[test]
fn rollback_reactivates_exact_bytes_with_a_new_publication_identity() {
    let old = publish(&approve(&review(&draft())).next).next;
    let edited = decide(
        &old,
        actor(AUTHOR, &[Role::Author]),
        Action::Revise(revision(2)),
        "Prepare new carton revision.",
    );
    let current = publish(&approve(&review(&edited.next)).next).next;
    let mut target = RetainedRelease {
        publication: old.published.unwrap(),
        author: AUTHOR,
        withdrawn: false,
    };
    let review = RollbackReview::approve(
        &current,
        &current.expected(),
        &target,
        actor(REVIEWER, &[Role::Reviewer]),
        "Verify the previous carton version is suitable for this stock.",
    )
    .unwrap();
    assert_eq!(
        review.publish(
            &current,
            &target,
            actor(REVIEWER, &[Role::Reviewer, Role::Publisher]),
            "Reviewer tried to publish their own rollback.",
        ),
        Err(Denial::Actor),
    );
    target.withdrawn = true;
    assert_eq!(
        review.publish(
            &current,
            &target,
            actor(PUBLISHER, &[Role::Publisher]),
            "Try to restore withdrawn labels.",
        ),
        Err(Denial::RollbackUnavailable),
    );
    target.withdrawn = false;
    let rolled_back = review
        .publish(
            &current,
            &target,
            actor(PUBLISHER, &[Role::Publisher]),
            "Restore the reviewed version.",
        )
        .unwrap();
    assert_eq!(rolled_back.audit.operation, Operation::RolledBack);
    assert_eq!(rolled_back.audit.revision, target.publication.revision);
    let new_proof = rolled_back.next.published.as_ref().unwrap();
    assert_eq!(rolled_back.next.check_print(new_proof), Ok(&revision(1)));
    assert_eq!(
        rolled_back.next.check_print(&target.publication),
        Err(Denial::Stale)
    );
    assert_eq!(
        rolled_back
            .next
            .check_print(current.published.as_ref().unwrap()),
        Err(Denial::Stale),
    );
}

#[test]
fn a_selective_reprint_preserves_original_revision_instances_and_serials() {
    let old = revision(1);
    let id = Uuid::from_u128(31);
    let label = HistoricalLabel {
        instance_id: Uuid::from_u128(32),
        serial: Some("000123456789012343".into()),
        payload_sha256: Sha256Digest::try_from(
            "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2".to_owned(),
        )
        .unwrap(),
    };
    let other = HistoricalLabel {
        instance_id: Uuid::from_u128(33),
        serial: Some("000123456789012350".into()),
        payload_sha256: Sha256Digest::of(b"synthetic second instance"),
    };
    let label_id = label.instance_id;
    let labels = [other, label];
    let original = || OriginalJob {
        job_id: id,
        revision: &old,
        outcome: Outcome::Captured,
        reprint_permitted: true,
        labels: &labels,
    };
    let permitted = || actor(OPERATOR, &[Role::Reprint]);
    let reason = "Replace a damaged carton label.";
    let reprint = authorize_reprint(original(), permitted(), &[label_id], reason).unwrap();
    assert_eq!(reprint.original_job, id);
    assert_eq!(reprint.revision, &old);
    assert_eq!(reprint.labels, vec![&labels[1]]);
    assert_eq!(
        reprint.labels[0].serial.as_deref(),
        Some("000123456789012343")
    );
    assert_eq!(reprint.labels[0].payload_sha256, labels[1].payload_sha256);
    assert_eq!(
        authorize_reprint(original(), permitted(), &[label_id, label_id], reason),
        Err(Denial::ReprintSelection),
    );
    assert_eq!(
        authorize_reprint(original(), permitted(), &[Uuid::from_u128(34)], reason),
        Err(Denial::ReprintSelection),
    );
    assert_eq!(
        authorize_reprint(original(), actor(OPERATOR, &[]), &[label_id], reason),
        Err(Denial::Role),
    );
    assert_eq!(
        authorize_reprint(
            OriginalJob {
                outcome: Outcome::Uncertain,
                ..original()
            },
            permitted(),
            &[label_id],
            reason,
        ),
        Err(Denial::ReprintUnavailable),
    );
    assert_eq!(
        authorize_reprint(
            OriginalJob {
                reprint_permitted: false,
                ..original()
            },
            permitted(),
            &[label_id],
            reason,
        ),
        Err(Denial::ReprintUnavailable),
    );
}

#[test]
fn carton_diff_distinguishes_layer_order_properties_and_binding_defaults() {
    let mut carton =
        Template::from_json(include_bytes!("../../../examples/carton-4x6.vellum")).unwrap();
    let before = package_bytes(&carton);
    let layer = carton.elements[0].id.clone();
    carton.elements[0].name = "Warehouse heading".into();
    carton.elements.swap(0, 1);
    carton.variables.get_mut("units").unwrap().default = Some(Value::Integer(30));
    let after = package_bytes(&carton);
    let diff = diff_packages(&before, &after).unwrap();
    assert_eq!(diff.before, revision(1).package_sha256);
    assert_ne!(diff.before, diff.after);
    assert_eq!(diff.layers, vec![Change::Updated(layer)]);
    assert_eq!(diff.variables, vec![Change::Updated("units".into())]);
    assert!(diff.layer_order_changed);
    assert!(!diff.name_changed);
    assert!(!diff.stock_changed);
}

fn package_bytes(template: &Template) -> Vec<u8> {
    serde_json::to_vec(&RevisionPackage::new(template).unwrap()).unwrap()
}

#[test]
fn diff_identifies_the_exact_envelope_bytes() {
    let carton =
        Template::from_json(include_bytes!("../../../examples/carton-4x6.vellum")).unwrap();
    let before = package_bytes(&carton);
    let mut after = before.clone();
    after.push(b'\n');
    let diff = diff_packages(&before, &after).unwrap();
    assert_eq!(diff.before, Sha256Digest::of(&before));
    assert_eq!(diff.after, Sha256Digest::of(&after));
    assert_ne!(diff.before, diff.after);
    assert!(diff.variables.is_empty());
    assert!(diff.layers.is_empty());
}

#[test]
fn diff_reports_the_sign_of_a_decimal_default() {
    let mut carton =
        Template::from_json(include_bytes!("../../../examples/carton-4x6.vellum")).unwrap();
    let units = carton.variables.get_mut("units").unwrap();
    units.kind = ValueType::Decimal;
    units.default = Some(Value::Decimal(0.0));
    let before = package_bytes(&carton);
    carton.variables.get_mut("units").unwrap().default = Some(Value::Decimal(-0.0));
    let after = package_bytes(&carton);
    let diff = diff_packages(&before, &after).unwrap();
    assert_eq!(diff.variables, vec![Change::Updated("units".into())]);
}
