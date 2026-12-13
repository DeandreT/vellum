use axum::{
    extract::{Path, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use ir::RevisionPackage;
use release_policy::Role;
use uuid::Uuid;

use crate::{
    api::{ApiError, App},
    release::revision,
    storage::Storage,
};

#[test]
fn reviewer_grant_and_delegated_review_scope_are_both_required() {
    use super::scoped_roles;
    let grants = vec![Role::Reviewer, Role::Author];
    assert_eq!(
        scoped_roles(grants.clone(), &[Role::Author]),
        [Role::Author]
    );
    assert!(scoped_roles(vec![Role::Author], &[Role::Reviewer]).is_empty());
    assert_eq!(scoped_roles(grants, &[Role::Reviewer]), [Role::Reviewer]);
}

pub(super) async fn download(
    State(app): State<App>,
    Path((tenant, label, number)): Path<(Uuid, Uuid, i64)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let mut tx = app.db.begin().await?;
    let (_, roles) = super::actor(&app, &headers, &mut tx, tenant, label, false).await?;
    if !roles.contains(&Role::Reviewer) {
        return Err(ApiError::Forbidden);
    }

    // Retention permits inspection independently of permission to reprint.
    let row = sqlx::query_as(
        "SELECT v.revision_id, r.sha256, v.number
         FROM release_versions v
         JOIN release_labels l ON (l.tenant_id,l.id) = (v.tenant_id,v.label_id)
         JOIN revisions r ON (r.tenant_id,r.id) = (v.tenant_id,v.revision_id)
         WHERE v.tenant_id = $1 AND v.label_id = $2 AND v.number = $3
           AND ((l.candidate_stage = 'in_review' AND l.candidate_number = v.number)
             OR l.published_number = v.number
             OR (l.retain_history AND EXISTS (
                 SELECT 1 FROM retained_publications p
                 WHERE (p.tenant_id,p.label_id,p.number) = (v.tenant_id,v.label_id,v.number))))",
    )
    .bind(tenant)
    .bind(label)
    .bind(number)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let version = revision(row)?;
    let digest = &version.package_sha256;
    let name = Storage::object_name(tenant, "revision", digest);
    let bytes = app
        .storage
        .read(&name, digest)
        .await
        .map_err(|_| ApiError::Unavailable)?;
    RevisionPackage::reopen(&bytes, digest).map_err(|_| ApiError::Unavailable)?;
    tx.commit().await?;

    Ok((
        [
            ("content-type", "application/octet-stream".to_owned()),
            (
                "content-disposition",
                format!("attachment; filename=\"{label}-{}.vpack\"", version.number),
            ),
            ("x-vellum-revision-id", version.id.to_string()),
            ("x-vellum-revision-number", version.number.to_string()),
            ("x-vellum-package-sha256", digest.as_str().to_owned()),
        ],
        bytes,
    )
        .into_response())
}
