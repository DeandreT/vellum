use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use ir::{RevisionPackage, Sha256Digest};
use release_policy::{
    Action, Actor, Audit, Candidate, Decision, Denial, Expected, Operation, Publication, Release,
    Revision, Role, Schedule, ScheduledAction, Stage,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json as DbJson};
use time::OffsetDateTime;
use uuid::Uuid;

use super::{controlled, load, publication_lock};
use crate::api::{ApiError, App, pin_revision, retain_revision};

mod approval;
mod package;

#[cfg(test)]
pub(super) fn openapi_samples(samples: &mut serde_json::Value, publication: &Publication) {
    use serde_json::{from_value, json};
    let expected = ExpectedRef {
        generation: 4,
        candidate: (&publication.revision).into(),
        published: Some(publication.into()),
    };
    let snapshot = Snapshot {
        generation: 4,
        candidate: Some(CandidateRef {
            revision: (&publication.revision).into(),
            stage: "released",
        }),
        published: Some(publication.into()),
        expected: Some(expected),
        allowed_actions: vec!["withdraw", "schedule_withdraw"],
    };
    let empty = Snapshot {
        generation: 0,
        candidate: None,
        published: None,
        expected: None,
        allowed_actions: vec!["create_candidate"],
    };
    samples["releaseSnapshot"] = json!({"200": empty, "200:published": snapshot});
    let candidate =
        json!({"package": samples["publishRevision"]["request"], "reason": "First carton"});
    let _: NewCandidate = from_value(candidate.clone()).unwrap();
    let draft = Snapshot {
        generation: 1,
        candidate: Some(CandidateRef {
            revision: (&publication.revision).into(),
            stage: "draft",
        }),
        published: None,
        expected: Some(ExpectedRef {
            generation: 1,
            candidate: (&publication.revision).into(),
            published: None,
        }),
        allowed_actions: vec!["create_candidate", "submit_for_review"],
    };
    samples["createCandidate"] = json!({"request": candidate, "201": draft});
    let mut change =
        json!({"expected": snapshot.expected, "action": "withdraw", "reason": "Replace stock"});
    let _: Change = from_value(change.clone()).unwrap();
    let mut withdrawn = serde_json::to_value(&snapshot).unwrap();
    withdrawn["generation"] = json!(5);
    withdrawn["expected"]["generation"] = json!(5);
    withdrawn["published"] = json!(null);
    withdrawn["expected"]["published"] = json!(null);
    withdrawn["allowed_actions"] = json!([]);
    samples["transitionRelease"] = json!({"request": change, "200": withdrawn});
    approval::tests::openapi_samples(samples);
    change["due_at"] = json!("2099-01-01T00:00:00Z");
    let _: TimedChange = from_value(change.clone()).unwrap();
    samples["scheduleRelease"] = json!({"request": change, "201": snapshot});
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .merge(super::lookup::routes())
        .route("/v1/tenants/{tenant}/labels/{label}/release", get(snapshot))
        .route(
            "/v1/tenants/{tenant}/labels/{label}/versions/{number}/package",
            get(package::download),
        )
        .route(
            "/v1/tenants/{tenant}/labels/{label}/candidates",
            post(candidate),
        )
        .route(
            "/v1/tenants/{tenant}/labels/{label}/transitions",
            post(transition).layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/v1/tenants/{tenant}/labels/{label}/approval-challenges",
            post(approval::challenge).layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/v1/tenants/{tenant}/labels/{label}/schedules",
            post(schedule),
        )
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RevisionRef {
    revision_id: Uuid,
    package_sha256: Sha256Digest,
    revision_number: u64,
}

impl From<&Revision> for RevisionRef {
    fn from(value: &Revision) -> Self {
        Self {
            revision_id: value.id,
            package_sha256: value.package_sha256.clone(),
            revision_number: value.number,
        }
    }
}

impl From<RevisionRef> for Revision {
    fn from(value: RevisionRef) -> Self {
        Self {
            id: value.revision_id,
            package_sha256: value.package_sha256,
            number: value.revision_number,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PublicationRef {
    revision_id: Uuid,
    package_sha256: Sha256Digest,
    revision_number: u64,
    activation: u64,
}

impl From<&Publication> for PublicationRef {
    fn from(value: &Publication) -> Self {
        Self {
            revision_id: value.revision.id,
            package_sha256: value.revision.package_sha256.clone(),
            revision_number: value.revision.number,
            activation: value.activation,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ExpectedRef {
    generation: u64,
    candidate: RevisionRef,
    published: Option<PublicationRef>,
}

impl From<ExpectedRef> for Expected {
    fn from(value: ExpectedRef) -> Self {
        Self {
            generation: value.generation,
            candidate: value.candidate.into(),
            published: value.published.map(|publication| Publication {
                revision: Revision {
                    id: publication.revision_id,
                    package_sha256: publication.package_sha256,
                    number: publication.revision_number,
                },
                activation: publication.activation,
            }),
        }
    }
}

impl From<&Expected> for ExpectedRef {
    fn from(value: &Expected) -> Self {
        Self {
            generation: value.generation,
            candidate: (&value.candidate).into(),
            published: value.published.as_ref().map(PublicationRef::from),
        }
    }
}

#[derive(Serialize)]
struct CandidateRef {
    #[serde(flatten)]
    revision: RevisionRef,
    stage: &'static str,
}

#[derive(Serialize)]
struct Snapshot {
    generation: u64,
    candidate: Option<CandidateRef>,
    published: Option<PublicationRef>,
    expected: Option<ExpectedRef>,
    allowed_actions: Vec<&'static str>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Transition {
    SubmitForReview,
    Approve,
    Reject,
    Publish,
    Withdraw,
}

impl Transition {
    const ALL: &[(Self, &str)] = &[
        (Self::SubmitForReview, "submit_for_review"),
        (Self::Approve, "approve"),
        (Self::Reject, "reject"),
        (Self::Publish, "publish"),
        (Self::Withdraw, "withdraw"),
    ];

    fn action(self) -> Action {
        match self {
            Self::SubmitForReview => Action::SubmitForReview,
            Self::Approve => Action::Approve,
            Self::Reject => Action::Reject,
            Self::Publish => Action::Publish,
            Self::Withdraw => Action::Withdraw,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewCandidate {
    package: RevisionPackage,
    expected: Option<ExpectedRef>,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    expected: ExpectedRef,
    action: Transition,
    reason: String,
    approval: Option<approval::Proof>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TimedChange {
    expected: ExpectedRef,
    action: TimedAction,
    reason: String,
    #[serde(with = "time::serde::rfc3339")]
    due_at: OffsetDateTime,
}

#[derive(Clone, Copy, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
enum TimedAction {
    Publish,
    Withdraw,
}

impl From<TimedAction> for ScheduledAction {
    fn from(value: TimedAction) -> Self {
        match value {
            TimedAction::Publish => Self::Publish,
            TimedAction::Withdraw => Self::Withdraw,
        }
    }
}

async fn stored_roles(
    tx: &mut PgConnection,
    tenant: Uuid,
    label: Uuid,
    subject: Uuid,
) -> Result<Vec<Role>, ApiError> {
    let roles = sqlx::query_scalar::<_, String>(
        "SELECT role FROM release_roles WHERE tenant_id = $1 AND label_id = $2 AND subject = $3",
    )
    .bind(tenant)
    .bind(label)
    .bind(subject)
    .fetch_all(tx)
    .await?;
    roles
        .iter()
        .map(|role| match role.as_str() {
            "author" => Ok(Role::Author),
            "reviewer" => Ok(Role::Reviewer),
            "publisher" => Ok(Role::Publisher),
            "reprint" => Ok(Role::Reprint),
            _ => Err(ApiError::Unavailable),
        })
        .collect()
}

// This establishes the delegated identity and lock only. The caller must still
// intersect scopes with grants and check the tenant's release policy.
pub(super) async fn locked_identity(
    app: &App,
    headers: &HeaderMap,
    tx: &mut PgConnection,
    tenant: Uuid,
    label: Uuid,
    for_change: bool,
) -> Result<(Uuid, Vec<Role>), ApiError> {
    let identity = app
        .auth
        .release_identity(headers)
        .await
        .ok_or(ApiError::Unauthorized)?;
    publication_lock(tx, tenant, label, for_change).await?;
    Ok(identity)
}

async fn actor(
    app: &App,
    headers: &HeaderMap,
    tx: &mut PgConnection,
    tenant: Uuid,
    label: Uuid,
    for_change: bool,
) -> Result<(Uuid, Vec<Role>), ApiError> {
    let (subject, scopes) = locked_identity(app, headers, tx, tenant, label, for_change).await?;
    let roles = scoped_roles(stored_roles(tx, tenant, label, subject).await?, &scopes);
    if roles.is_empty() || !controlled(tx, tenant).await? {
        return Err(ApiError::Forbidden);
    }
    Ok((subject, roles))
}

fn scoped_roles(mut grants: Vec<Role>, scopes: &[Role]) -> Vec<Role> {
    grants.retain(|role| scopes.contains(role));
    grants
}

async fn snapshot_of(
    db: &mut PgConnection,
    scope: approval::LabelScope,
    release: Option<&Release>,
    actor: Actor<'_>,
) -> Result<Snapshot, ApiError> {
    let author = actor.roles.contains(&Role::Author);
    let Some(release) = release else {
        return Ok(Snapshot {
            generation: 0,
            candidate: None,
            published: None,
            expected: None,
            allowed_actions: if author {
                vec!["create_candidate"]
            } else {
                vec![]
            },
        });
    };
    let expected = release.expected();
    let mut actions = Vec::new();
    if author && actor.id == release.candidate.author {
        actions.push("create_candidate");
    }
    for (action, name) in Transition::ALL {
        if release
            .decide(
                &expected,
                Actor {
                    id: actor.id,
                    roles: actor.roles,
                },
                action.action(),
                "Permission check",
            )
            .is_ok()
        {
            if matches!(action, Transition::Publish) {
                match approval::require_publish(db, scope, release).await {
                    Ok(()) => {}
                    Err(ApiError::SignedApprovalRequired) => continue,
                    Err(error) => return Err(error),
                }
            }
            actions.push(name);
            match action {
                Transition::Publish => actions.push("schedule_publish"),
                Transition::Withdraw => actions.push("schedule_withdraw"),
                _ => {}
            }
        }
    }
    let published = release.published.as_ref().map(PublicationRef::from);
    Ok(Snapshot {
        generation: release.generation,
        candidate: Some(CandidateRef {
            revision: (&release.candidate.revision).into(),
            stage: stage_columns(release.candidate.stage).0,
        }),
        published: published.clone(),
        expected: Some(ExpectedRef {
            generation: release.generation,
            candidate: (&release.candidate.revision).into(),
            published,
        }),
        allowed_actions: actions,
    })
}

async fn snapshot(
    State(app): State<App>,
    Path((tenant, label)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Json<Snapshot>, ApiError> {
    let mut tx = app.db.begin().await?;
    let (subject, roles) = actor(&app, &headers, &mut tx, tenant, label, false).await?;
    let current = load(&mut tx, tenant, label).await?;
    let view = snapshot_of(
        &mut tx,
        approval::LabelScope { tenant, label },
        current.as_ref(),
        Actor {
            id: subject,
            roles: &roles,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Json(view))
}

async fn candidate(
    State(app): State<App>,
    Path((tenant, label)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<NewCandidate>,
) -> Result<(StatusCode, Json<Snapshot>), ApiError> {
    let mut tx = app.db.begin().await?;
    let (subject, roles) = actor(&app, &headers, &mut tx, tenant, label, true).await?;
    let current = load(&mut tx, tenant, label).await?;
    if !roles.contains(&Role::Author)
        || current
            .as_ref()
            .is_some_and(|release| release.candidate.author != subject)
    {
        return Err(ApiError::Forbidden);
    }
    let expected = request.expected.map(Expected::from);
    if current.as_ref().map(Release::expected) != expected {
        return Err(ApiError::StalePublication);
    }
    let reason = request.reason.trim();
    if reason.is_empty() || reason.chars().take(1001).count() > 1000 {
        return Err(ApiError::Invalid);
    }
    let digest = pin_revision(&app, tenant, &request.package).await?;
    let (id, _) = retain_revision(&mut tx, tenant, subject, &digest).await?;
    let number = current
        .as_ref()
        .map_or(0, |release| release.candidate.revision.number)
        .checked_add(1)
        .ok_or(ApiError::Invalid)?;
    let revision = Revision {
        id,
        package_sha256: digest,
        number,
    };
    let (decision, action) = if let (Some(current), Some(expected)) = (&current, expected) {
        (
            current
                .decide(
                    &expected,
                    Actor {
                        id: subject,
                        roles: &roles,
                    },
                    Action::Revise(revision.clone()),
                    reason,
                )
                .map_err(denial)?,
            "revised",
        )
    } else {
        (
            Decision {
                expected_generation: 0,
                next: Release {
                    generation: 1,
                    candidate: Candidate {
                        revision: revision.clone(),
                        author: subject,
                        stage: Stage::Draft,
                    },
                    published: None,
                },
                audit: Audit {
                    operation: Operation::Revised,
                    actor: subject,
                    reason: reason.to_owned(),
                    revision: revision.clone(),
                    previous_publication: None,
                    publication: None,
                },
            },
            "candidate_created",
        )
    };
    let inserted = sqlx::query(
        "INSERT INTO release_versions (tenant_id, label_id, number, revision_id, author_id)
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (tenant_id, label_id, revision_id) DO NOTHING",
    )
    .bind(tenant)
    .bind(label)
    .bind(db_number(number)?)
    .bind(id)
    .bind(subject)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(ApiError::Conflict);
    }
    persist(&mut tx, tenant, label, &decision, action).await?;
    let view = snapshot_of(
        &mut tx,
        approval::LabelScope { tenant, label },
        Some(&decision.next),
        Actor {
            id: subject,
            roles: &roles,
        },
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(view)))
}

async fn transition(
    State(app): State<App>,
    Path((tenant, label)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Result<Json<Snapshot>, ApiError> {
    let mut tx = app.db.begin().await?;
    let (subject, roles) = actor(&app, &headers, &mut tx, tenant, label, true).await?;
    let current = load(&mut tx, tenant, label)
        .await?
        .ok_or(ApiError::StalePublication)?;
    let scope = approval::LabelScope { tenant, label };
    let decision = approval::decide(
        &current,
        &change.expected.into(),
        Actor {
            id: subject,
            roles: &roles,
        },
        change.action,
        &change.reason,
        change.approval.is_some(),
    )?;
    let signature = match decision.audit.operation {
        Operation::Approved => {
            approval::authorize(&mut tx, scope, &current, &decision, change.approval).await?
        }
        Operation::Published => {
            approval::require_publish(&mut tx, scope, &current).await?;
            None
        }
        _ => None,
    };
    persist(
        &mut tx,
        tenant,
        label,
        &decision,
        operation(decision.audit.operation),
    )
    .await?;
    if let Some(signature) = signature {
        signature
            .retain(&mut tx, scope, decision.next.generation)
            .await?;
    }
    let view = snapshot_of(
        &mut tx,
        scope,
        Some(&decision.next),
        Actor {
            id: subject,
            roles: &roles,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Json(view))
}

async fn schedule(
    State(app): State<App>,
    Path((tenant, label)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(change): Json<TimedChange>,
) -> Result<(StatusCode, Json<Snapshot>), ApiError> {
    let mut tx = app.db.begin().await?;
    let (subject, roles) = actor(&app, &headers, &mut tx, tenant, label, true).await?;
    let release = load(&mut tx, tenant, label)
        .await?
        .ok_or(ApiError::StalePublication)?;
    let now: OffsetDateTime = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    let intent = Schedule::create(
        &release,
        &change.expected.into(),
        Actor {
            id: subject,
            roles: &roles,
        },
        change.action.into(),
        &change.reason,
        now.into(),
        change.due_at.into(),
    )
    .map_err(denial)?;
    if matches!(change.action, TimedAction::Publish) {
        approval::require_publish(&mut tx, approval::LabelScope { tenant, label }, &release)
            .await?;
    }
    sqlx::query(
        "INSERT INTO release_schedules (id, tenant_id, label_id, actor_id, action, expected, reason, due_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(Uuid::new_v4()).bind(tenant).bind(label).bind(subject).bind(change.action)
    .bind(DbJson(ExpectedRef::from(&intent.expected))).bind(intent.reason).bind(change.due_at)
    .execute(&mut *tx).await?;
    let view = snapshot_of(
        &mut tx,
        approval::LabelScope { tenant, label },
        Some(&release),
        Actor {
            id: subject,
            roles: &roles,
        },
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(view)))
}

#[derive(sqlx::FromRow)]
struct Due {
    id: Uuid,
    tenant_id: Uuid,
    label_id: Uuid,
    actor_id: Uuid,
    action: TimedAction,
    expected: DbJson<ExpectedRef>,
    reason: String,
    due_at: OffsetDateTime,
}

pub async fn dispatch_schedule(db: &PgPool) -> Result<bool, ApiError> {
    let mut tx = db.begin().await?;
    let due: Option<Due> = sqlx::query_as(
        "SELECT id, tenant_id, label_id, actor_id, action, expected, reason, due_at
         FROM release_schedules WHERE completed_at IS NULL AND due_at <= now()
         ORDER BY due_at, id FOR UPDATE SKIP LOCKED LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(due) = due else { return Ok(false) };
    publication_lock(&mut tx, due.tenant_id, due.label_id, true).await?;
    let roles = stored_roles(&mut tx, due.tenant_id, due.label_id, due.actor_id).await?;
    let current = load(&mut tx, due.tenant_id, due.label_id).await?;
    let now: OffsetDateTime = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    let intent = Schedule {
        at: due.due_at.into(),
        actor: due.actor_id,
        action: due.action.into(),
        expected: due.expected.0.into(),
        reason: due.reason,
    };
    let mut result = "refused";
    if controlled(&mut tx, due.tenant_id).await?
        && let Some(current) = current
    {
        match intent.due(
            &current,
            Actor {
                id: due.actor_id,
                roles: &roles,
            },
            now.into(),
        ) {
            Ok(decision) => {
                let check = if decision.audit.operation == Operation::Published {
                    let scope = approval::LabelScope {
                        tenant: due.tenant_id,
                        label: due.label_id,
                    };
                    approval::require_publish(&mut tx, scope, &current).await
                } else {
                    Ok(())
                };
                match check {
                    Ok(()) => {
                        persist(
                            &mut tx,
                            due.tenant_id,
                            due.label_id,
                            &decision,
                            operation(decision.audit.operation),
                        )
                        .await?;
                        result = "applied";
                    }
                    Err(ApiError::SignedApprovalRequired) => {}
                    Err(error) => return Err(error),
                }
            }
            Err(Denial::NotDue) => return Ok(false),
            Err(_) => {}
        }
    }
    sqlx::query("UPDATE release_schedules SET completed_at = now(), result = $2 WHERE id = $1")
        .bind(due.id)
        .bind(result)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}
fn stage_columns(stage: Stage) -> (&'static str, Option<Uuid>, Option<Uuid>) {
    match stage {
        Stage::Draft => ("draft", None, None),
        Stage::InReview => ("in_review", None, None),
        Stage::Rejected => ("rejected", None, None),
        Stage::Approved { reviewer } => ("approved", Some(reviewer), None),
        Stage::Released {
            reviewer,
            publisher,
        } => ("released", Some(reviewer), Some(publisher)),
    }
}

fn operation(operation: Operation) -> &'static str {
    match operation {
        Operation::Revised => "revised",
        Operation::SubmittedForReview => "submitted_for_review",
        Operation::Approved => "approved",
        Operation::Rejected => "rejected",
        Operation::Published => "published",
        Operation::Withdrawn => "withdrawn",
        Operation::RolledBack => "rolled_back",
    }
}

fn denial(error: Denial) -> ApiError {
    match error {
        Denial::Stale | Denial::Unpublished => ApiError::StalePublication,
        Denial::Actor | Denial::Role => ApiError::Forbidden,
        Denial::Stage | Denial::Revision => ApiError::Conflict,
        _ => ApiError::Invalid,
    }
}

fn db_number(value: u64) -> Result<i64, ApiError> {
    value.try_into().map_err(|_| ApiError::Invalid)
}

fn publication_columns(
    publication: Option<&Publication>,
) -> Result<(Option<i64>, Option<i64>), ApiError> {
    match publication {
        Some(value) => Ok((
            Some(db_number(value.revision.number)?),
            Some(db_number(value.activation)?),
        )),
        None => Ok((None, None)),
    }
}

async fn persist(
    tx: &mut PgConnection,
    tenant: Uuid,
    label: Uuid,
    decision: &Decision,
    action: &str,
) -> Result<(), ApiError> {
    let (stage, reviewer, publisher) = stage_columns(decision.next.candidate.stage);
    let (prior_number, prior_activation) =
        publication_columns(decision.audit.previous_publication.as_ref())?;
    let (published, activation) = publication_columns(decision.next.published.as_ref())?;
    let generation = db_number(decision.next.generation)?;
    let changed = sqlx::query(
        "UPDATE release_labels SET generation = $3, candidate_number = $4, candidate_stage = $5,
          reviewer_id = $6, publisher_id = $7, published_number = $8, published_activation = $9
         WHERE tenant_id = $1 AND id = $2 AND generation = $10",
    )
    .bind(tenant)
    .bind(label)
    .bind(generation)
    .bind(db_number(decision.next.candidate.revision.number)?)
    .bind(stage)
    .bind(reviewer)
    .bind(publisher)
    .bind(published)
    .bind(activation)
    .bind(db_number(decision.expected_generation)?)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(ApiError::StalePublication);
    }
    if let (Some(number), Some(activation)) = (published, activation)
        && Some(activation) != prior_activation
    {
        sqlx::query(
            "INSERT INTO retained_publications (tenant_id, label_id, number, first_activation)
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        )
        .bind(tenant)
        .bind(label)
        .bind(number)
        .bind(activation)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO release_events (tenant_id, label_id, generation, actor_id, action, reason, revision_number,
           previous_number, previous_activation, published_number, published_activation)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    ).bind(tenant).bind(label).bind(generation).bind(decision.audit.actor).bind(action)
        .bind(&decision.audit.reason).bind(db_number(decision.audit.revision.number)?)
        .bind(prior_number).bind(prior_activation).bind(published).bind(activation).execute(tx).await?;
    Ok(())
}
