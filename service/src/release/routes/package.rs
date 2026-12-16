use axum::{
    extract::{Path, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use ir::RevisionPackage;
use uuid::Uuid;

use crate::{
    api::{ApiError, App},
    release::review::Snapshot,
};

#[test]
fn reviewer_grant_and_delegated_review_scope_are_both_required() {
    use super::scoped_roles;
    use release_policy::Role;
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
    let snapshot = Snapshot::authorized(&app, &headers, &mut tx, tenant, label, number).await?;
    let package = snapshot.read(&app.storage).await?;
    let label = package.snapshot.label;
    let version = package.snapshot.revision;
    let digest = &version.package_sha256;
    let bytes = package.bytes;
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
