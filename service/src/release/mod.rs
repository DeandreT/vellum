use ir::Sha256Digest;
use release_policy::{Candidate, Publication, Release, Revision, Stage};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::api::ApiError;

pub(crate) mod lookup;
pub(crate) mod review;
mod routes;
pub use routes::dispatch_schedule;
pub(crate) use routes::routes;

#[cfg(test)]
pub(crate) fn openapi_samples(samples: &mut serde_json::Value) {
    let publication = Publication {
        revision: Revision {
            id: Uuid::from_u128(5),
            package_sha256: Sha256Digest::of(b"sample"),
            number: 1,
        },
        activation: 4,
    };
    routes::openapi_samples(samples, &publication);
    lookup::openapi_samples(samples, &publication);
}

pub(crate) async fn controlled(tx: &mut PgConnection, tenant: Uuid) -> Result<bool, ApiError> {
    sqlx::query_scalar("SELECT controlled_releases FROM tenants WHERE id = $1")
        .bind(tenant)
        .fetch_optional(tx)
        .await?
        .ok_or(ApiError::NotFound)
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationProof {
    pub label_id: Uuid,
    pub package_sha256: Sha256Digest,
    pub revision_number: u64,
    pub activation: u64,
}

/// Keeps a label's governing row stable while a transaction uses its policy.
pub async fn lock_label(
    tx: &mut PgConnection,
    tenant: Uuid,
    label_id: Uuid,
) -> Result<(), ApiError> {
    publication_lock(tx, tenant, label_id, false).await?;
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM release_labels WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(label_id)
        .fetch_optional(tx)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(())
}

async fn publication_lock(
    tx: &mut PgConnection,
    tenant: Uuid,
    label_id: Uuid,
    for_change: bool,
) -> Result<(), ApiError> {
    // Read-only receivers and publication writers use the same lock key.
    // The agent needs no UPDATE on the governing row.
    let statement = if for_change {
        "SELECT pg_advisory_xact_lock(hashtextextended($1, 56))"
    } else {
        "SELECT pg_advisory_xact_lock_shared(hashtextextended($1, 56))"
    };
    sqlx::query(statement)
        .bind(format!("release/{tenant}/{label_id}"))
        .execute(tx)
        .await?;
    Ok(())
}

pub async fn check_current(
    tx: &mut PgConnection,
    tenant: Uuid,
    revision_id: Uuid,
    proof: &PublicationProof,
) -> Result<Publication, ApiError> {
    let active = active_publication(tx, tenant, proof.label_id).await?;
    let reviewed = Publication {
        revision: Revision {
            id: revision_id,
            package_sha256: proof.package_sha256.clone(),
            number: proof.revision_number,
        },
        activation: proof.activation,
    };
    // Match both the immutable revision and the activation. An old proof
    // cannot become valid again if the same bytes are reactivated.
    if active != reviewed {
        return Err(ApiError::StalePublication);
    }
    Ok(active)
}

async fn active_publication(
    tx: &mut PgConnection,
    tenant: Uuid,
    label: Uuid,
) -> Result<Publication, ApiError> {
    publication_lock(tx, tenant, label, false).await?;
    let (id, digest, number, activation): (Uuid, String, i64, i64) = sqlx::query_as(
        "SELECT v.revision_id, r.sha256, v.number, l.published_activation
         FROM release_labels l
         JOIN release_versions v ON (v.tenant_id, v.label_id, v.number) = (l.tenant_id, l.id, l.published_number)
         JOIN revisions r ON (r.tenant_id, r.id) = (v.tenant_id, v.revision_id)
         WHERE l.tenant_id = $1 AND l.id = $2",
    )
    .bind(tenant).bind(label).fetch_optional(&mut *tx).await?
    .ok_or(ApiError::StalePublication)?;
    Ok(Publication {
        revision: revision((id, digest, number))?,
        activation: nonnegative(activation)?,
    })
}

/// Authorizes a retained revision's identity and current retention policy.
/// The caller still checks the actor and original job's outcome/evidence.
pub async fn check_retained(
    tx: &mut PgConnection,
    tenant: Uuid,
    label_id: Uuid,
    revision_id: Uuid,
) -> Result<Revision, ApiError> {
    lock_label(tx, tenant, label_id).await?;
    let row: (Uuid, String, i64) = sqlx::query_as(
        "SELECT v.revision_id, r.sha256, v.number
         FROM retained_publications p
         JOIN release_labels l ON (l.tenant_id, l.id) = (p.tenant_id, p.label_id)
         JOIN release_versions v ON (v.tenant_id, v.label_id, v.number) = (p.tenant_id, p.label_id, p.number)
         JOIN revisions r ON (r.tenant_id, r.id) = (v.tenant_id, v.revision_id)
         WHERE p.tenant_id = $1 AND p.label_id = $2 AND v.revision_id = $3
           AND l.retain_history AND l.allow_reprint",
    )
    .bind(tenant)
    .bind(label_id)
    .bind(revision_id)
    .fetch_optional(tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    revision(row)
}

#[derive(sqlx::FromRow)]
pub(super) struct Head {
    generation: i64,
    candidate_number: Option<i64>,
    candidate_stage: Option<String>,
    reviewer_id: Option<Uuid>,
    publisher_id: Option<Uuid>,
    published_number: Option<i64>,
    published_activation: Option<i64>,
}

pub(super) async fn load(
    tx: &mut PgConnection,
    tenant: Uuid,
    label_id: Uuid,
) -> Result<Option<Release>, ApiError> {
    let head: Head = sqlx::query_as(
        "SELECT generation, candidate_number, candidate_stage, reviewer_id, publisher_id,
                published_number, published_activation
         FROM release_labels WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(label_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let Some(number) = head.candidate_number else {
        return Ok(None);
    };
    let (revision, author) = version(tx, tenant, label_id, number).await?;
    let stage = match (
        head.candidate_stage.as_deref(),
        head.reviewer_id,
        head.publisher_id,
    ) {
        (Some("draft"), None, None) => Stage::Draft,
        (Some("in_review"), None, None) => Stage::InReview,
        (Some("rejected"), None, None) => Stage::Rejected,
        (Some("approved"), Some(reviewer), None) => Stage::Approved { reviewer },
        (Some("released"), Some(reviewer), Some(publisher)) => Stage::Released {
            reviewer,
            publisher,
        },
        _ => return Err(ApiError::Unavailable),
    };
    let published = match (head.published_number, head.published_activation) {
        (None, None) => None,
        (Some(number), Some(activation)) => Some(Publication {
            revision: version(tx, tenant, label_id, number).await?.0,
            activation: nonnegative(activation)?,
        }),
        _ => return Err(ApiError::Unavailable),
    };
    Ok(Some(Release {
        generation: nonnegative(head.generation)?,
        candidate: Candidate {
            revision,
            author,
            stage,
        },
        published,
    }))
}

async fn version(
    tx: &mut PgConnection,
    tenant: Uuid,
    label_id: Uuid,
    number: i64,
) -> Result<(Revision, Uuid), ApiError> {
    let (id, digest, author): (Uuid, String, Uuid) = sqlx::query_as(
        "SELECT v.revision_id, r.sha256, v.author_id FROM release_versions v
         JOIN revisions r ON (r.tenant_id, r.id) = (v.tenant_id, v.revision_id)
         WHERE v.tenant_id = $1 AND v.label_id = $2 AND v.number = $3",
    )
    .bind(tenant)
    .bind(label_id)
    .bind(number)
    .fetch_one(tx)
    .await?;
    Ok((revision((id, digest, number))?, author))
}

fn revision((id, digest, number): (Uuid, String, i64)) -> Result<Revision, ApiError> {
    Ok(Revision {
        id,
        package_sha256: digest.try_into().map_err(|_| ApiError::Unavailable)?,
        number: nonnegative(number)?,
    })
}

fn nonnegative(number: i64) -> Result<u64, ApiError> {
    number.try_into().map_err(|_| ApiError::Unavailable)
}
