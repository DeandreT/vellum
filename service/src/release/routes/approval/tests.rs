use ir::Sha256Digest;
use release_policy::{Candidate, Publication, Revision, Role};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};

use super::*;

const ISSUED: OffsetDateTime = OffsetDateTime::UNIX_EPOCH;
const REASON: &str = "Checked the exact carton proof.";

struct Case {
    scope: LabelScope,
    reviewer: Uuid,
    release: Release,
    key: Ed25519KeyPair,
}

fn key() -> Ed25519KeyPair {
    let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap()
}

fn revision(number: u64) -> Revision {
    Revision {
        id: Uuid::new_v4(),
        number,
        package_sha256: Sha256Digest::of(&number.to_le_bytes()),
    }
}

impl Case {
    fn new() -> Self {
        Self {
            scope: LabelScope {
                tenant: Uuid::new_v4(),
                label: Uuid::new_v4(),
            },
            reviewer: Uuid::new_v4(),
            release: Release {
                generation: 7,
                candidate: Candidate {
                    revision: revision(2),
                    author: Uuid::new_v4(),
                    stage: Stage::InReview,
                },
                published: Some(Publication {
                    revision: revision(1),
                    activation: 4,
                }),
            },
            key: key(),
        }
    }

    fn approval(&self, id: Uuid, roles: &[Role]) -> Result<Decision, ApiError> {
        decide(
            &self.release,
            &self.release.expected(),
            Actor { id, roles },
            Transition::Approve,
            REASON,
            true,
        )
    }

    fn challenge(&self) -> Challenge {
        let mut challenge = Challenge {
            id: Uuid::new_v4(),
            key_id: Uuid::new_v4(),
            issued_at: ISSUED,
            expires_at: ISSUED + VALID_FOR,
            transcript: String::new(),
        };
        challenge.transcript = challenge
            .encode(self.scope, self.reviewer, &self.release.expected(), REASON)
            .unwrap();
        challenge
    }
}

pub(crate) fn openapi_samples(samples: &mut serde_json::Value) {
    use super::super::Change;
    use serde_json::{from_value, json};

    let case = Case::new();
    let challenge = case.challenge();
    let expected = ExpectedRef::from(&case.release.expected());
    let request = json!({"key_id": challenge.key_id, "expected": expected, "reason": REASON});
    let _: ChallengeRequest = from_value(request.clone()).unwrap();
    let signature = case.key.sign(challenge.transcript.as_bytes());
    let receipt = ChallengeReceipt {
        challenge_id: challenge.id,
        transcript: challenge.transcript,
        expires_at: challenge.expires_at,
    };
    samples["approvalChallenge"] = json!({"request": request, "201": receipt});
    let change = json!({
        "action": "approve", "expected": expected, "reason": REASON,
        "approval": {"challenge_id": receipt.challenge_id, "signature": hex::encode(signature.as_ref())}
    });
    let parsed: Change = from_value(change.clone()).unwrap();
    let proof = parsed.approval.unwrap();
    assert_eq!(proof.challenge_id, receipt.challenge_id);
    assert_eq!(
        decode_signature(&proof.signature).unwrap().as_slice(),
        signature.as_ref()
    );
    samples["transitionRelease"]["request:signed"] = change;
}

#[test]
fn required_approval_has_no_unsigned_or_role_only_path() {
    let case = Case::new();
    assert!(require_proof(false, false).is_ok());
    assert!(matches!(
        require_proof(true, false),
        Err(ApiError::SignedApprovalRequired)
    ));
    assert!(matches!(
        case.approval(
            case.release.candidate.author,
            &[Role::Author, Role::Reviewer]
        ),
        Err(ApiError::Forbidden)
    ));
    assert!(matches!(
        case.approval(case.reviewer, &[Role::Publisher]),
        Err(ApiError::Forbidden)
    ));
    assert!(matches!(
        decide(
            &case.release,
            &case.release.expected(),
            Actor {
                id: case.reviewer,
                roles: &[Role::Reviewer]
            },
            Transition::Reject,
            REASON,
            true,
        ),
        Err(ApiError::InvalidApproval)
    ));
    assert!(case.approval(case.reviewer, &[Role::Reviewer]).is_ok());
}

#[test]
fn signature_covers_the_actor_scope_exact_content_and_assent_bytes() {
    let case = Case::new();
    let challenge = case.challenge();
    let expected = case.release.expected();
    let signed = case.key.sign(challenge.transcript.as_bytes());
    let verify = |scope, subject, expected, reason, signed_at| {
        challenge.verify(
            Binding {
                scope,
                subject,
                expected,
                reason,
            },
            signed_at,
            case.key.public_key().as_ref(),
            signed.as_ref(),
        )
    };
    verify(case.scope, case.reviewer, &expected, REASON, ISSUED).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&challenge.transcript).unwrap();
    assert_eq!(parsed["meaning"], MEANING);
    assert_eq!(parsed["action"], "approve");
    assert_eq!(
        parsed["expected"]["candidate"]["package_sha256"],
        expected.candidate.package_sha256.as_str()
    );
    for wrong_scope in [
        LabelScope {
            tenant: Uuid::new_v4(),
            ..case.scope
        },
        LabelScope {
            label: Uuid::new_v4(),
            ..case.scope
        },
    ] {
        assert!(verify(wrong_scope, case.reviewer, &expected, REASON, ISSUED).is_err());
    }
    assert!(verify(case.scope, Uuid::new_v4(), &expected, REASON, ISSUED).is_err());
    assert!(
        verify(
            case.scope,
            case.reviewer,
            &expected,
            "Different reason",
            ISSUED
        )
        .is_err()
    );
    assert!(
        verify(
            case.scope,
            case.reviewer,
            &expected,
            REASON,
            challenge.expires_at
        )
        .is_err()
    );
    let mut edited = expected.clone();
    edited.candidate.package_sha256 = Sha256Digest::of(b"changed content");
    assert!(verify(case.scope, case.reviewer, &edited, REASON, ISSUED).is_err());

    let wrong_key = key();
    assert!(
        challenge
            .verify(
                Binding {
                    scope: case.scope,
                    subject: case.reviewer,
                    expected: &expected,
                    reason: REASON,
                },
                ISSUED,
                wrong_key.public_key().as_ref(),
                signed.as_ref()
            )
            .is_err()
    );
    let mut modified = challenge.transcript;
    modified.push('\n');
    assert!(
        UnparsedPublicKey::new(&ED25519, case.key.public_key().as_ref())
            .verify(modified.as_bytes(), signed.as_ref())
            .is_err()
    );
    assert_eq!(
        decode_signature(&hex::encode(signed.as_ref()))
            .unwrap()
            .as_slice(),
        signed.as_ref()
    );
    for invalid in ["FE".repeat(64), "ab".repeat(65), "x".repeat(128)] {
        assert!(decode_signature(&invalid).is_err());
    }
}

#[test]
fn exact_committed_approval_can_publish_but_cannot_be_inherited_or_replayed() {
    let case = Case::new();
    let challenge = case.challenge();
    let signed = case.key.sign(challenge.transcript.as_bytes());
    let evidence = Committed {
        challenge,
        reason: REASON.into(),
        public_key: case.key.public_key().as_ref().to_vec(),
        signature: signed.as_ref().to_vec(),
        signed_at: ISSUED,
    };
    let approved = case
        .approval(case.reviewer, &[Role::Reviewer])
        .unwrap()
        .next;
    evidence
        .verify(case.scope, &approved, case.reviewer)
        .unwrap();
    let publish = |release: &Release| {
        decide(
            release,
            &release.expected(),
            Actor {
                id: Uuid::new_v4(),
                roles: &[Role::Publisher],
            },
            Transition::Publish,
            "Publish the approved revision",
            false,
        )
    };
    // The old stage/role rule accepts this. The required service rule
    // additionally needs the exact committed signature.
    assert!(publish(&approved).is_ok());
    assert!(matches!(
        require_proof(true, false),
        Err(ApiError::SignedApprovalRequired)
    ));
    let replay = |release: &Release| {
        decide(
            release,
            &case.release.expected(),
            Actor {
                id: case.reviewer,
                roles: &[Role::Reviewer],
            },
            Transition::Approve,
            REASON,
            true,
        )
    };
    assert!(matches!(replay(&approved), Err(ApiError::StalePublication)));
    assert!(matches!(
        replay(&publish(&approved).unwrap().next),
        Err(ApiError::StalePublication)
    ));

    let withdrawn = decide(
        &approved,
        &approved.expected(),
        Actor {
            id: Uuid::new_v4(),
            roles: &[Role::Publisher],
        },
        Transition::Withdraw,
        "Withdraw the previously active revision",
        false,
    )
    .unwrap()
    .next;
    assert!(matches!(
        replay(&withdrawn),
        Err(ApiError::StalePublication)
    ));
    assert!(
        evidence
            .verify(case.scope, &withdrawn, case.reviewer)
            .is_err()
    );

    let superseded = approved
        .decide(
            &approved.expected(),
            Actor {
                id: approved.candidate.author,
                roles: &[Role::Author],
            },
            release_policy::Action::Revise(revision(3)),
            "Review the changed revision",
        )
        .unwrap()
        .next;
    assert!(matches!(
        replay(&superseded),
        Err(ApiError::StalePublication)
    ));
    assert!(
        evidence
            .verify(case.scope, &superseded, case.reviewer)
            .is_err()
    );
}
