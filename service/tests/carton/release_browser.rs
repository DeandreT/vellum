use std::path::PathBuf;

use serde::Deserialize;
use time::OffsetDateTime;

use super::*;

const ORDER_KEY: &str = "SO-482613";
const PRINTER: &str = "carton-capture";

struct Actor {
    subject: Uuid,
    token: Uuid,
}

impl Actor {
    fn register(identities: &mut Value) -> Self {
        let actor = Self {
            subject: Uuid::new_v4(),
            token: Uuid::new_v4(),
        };
        let digest = Sha256Digest::of(actor.token.to_string().as_bytes());
        identities[digest.as_str()] = json!({"kind":"human","subject":actor.subject});
        actor
    }
}

pub(super) struct Hook {
    executable: PathBuf,
    evidence: PathBuf,
    author: Actor,
    reviewer: Actor,
    publisher: Actor,
    operator: Actor,
}

#[derive(Deserialize)]
struct Receipt {
    job_id: Uuid,
    revision_id: Uuid,
    idempotency_key: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    schedule_utc: OffsetDateTime,
}

impl Hook {
    pub(super) fn configure(identities: &mut Value) -> Option<Self> {
        let executable = PathBuf::from(env::var_os("VELLUM_RELEASE_FIXTURE_HOOK")?);
        let evidence = PathBuf::from(
            env::var_os("VELLUM_RELEASE_FIXTURE_EVIDENCE_DIR")
                .expect("set a private evidence directory for the release browser hook"),
        )
        .canonicalize()
        .unwrap();
        let metadata = evidence.metadata().unwrap();
        assert!(
            metadata.is_dir(),
            "release browser evidence must be a directory"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            assert_eq!(
                metadata.permissions().mode() & 0o777,
                0o700,
                "release browser evidence directory must be owner-only"
            );
        }
        Some(Self {
            executable,
            evidence,
            author: Actor::register(identities),
            reviewer: Actor::register(identities),
            publisher: Actor::register(identities),
            operator: Actor::register(identities),
        })
    }

    pub(super) async fn verify(self, app: &Service, db: &sqlx::PgPool, package: &Value) {
        let tenant = OTHER_TENANT.parse::<Uuid>().unwrap();
        let label = Uuid::new_v4();
        let site = Uuid::new_v4();
        let denied_site = Uuid::new_v4();
        self.seed(db, tenant, label, site, denied_site).await;

        let mut child = tokio::process::Command::new(self.executable);
        child.env_clear();
        for name in ["PATH", "HOME", "TMPDIR"] {
            if let Some(value) = env::var_os(name) {
                child.env(name, value);
            }
        }
        child
            .env("VELLUM_RELEASE_FIXTURE_API_URL", &app.base)
            .env("VELLUM_RELEASE_FIXTURE_TENANT_ID", tenant.to_string())
            .env("VELLUM_RELEASE_FIXTURE_SITE_ID", site.to_string())
            .env(
                "VELLUM_RELEASE_FIXTURE_DENIED_SITE_ID",
                denied_site.to_string(),
            )
            .env("VELLUM_RELEASE_FIXTURE_LABEL_ID", label.to_string())
            .env("VELLUM_RELEASE_FIXTURE_ORDER_KEY", ORDER_KEY)
            .env(
                "VELLUM_RELEASE_FIXTURE_AUTHOR_TOKEN",
                self.author.token.to_string(),
            )
            .env(
                "VELLUM_RELEASE_FIXTURE_REVIEWER_TOKEN",
                self.reviewer.token.to_string(),
            )
            .env(
                "VELLUM_RELEASE_FIXTURE_PUBLISHER_TOKEN",
                self.publisher.token.to_string(),
            )
            .env(
                "VELLUM_RELEASE_FIXTURE_OPERATOR_TOKEN",
                self.operator.token.to_string(),
            )
            .env("VELLUM_RELEASE_FIXTURE_PACKAGE", package.to_string())
            .env("VELLUM_RELEASE_FIXTURE_EVIDENCE_DIR", &self.evidence)
            .kill_on_drop(true);
        let status = tokio::time::timeout(Duration::from_secs(90), child.status())
            .await
            .expect("release browser hook exceeded 90 seconds")
            .unwrap();
        assert!(status.success(), "release browser hook failed: {status}");

        let bytes = std::fs::read(self.evidence.join("controlled-browser-receipt.json")).unwrap();
        let receipt: Receipt = serde_json::from_slice(&bytes).unwrap();
        let jobs: Vec<(Uuid, Uuid, Uuid, String, i64)> = sqlx::query_as(
            "SELECT id, revision_id, request_key, content_sha256, content_length FROM jobs
             WHERE tenant_id = $1 AND site_id = $2 AND printer_id = $3 AND requested_by = $4",
        )
        .bind(tenant)
        .bind(site)
        .bind(PRINTER)
        .bind(self.operator.subject)
        .fetch_all(db)
        .await
        .unwrap();
        assert_eq!(
            jobs,
            [(
                receipt.job_id,
                receipt.revision_id,
                receipt.idempotency_key,
                CARTON_SHA256.to_owned(),
                544,
            )]
        );
        let submissions: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit WHERE tenant_id = $1 AND site_id = $2
             AND subject = $3 AND action = 'job_submitted' AND object_id = $4",
        )
        .bind(tenant)
        .bind(site)
        .bind(self.operator.subject)
        .bind(receipt.job_id)
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(submissions, 1);
        let (withdrawn, schedules): (bool, i64) = sqlx::query_as(
            "SELECT published_number IS NULL,
                    (SELECT count(*) FROM release_schedules
                     WHERE tenant_id = $1 AND label_id = $2 AND actor_id = $3
                       AND action = 'withdraw' AND due_at = $4)
             FROM release_labels WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant)
        .bind(label)
        .bind(self.publisher.subject)
        .bind(receipt.schedule_utc)
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!((withdrawn, schedules), (true, 1));
    }

    async fn seed(
        &self,
        db: &sqlx::PgPool,
        tenant: Uuid,
        label: Uuid,
        site: Uuid,
        denied_site: Uuid,
    ) {
        let mut tx = db.begin().await.unwrap();
        sqlx::query("INSERT INTO release_labels (tenant_id, id) VALUES ($1, $2)")
            .bind(tenant)
            .bind(label)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO release_roles (tenant_id, label_id, subject, role)
             VALUES ($1, $2, $3, 'author'), ($1, $2, $4, 'reviewer'), ($1, $2, $5, 'publisher')",
        )
        .bind(tenant)
        .bind(label)
        .bind(self.author.subject)
        .bind(self.reviewer.subject)
        .bind(self.publisher.subject)
        .execute(&mut *tx)
        .await
        .unwrap();

        let data: Value =
            serde_json::from_str(include_str!("../../../examples/carton-data.json")).unwrap();
        for location in [site, denied_site] {
            sqlx::query("INSERT INTO sites (tenant_id, id) VALUES ($1, $2)")
                .bind(tenant)
                .bind(location)
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("INSERT INTO printers (tenant_id, site_id, id) VALUES ($1, $2, $3)")
                .bind(tenant)
                .bind(location)
                .bind(PRINTER)
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO operator_orders (tenant_id, site_id, label_id, printer_id, order_key, data)
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(tenant)
            .bind(location)
            .bind(label)
            .bind(PRINTER)
            .bind(ORDER_KEY)
            .bind(sqlx::types::Json(&data))
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO memberships (tenant_id, subject, role) VALUES ($1, $2, 'operate')",
        )
        .bind(tenant)
        .bind(self.operator.subject)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query("INSERT INTO site_operators (tenant_id, site_id, subject) VALUES ($1, $2, $3)")
            .bind(tenant)
            .bind(site)
            .bind(self.operator.subject)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
}
