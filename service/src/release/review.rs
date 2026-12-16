//! A review reads one named version, never the current print selection.
use axum::{body::Bytes, http::HeaderMap};
use ir::Sha256Digest;
use label_review::{ResolvedVersion, StoredVersion};
use release_policy::{Revision, Role};
use sqlx::{Connection, PgConnection};
use tokio::time::{Duration, Instant, timeout_at};
use uuid::Uuid;

use super::{revision, routes::locked_identity};
use crate::{
    api::{ApiError, App},
    storage::Storage,
};

pub(crate) struct Snapshot {
    tenant: Uuid,
    pub(super) label: Uuid,
    pub(super) revision: Revision,
}

// PostgreSQL starts a new statement timer for each command. Recompute the
// remaining budget on both sides of the advisory lock, never setting zero
// (which disables timeouts). Settings are local to this read-only transaction.
async fn set_budget(tx: &mut PgConnection, deadline: Instant) -> Result<(), ApiError> {
    let ms = deadline
        .saturating_duration_since(Instant::now())
        .as_millis();
    if ms == 0 {
        return Err(ApiError::Unavailable);
    }
    sqlx::query(
        "SELECT set_config('lock_timeout', $1, true), set_config('statement_timeout', $1, true)",
    )
    .bind(format!("{ms}ms"))
    .execute(tx)
    .await?;
    // A stalled round trip must not start another statement in the drain period.
    if Instant::now() >= deadline {
        return Err(ApiError::Unavailable);
    }
    Ok(())
}

impl Snapshot {
    // Ordinary downloads retain their existing transaction and timeout policy.
    pub(super) async fn authorized(
        app: &App,
        headers: &HeaderMap,
        tx: &mut PgConnection,
        tenant: Uuid,
        label: Uuid,
        number: i64,
    ) -> Result<Self, ApiError> {
        Self::authorized_until(app, headers, tx, tenant, label, number, None).await
    }

    // A read-committed statement AFTER the shared lock sees changes committed
    // while waiting. Read grant, tenant policy and version together: even an
    // independently administered grant must belong to that same snapshot.
    async fn authorized_until(
        app: &App,
        headers: &HeaderMap,
        tx: &mut PgConnection,
        tenant: Uuid,
        label: Uuid,
        number: i64,
        deadline: Option<Instant>,
    ) -> Result<Self, ApiError> {
        if let Some(deadline) = deadline {
            set_budget(tx, deadline).await?;
        }
        let (subject, scopes) = locked_identity(app, headers, tx, tenant, label, false).await?;
        if !scopes.contains(&Role::Reviewer) {
            return Err(ApiError::Forbidden);
        }
        if let Some(deadline) = deadline {
            set_budget(tx, deadline).await?;
        }
        // Only an authorized reviewer can distinguish an inaccessible version
        // from a bad pin. Retention permits review independently of reprinting.
        let (id, digest): (Option<Uuid>, Option<String>) = sqlx::query_as(
            "SELECT v.revision_id, r.sha256
             FROM release_roles rr
             JOIN tenants t ON t.id = rr.tenant_id AND t.controlled_releases
             JOIN release_labels l ON (l.tenant_id,l.id) = (rr.tenant_id,rr.label_id)
             LEFT JOIN release_versions v
               ON (v.tenant_id,v.label_id,v.number) = (l.tenant_id,l.id,$3)
               AND ((l.candidate_stage = 'in_review' AND l.candidate_number = v.number)
                 OR l.published_number = v.number
                 OR (l.retain_history AND EXISTS (
                     SELECT 1 FROM retained_publications p
                     WHERE (p.tenant_id,p.label_id,p.number) = (v.tenant_id,v.label_id,v.number))))
             LEFT JOIN revisions r ON (r.tenant_id,r.id) = (v.tenant_id,v.revision_id)
             WHERE rr.tenant_id = $1 AND rr.label_id = $2
               AND rr.subject = $4 AND rr.role = 'reviewer'",
        )
        .bind(tenant)
        .bind(label)
        .bind(number)
        .bind(subject)
        .fetch_optional(tx)
        .await?
        .ok_or(ApiError::Forbidden)?;
        let id = id.ok_or(ApiError::NotFound)?;
        let digest = digest.ok_or(ApiError::Unavailable)?;
        Ok(Self {
            tenant,
            label,
            revision: revision((id, digest, number))?,
        })
    }

    /// For analysis, release the lock and connection before any blob I/O.
    pub(crate) async fn pinned(
        app: &App,
        headers: &HeaderMap,
        tenant: Uuid,
        label: Uuid,
        number: u64,
        expected: &Sha256Digest,
        deadline: Instant,
    ) -> Result<Self, ApiError> {
        let number = i64::try_from(number).map_err(|_| ApiError::Invalid)?;
        if number == 0 {
            return Err(ApiError::Invalid);
        }
        let mut connection = timeout_at(deadline, app.db.acquire())
            .await
            .map_err(|_| ApiError::Unavailable)??;
        let read = async {
            let mut tx = connection.begin().await?;
            let result = async {
                sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED, READ ONLY")
                    .execute(&mut *tx)
                    .await?;
                let snapshot = Self::authorized_until(
                    app,
                    headers,
                    &mut tx,
                    tenant,
                    label,
                    number,
                    Some(deadline),
                )
                .await?;
                if &snapshot.revision.package_sha256 != expected {
                    return Err(ApiError::Conflict);
                }
                Ok(snapshot)
            }
            .await;
            // Do not return the connection (or release the worker's permit)
            // while a failed or timed-out statement is still rolling back.
            if result.is_ok() {
                tx.commit().await?;
            } else {
                tx.rollback().await?;
            }
            result
        };
        // The HTTP and SQL deadlines are unchanged. Allow only a bounded drain
        // for the server's reply and rollback; discard a hung transport rather
        // than returning an outstanding query to the pool.
        match timeout_at(deadline + Duration::from_secs(1), read).await {
            Ok(result) if Instant::now() < deadline => result,
            Ok(_) => Err(ApiError::Unavailable),
            Err(_) => {
                drop(connection.detach());
                Err(ApiError::Unavailable)
            }
        }
    }

    pub(crate) async fn read(self, storage: &Storage) -> Result<Package, ApiError> {
        let digest = &self.revision.package_sha256;
        let name = Storage::object_name(self.tenant, "revision", digest);
        let bytes = storage
            .read(&name, digest)
            .await
            .map_err(|_| ApiError::Unavailable)?;
        Ok(Package {
            snapshot: self,
            bytes,
        })
    }
}

pub(crate) struct Package {
    pub(super) snapshot: Snapshot,
    pub(super) bytes: Bytes,
}

impl Package {
    /// Run on the bounded analysis worker. The connected-job stock restriction
    /// does not apply, but both the package bytes and the manifest must verify.
    pub(crate) fn reopen(self) -> Result<ResolvedVersion, ApiError> {
        let revision = self.snapshot.revision;
        let pin = StoredVersion {
            label_id: self.snapshot.label,
            revision_number: revision.number,
            package_sha256: revision.package_sha256,
        };
        ResolvedVersion::reopen(&pin, revision.id, &self.bytes).map_err(|_| ApiError::Unavailable)
    }
}

#[test]
fn review_reopens_exact_packages_without_carton_stock_or_manifest_shortcuts() {
    use ir::{RevisionPackage, Template};
    let badge = Template::from_json(
        br#"{"schema_version":1,"name":"Badge","stock":{"width":80,"height":35},"elements":[]}"#,
    )
    .unwrap();
    let package = RevisionPackage::new(&badge).unwrap();
    let bytes = serde_json::to_vec(&package).unwrap();
    let revision_id = Uuid::new_v4();
    let reopen = |bytes: &[u8], package_sha256| {
        Package {
            snapshot: Snapshot {
                tenant: Uuid::new_v4(),
                label: Uuid::new_v4(),
                revision: Revision {
                    id: revision_id,
                    number: 1,
                    package_sha256,
                },
            },
            bytes: Bytes::copy_from_slice(bytes),
        }
        .reopen()
    };
    let reopened = reopen(&bytes, Sha256Digest::of(&bytes)).unwrap();
    assert_eq!(reopened.template(), &badge);
    assert_eq!(reopened.revision_id(), revision_id);
    assert!(matches!(
        reopen(&bytes, package.manifest().template_sha256().clone()),
        Err(ApiError::Unavailable)
    ));
    // Even a matching blob digest cannot make a noncanonical package valid.
    let pretty = serde_json::to_vec_pretty(&package).unwrap();
    assert!(matches!(
        reopen(&pretty, Sha256Digest::of(&pretty)),
        Err(ApiError::Unavailable)
    ));

    // A canonical, correctly pinned package can still depend on an exact
    // workstation face. The worker must not consult its own font library.
    let mut local = badge;
    local.schema_version = ir::TYPOGRAPHY_SCHEMA_VERSION;
    let bytes = b"synthetic local font".to_vec();
    let identity = ir::FontIdentity {
        family: "Local".into(),
        weight: 400,
        italic: false,
        sha256: Sha256Digest::of(&bytes),
    };
    local.fonts.insert(
        identity.sha256.clone(),
        ir::EmbeddedFont::linked(identity, false, bytes).unwrap(),
    );
    let linked = serde_json::to_vec(&RevisionPackage::new(&local).unwrap()).unwrap();
    let digest = Sha256Digest::of(&linked);
    RevisionPackage::reopen(&linked, &digest).unwrap();
    assert!(matches!(
        reopen(&linked, digest),
        Err(ApiError::Unavailable)
    ));
}
