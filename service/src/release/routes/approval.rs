use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use release_policy::{Actor, Decision, Expected, Operation, Release, Stage};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::{ExpectedRef, Transition, actor, db_number, denial, load};
use crate::api::{ApiError, App};

#[cfg(test)]
pub(super) mod tests;

const DOMAIN: &str = "vellum.release-approval.v1";
const MEANING: &str = "I independently reviewed this exact revision and approve it for release.";
const VALID_FOR: Duration = Duration::minutes(5);

#[derive(Clone, Copy)]
pub(super) struct LabelScope {
    pub tenant: Uuid,
    pub label: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proof {
    challenge_id: Uuid,
    signature: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChallengeRequest {
    key_id: Uuid,
    expected: ExpectedRef,
    reason: String,
}

#[derive(Serialize)]
pub(super) struct ChallengeReceipt {
    challenge_id: Uuid,
    transcript: String,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
}

#[derive(sqlx::FromRow)]
struct Challenge {
    id: Uuid,
    key_id: Uuid,
    issued_at: OffsetDateTime,
    expires_at: OffsetDateTime,
    transcript: String,
}

#[derive(Serialize)]
struct Transcript<'a> {
    domain: &'static str,
    meaning: &'static str,
    tenant_id: Uuid,
    label_id: Uuid,
    reviewer_id: Uuid,
    key_id: Uuid,
    expected: ExpectedRef,
    action: &'static str,
    reason: &'a str,
    #[serde(with = "time::serde::rfc3339")]
    issued_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
    challenge_id: Uuid,
}

impl Challenge {
    fn encode(
        &self,
        scope: LabelScope,
        subject: Uuid,
        expected: &Expected,
        reason: &str,
    ) -> Result<String, ApiError> {
        serde_json::to_string(&Transcript {
            domain: DOMAIN,
            meaning: MEANING,
            tenant_id: scope.tenant,
            label_id: scope.label,
            reviewer_id: subject,
            key_id: self.key_id,
            expected: expected.into(),
            action: "approve",
            reason,
            issued_at: self.issued_at,
            expires_at: self.expires_at,
            challenge_id: self.id,
        })
        .map_err(|_| ApiError::Unavailable)
    }

    fn verify(
        &self,
        binding: Binding<'_>,
        signed_at: OffsetDateTime,
        public_key: &[u8],
        signature: &[u8],
    ) -> Result<(), ApiError> {
        if !(self.issued_at..self.expires_at).contains(&signed_at)
            || self.transcript
                != self.encode(
                    binding.scope,
                    binding.subject,
                    binding.expected,
                    binding.reason,
                )?
        {
            return Err(ApiError::InvalidApproval);
        }
        UnparsedPublicKey::new(&ED25519, public_key)
            .verify(self.transcript.as_bytes(), signature)
            .map_err(|_| ApiError::InvalidApproval)
    }
}

struct Binding<'a> {
    scope: LabelScope,
    subject: Uuid,
    expected: &'a Expected,
    reason: &'a str,
}

pub(super) fn decide(
    release: &Release,
    expected: &Expected,
    actor: Actor<'_>,
    action: Transition,
    reason: &str,
    has_proof: bool,
) -> Result<Decision, ApiError> {
    let decision = release
        .decide(expected, actor, action.action(), reason)
        .map_err(denial)?;
    if has_proof && decision.audit.operation != Operation::Approved {
        return Err(ApiError::InvalidApproval);
    }
    Ok(decision)
}

pub(super) async fn challenge(
    State(app): State<App>,
    Path((tenant, label)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<ChallengeRequest>,
) -> Result<(StatusCode, Json<ChallengeReceipt>), ApiError> {
    let mut tx = app.db.begin().await?;
    let (subject, roles) = actor(&app, &headers, &mut tx, tenant, label, true).await?;
    let current = load(&mut tx, tenant, label)
        .await?
        .ok_or(ApiError::StalePublication)?;
    let expected = request.expected.into();
    let decision = decide(
        &current,
        &expected,
        Actor {
            id: subject,
            roles: &roles,
        },
        Transition::Approve,
        &request.reason,
        false,
    )?;
    let scope = LabelScope { tenant, label };
    if active_key(&mut tx, scope, request.key_id, subject)
        .await?
        .is_none()
    {
        return Err(ApiError::Forbidden);
    }
    let issued_at = clock(&mut tx).await?;
    let mut challenge = Challenge {
        id: Uuid::new_v4(),
        key_id: request.key_id,
        issued_at,
        expires_at: issued_at + VALID_FOR,
        transcript: String::new(),
    };
    challenge.transcript = challenge.encode(scope, subject, &expected, &decision.audit.reason)?;
    sqlx::query(
        "INSERT INTO release_approval_challenges
           (id, tenant_id, label_id, subject, key_id, issued_at, expires_at, transcript)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(challenge.id)
    .bind(tenant)
    .bind(label)
    .bind(subject)
    .bind(challenge.key_id)
    .bind(challenge.issued_at)
    .bind(challenge.expires_at)
    .bind(&challenge.transcript)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(ChallengeReceipt {
            challenge_id: challenge.id,
            transcript: challenge.transcript,
            expires_at: challenge.expires_at,
        }),
    ))
}

async fn clock(db: &mut PgConnection) -> Result<OffsetDateTime, sqlx::Error> {
    sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(db)
        .await
}

async fn active_key(
    db: &mut PgConnection,
    scope: LabelScope,
    key: Uuid,
    subject: Uuid,
) -> Result<Option<Vec<u8>>, sqlx::Error> {
    // The governance trigger takes the same lock exclusively before revoking.
    sqlx::query("SELECT pg_advisory_xact_lock_shared(release_approval_key_lock($1, $2))")
        .bind(scope.tenant)
        .bind(key)
        .execute(&mut *db)
        .await?;
    sqlx::query_scalar(
        "SELECT public_key FROM release_approval_keys
         WHERE tenant_id = $1 AND id = $2 AND subject = $3 AND revoked_at IS NULL",
    )
    .bind(scope.tenant)
    .bind(key)
    .bind(subject)
    .fetch_optional(db)
    .await
}

async fn required(db: &mut PgConnection, scope: LabelScope) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT require_signed_approval FROM release_labels WHERE tenant_id = $1 AND id = $2",
    )
    .bind(scope.tenant)
    .bind(scope.label)
    .fetch_one(db)
    .await
}

fn decode_signature(value: &str) -> Result<[u8; 64], ApiError> {
    let mut signature = [0; 64];
    if value.len() != signature.len() * 2 || value.bytes().any(|b| b.is_ascii_uppercase()) {
        return Err(ApiError::InvalidApproval);
    }
    hex::decode_to_slice(value, &mut signature).map_err(|_| ApiError::InvalidApproval)?;
    Ok(signature)
}

fn require_proof(required: bool, supplied: bool) -> Result<(), ApiError> {
    if required && !supplied {
        return Err(ApiError::SignedApprovalRequired);
    }
    Ok(())
}

pub(super) struct Signature {
    challenge_id: Uuid,
    signature: [u8; 64],
    signed_at: OffsetDateTime,
}

impl Signature {
    pub(super) async fn retain(
        self,
        db: &mut PgConnection,
        scope: LabelScope,
        generation: u64,
    ) -> Result<(), ApiError> {
        let result = sqlx::query(
            "INSERT INTO release_approval_signatures
               (tenant_id, label_id, approval_generation, challenge_id, signature, signed_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (challenge_id) DO NOTHING",
        )
        .bind(scope.tenant)
        .bind(scope.label)
        .bind(db_number(generation)?)
        .bind(self.challenge_id)
        .bind(&self.signature[..])
        .bind(self.signed_at)
        .execute(db)
        .await?;
        if result.rows_affected() != 1 {
            return Err(ApiError::InvalidApproval);
        }
        Ok(())
    }
}

pub(super) async fn authorize(
    db: &mut PgConnection,
    scope: LabelScope,
    current: &Release,
    decision: &Decision,
    proof: Option<Proof>,
) -> Result<Option<Signature>, ApiError> {
    let Some(proof) = proof else {
        require_proof(required(db, scope).await?, false)?;
        return Ok(None);
    };
    let signature = decode_signature(&proof.signature)?;
    let challenge: Challenge = sqlx::query_as(
        "SELECT id, key_id, issued_at, expires_at, transcript
         FROM release_approval_challenges c
         WHERE id = $1 AND tenant_id = $2 AND label_id = $3 AND subject = $4
           AND NOT EXISTS (SELECT FROM release_approval_signatures s WHERE s.challenge_id = c.id)",
    )
    .bind(proof.challenge_id)
    .bind(scope.tenant)
    .bind(scope.label)
    .bind(decision.audit.actor)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(ApiError::InvalidApproval)?;
    let key = active_key(db, scope, challenge.key_id, decision.audit.actor)
        .await?
        .ok_or(ApiError::InvalidApproval)?;
    let signed_at = clock(db).await?;
    challenge.verify(
        Binding {
            scope,
            subject: decision.audit.actor,
            expected: &current.expected(),
            reason: &decision.audit.reason,
        },
        signed_at,
        &key,
        &signature,
    )?;
    Ok(Some(Signature {
        challenge_id: challenge.id,
        signature,
        signed_at,
    }))
}

#[derive(sqlx::FromRow)]
struct Committed {
    #[sqlx(flatten)]
    challenge: Challenge,
    reason: String,
    public_key: Vec<u8>,
    signature: Vec<u8>,
    signed_at: OffsetDateTime,
}

impl Committed {
    fn verify(&self, scope: LabelScope, current: &Release, reviewer: Uuid) -> Result<(), ApiError> {
        let mut expected = current.expected();
        expected.generation = expected
            .generation
            .checked_sub(1)
            .ok_or(ApiError::InvalidApproval)?;
        self.challenge.verify(
            Binding {
                scope,
                subject: reviewer,
                expected: &expected,
                reason: &self.reason,
            },
            self.signed_at,
            &self.public_key,
            &self.signature,
        )
    }
}

pub(super) async fn require_publish(
    db: &mut PgConnection,
    scope: LabelScope,
    current: &Release,
) -> Result<(), ApiError> {
    if !required(db, scope).await? {
        return Ok(());
    }
    let Stage::Approved { reviewer } = current.candidate.stage else {
        return Err(ApiError::SignedApprovalRequired);
    };
    let evidence: Option<Committed> = sqlx::query_as(
        "SELECT c.id, c.key_id, c.issued_at, c.expires_at, c.transcript,
                e.reason, k.public_key, s.signature, s.signed_at
         FROM release_approval_signatures s
         JOIN release_events e ON (e.tenant_id, e.label_id, e.generation)
            = (s.tenant_id, s.label_id, s.approval_generation)
         JOIN release_approval_challenges c ON (c.tenant_id, c.label_id, c.id)
            = (s.tenant_id, s.label_id, s.challenge_id)
         JOIN release_approval_keys k ON (k.tenant_id, k.id, k.subject)
            = (c.tenant_id, c.key_id, c.subject)
         WHERE s.tenant_id = $1 AND s.label_id = $2 AND s.approval_generation = $3
           AND e.action = 'approved' AND e.revision_number = $4
           AND e.actor_id = $5 AND c.subject = $5",
    )
    .bind(scope.tenant)
    .bind(scope.label)
    .bind(db_number(current.generation)?)
    .bind(db_number(current.candidate.revision.number)?)
    .bind(reviewer)
    .fetch_optional(db)
    .await?;
    require_proof(
        true,
        evidence.is_some_and(|approval| approval.verify(scope, current, reviewer).is_ok()),
    )
}
