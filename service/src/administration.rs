use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use ir::Sha256Digest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    api::{ApiError, App, unavailable},
    auth::{Principal, Scope},
};

mod fleet;
#[cfg(test)]
pub(crate) mod openapi;
#[cfg(test)]
mod tests;

const MAX_AUDIT_ROWS: usize = 1000;
const MAX_AUDIT_WINDOW: Duration = Duration::days(31);

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/v1/tenants/{tenant}/sites/{site}/admin/fleet",
            get(fleet::inventory),
        )
        .route(
            "/v1/tenants/{tenant}/admin/identities",
            post(change_identity).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/v1/tenants/{tenant}/audit", get(export_tenant))
        .route("/v1/tenants/{tenant}/sites/{site}/audit", get(export_site))
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum WorkRole {
    Publish,
    Operate,
    Analyze,
}

impl WorkRole {
    fn key(self) -> &'static str {
        match self {
            Self::Publish => "publish",
            Self::Operate => "operate",
            Self::Analyze => "analyze",
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Change {
    Role {
        subject: Uuid,
        role: WorkRole,
        assigned: bool,
    },
    OperatorSite {
        subject: Uuid,
        site: Uuid,
        assigned: bool,
    },
    RevokeHuman {
        subject: Uuid,
    },
    Agent {
        agent: Uuid,
        site: Uuid,
        enabled: bool,
    },
    AgentPrinter {
        agent: Uuid,
        site: Uuid,
        printer: String,
        assigned: bool,
    },
    EnrollCertificate {
        agent: Uuid,
        site: Uuid,
        principal: Uuid,
        certificate_sha256: Sha256Digest,
        #[serde(with = "time::serde::rfc3339")]
        not_after: OffsetDateTime,
    },
    RevokeCertificate {
        agent: Uuid,
        site: Uuid,
        certificate_sha256: Sha256Digest,
    },
}

#[derive(Serialize)]
struct Changed {
    changed: bool,
}

async fn actor(app: &App, headers: &HeaderMap, scope: Scope) -> Result<Uuid, ApiError> {
    match app
        .auth
        .authenticate(headers, scope, &app.db)
        .await
        .map_err(unavailable)?
    {
        Some(Principal::Human { subject }) => Ok(subject),
        _ => Err(ApiError::Unauthorized),
    }
}

async fn member(
    db: &mut PgConnection,
    tenant: Uuid,
    subject: Uuid,
    role: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT FROM memberships WHERE tenant_id = $1 AND subject = $2 AND role = $3
        )",
    )
    .bind(tenant)
    .bind(subject)
    .bind(role)
    .fetch_one(db)
    .await
}

struct Action {
    name: &'static str,
    site: Option<Uuid>,
    object: Uuid,
    details: Value,
}

async fn record(
    db: &mut PgConnection,
    tenant: Uuid,
    subject: Uuid,
    action: Action,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit (tenant_id, site_id, subject, action, object_id, details)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(tenant)
    .bind(action.site)
    .bind(subject)
    .bind(action.name)
    .bind(action.object)
    .bind(action.details)
    .execute(db)
    .await?;
    Ok(())
}

async fn require_site(db: &mut PgConnection, tenant: Uuid, site: Uuid) -> Result<(), ApiError> {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM sites WHERE tenant_id = $1 AND id = $2)")
            .bind(tenant)
            .bind(site)
            .fetch_one(db)
            .await?;
    if exists {
        Ok(())
    } else {
        Err(ApiError::NotFound)
    }
}

async fn require_agent(
    db: &mut PgConnection,
    tenant: Uuid,
    site: Uuid,
    agent: Uuid,
) -> Result<bool, ApiError> {
    sqlx::query_scalar(
        "SELECT enabled FROM agents WHERE tenant_id = $1 AND site_id = $2 AND id = $3",
    )
    .bind(tenant)
    .bind(site)
    .bind(agent)
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)
}

async fn change_identity(
    State(app): State<App>,
    Path(tenant): Path<Uuid>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Result<Json<Changed>, ApiError> {
    let subject = actor(&app, &headers, Scope::ManageIdentity).await?;
    let mut tx = app.db.begin().await?;
    if !member(&mut tx, tenant, subject, "identity_admin").await? {
        return Err(ApiError::Forbidden);
    }
    if matches!(
        &change,
        Change::Role { subject: target, assigned: true, .. }
            | Change::OperatorSite { subject: target, assigned: true, .. }
            if *target == subject
    ) {
        return Err(ApiError::Forbidden);
    }
    // Concurrent role and site changes in a tenant must agree on the operator role.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("identity-admin/{tenant}"))
        .execute(&mut *tx)
        .await?;
    if matches!(
        &change,
        Change::Agent { .. }
            | Change::AgentPrinter { .. }
            | Change::EnrollCertificate { .. }
            | Change::RevokeCertificate { .. }
    ) {
        sqlx::query("SELECT pg_advisory_xact_lock(48173905)")
            .execute(&mut *tx)
            .await?;
    }
    let (changed, action) = apply(&mut tx, tenant, change).await?;
    if changed {
        record(&mut tx, tenant, subject, action).await?;
    }
    tx.commit().await?;
    Ok(Json(Changed { changed }))
}

async fn revoke_operator_sites(
    db: &mut PgConnection,
    tenant: Uuid,
    subject: Uuid,
) -> Result<u64, sqlx::Error> {
    Ok(
        sqlx::query("DELETE FROM site_operators WHERE tenant_id = $1 AND subject = $2")
            .bind(tenant)
            .bind(subject)
            .execute(db)
            .await?
            .rows_affected(),
    )
}

async fn apply(
    db: &mut PgConnection,
    tenant: Uuid,
    change: Change,
) -> Result<(bool, Action), ApiError> {
    let (changed, name, site, object, details) = match change {
        Change::Role {
            subject,
            role,
            assigned,
        } => {
            let statement = if assigned {
                "INSERT INTO memberships (tenant_id, subject, role) VALUES ($1, $2, $3)
                 ON CONFLICT (tenant_id, subject, role) DO NOTHING"
            } else {
                "DELETE FROM memberships WHERE tenant_id = $1 AND subject = $2 AND role = $3"
            };
            let changed = sqlx::query(statement)
                .bind(tenant)
                .bind(subject)
                .bind(role.key())
                .execute(&mut *db)
                .await?
                .rows_affected();
            let removed_sites = if !assigned && matches!(role, WorkRole::Operate) {
                revoke_operator_sites(db, tenant, subject).await?
            } else {
                0
            };
            (
                changed + removed_sites,
                "work_role_changed",
                None,
                subject,
                json!({"role":role, "assigned":assigned, "removed_sites":removed_sites}),
            )
        }
        Change::OperatorSite {
            subject,
            site,
            assigned,
        } => {
            require_site(db, tenant, site).await?;
            if assigned && !member(db, tenant, subject, "operate").await? {
                return Err(ApiError::Conflict);
            }
            let statement = if assigned {
                "INSERT INTO site_operators (tenant_id, site_id, subject) VALUES ($1, $2, $3)
                 ON CONFLICT DO NOTHING"
            } else {
                "DELETE FROM site_operators WHERE tenant_id = $1 AND site_id = $2 AND subject = $3"
            };
            let changed = sqlx::query(statement)
                .bind(tenant)
                .bind(site)
                .bind(subject)
                .execute(db)
                .await?
                .rows_affected();
            (
                changed,
                "operator_site_changed",
                Some(site),
                subject,
                json!({"assigned":assigned}),
            )
        }
        Change::RevokeHuman { subject } => {
            let roles = sqlx::query(
                "DELETE FROM memberships WHERE tenant_id = $1 AND subject = $2
                 AND role IN ('publish', 'operate', 'analyze')",
            )
            .bind(tenant)
            .bind(subject)
            .execute(&mut *db)
            .await?
            .rows_affected();
            let sites = revoke_operator_sites(db, tenant, subject).await?;
            (
                roles + sites,
                "work_access_revoked",
                None,
                subject,
                json!({"removed_roles":roles, "removed_sites":sites}),
            )
        }
        Change::Agent {
            agent,
            site,
            enabled,
        } => {
            require_site(db, tenant, site).await?;
            let changed = if enabled {
                sqlx::query(
                    "INSERT INTO agents (tenant_id, site_id, id) VALUES ($1, $2, $3)
                     ON CONFLICT (tenant_id, site_id, id) DO UPDATE SET enabled = true
                     WHERE NOT agents.enabled",
                )
                .bind(tenant)
                .bind(site)
                .bind(agent)
                .execute(&mut *db)
                .await?
                .rows_affected()
            } else {
                require_agent(db, tenant, site, agent).await?;
                sqlx::query(
                    "UPDATE agents SET enabled = false
                     WHERE tenant_id = $1 AND site_id = $2 AND id = $3 AND enabled",
                )
                .bind(tenant)
                .bind(site)
                .bind(agent)
                .execute(&mut *db)
                .await?
                .rows_affected()
            };
            let removed_pins = if enabled {
                0
            } else {
                sqlx::query(
                    "DELETE FROM agent_certificates WHERE tenant_id = $1 AND site_id = $2 AND agent_id = $3",
                )
                .bind(tenant).bind(site).bind(agent).execute(db).await?.rows_affected()
            };
            (
                changed + removed_pins,
                "agent_access_changed",
                Some(site),
                agent,
                json!({"enabled":enabled, "removed_certificates":removed_pins}),
            )
        }
        Change::AgentPrinter {
            agent,
            site,
            printer,
            assigned,
        } => {
            let enabled = require_agent(db, tenant, site, agent).await?;
            if assigned {
                if !enabled {
                    return Err(ApiError::Conflict);
                }
                let known: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT FROM printers WHERE tenant_id = $1 AND site_id = $2 AND id = $3)",
                )
                .bind(tenant).bind(site).bind(&printer).fetch_one(&mut *db).await?;
                if !known {
                    return Err(ApiError::NotFound);
                }
            }
            let statement = if assigned {
                "INSERT INTO agent_printers (tenant_id, site_id, agent_id, printer_id)
                 VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING"
            } else {
                "DELETE FROM agent_printers
                 WHERE tenant_id = $1 AND site_id = $2 AND agent_id = $3 AND printer_id = $4"
            };
            let changed = sqlx::query(statement)
                .bind(tenant)
                .bind(site)
                .bind(agent)
                .bind(&printer)
                .execute(db)
                .await?
                .rows_affected();
            (
                changed,
                "agent_printer_changed",
                Some(site),
                agent,
                json!({"printer":printer, "assigned":assigned}),
            )
        }
        Change::EnrollCertificate {
            agent,
            site,
            principal,
            certificate_sha256,
            not_after,
        } => {
            if !require_agent(db, tenant, site, agent).await? {
                return Err(ApiError::Conflict);
            }
            let future: bool = sqlx::query_scalar("SELECT $1::timestamptz > clock_timestamp()")
                .bind(not_after)
                .fetch_one(&mut *db)
                .await?;
            if !future {
                return Err(ApiError::Invalid);
            }
            let changed = sqlx::query(
                "INSERT INTO agent_certificates (certificate_sha256, principal_id, tenant_id, site_id, agent_id, not_after)
                 VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (certificate_sha256) DO NOTHING",
            )
            .bind(certificate_sha256.as_str()).bind(principal).bind(tenant).bind(site).bind(agent).bind(not_after)
            .execute(&mut *db).await?.rows_affected();
            if changed == 0 {
                let same: bool = sqlx::query_scalar(
                    "SELECT EXISTS (
                       SELECT FROM agent_certificates WHERE certificate_sha256 = $1 AND principal_id = $2
                         AND tenant_id = $3 AND site_id = $4 AND agent_id = $5 AND not_after = $6
                    )",
                )
                .bind(certificate_sha256.as_str()).bind(principal).bind(tenant).bind(site).bind(agent).bind(not_after)
                .fetch_one(db).await?;
                if !same {
                    return Err(ApiError::Conflict);
                }
            }
            (
                changed,
                "certificate_enrolled",
                Some(site),
                agent,
                json!({
                    "principal":principal, "certificate_sha256":certificate_sha256,
                    "not_after":not_after.format(&time::format_description::well_known::Rfc3339).map_err(|_| ApiError::Invalid)?
                }),
            )
        }
        Change::RevokeCertificate {
            agent,
            site,
            certificate_sha256,
        } => {
            require_agent(db, tenant, site, agent).await?;
            let principal: Option<Uuid> = sqlx::query_scalar(
                "DELETE FROM agent_certificates
                 WHERE tenant_id = $1 AND site_id = $2 AND agent_id = $3 AND certificate_sha256 = $4
                 RETURNING principal_id",
            )
            .bind(tenant)
            .bind(site)
            .bind(agent)
            .bind(certificate_sha256.as_str())
            .fetch_optional(db)
            .await?;
            (
                u64::from(principal.is_some()),
                "certificate_revoked",
                Some(site),
                agent,
                json!({"principal":principal, "certificate_sha256":certificate_sha256}),
            )
        }
    };
    Ok((
        changed > 0,
        Action {
            name,
            site,
            object,
            details,
        },
    ))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AuditWindow {
    #[serde(with = "time::serde::rfc3339")]
    from: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    to: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    after_time: Option<OffsetDateTime>,
    after_event: Option<Uuid>,
}

#[derive(Serialize, sqlx::FromRow)]
struct AuditRow {
    event_id: Uuid,
    subject: Uuid,
    action: String,
    object_id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    recorded_at: OffsetDateTime,
    details: Option<Value>,
}

#[derive(Serialize)]
struct AuditExport {
    tenant: Uuid,
    site: Option<Uuid>,
    window: AuditWindow,
    events: Vec<AuditRow>,
    next: Option<AuditCursor>,
}

#[derive(Serialize)]
struct AuditCursor {
    #[serde(with = "time::serde::rfc3339")]
    recorded_at: OffsetDateTime,
    event_id: Uuid,
}

async fn export_tenant(
    State(app): State<App>,
    Path(tenant): Path<Uuid>,
    headers: HeaderMap,
    Query(window): Query<AuditWindow>,
) -> Result<Response, ApiError> {
    export(&app, &headers, tenant, None, window).await
}

async fn export_site(
    State(app): State<App>,
    Path((tenant, site)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Query(window): Query<AuditWindow>,
) -> Result<Response, ApiError> {
    export(&app, &headers, tenant, Some(site), window).await
}

async fn export(
    app: &App,
    headers: &HeaderMap,
    tenant: Uuid,
    site: Option<Uuid>,
    window: AuditWindow,
) -> Result<Response, ApiError> {
    let subject = actor(app, headers, Scope::ExportAudit).await?;
    let mut tx = app.db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let allowed = if let Some(site) = site {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM site_auditors WHERE tenant_id = $1 AND site_id = $2 AND subject = $3)",
        )
        .bind(tenant).bind(site).bind(subject).fetch_one(&mut *tx).await?
    } else {
        member(&mut tx, tenant, subject, "audit_tenant").await?
    };
    if !allowed {
        return Err(ApiError::Forbidden);
    }
    if window.to <= window.from || window.to - window.from > MAX_AUDIT_WINDOW {
        return Err(ApiError::Invalid);
    }
    let mut query = sqlx::QueryBuilder::new(
        "SELECT export_id AS event_id, subject, action, object_id, recorded_at, details FROM audit
         WHERE tenant_id = ",
    );
    query.push_bind(tenant);
    if let Some(site) = site {
        query.push(" AND site_id = ").push_bind(site);
    } else {
        query.push(" AND site_id IS NULL");
    }
    query
        .push(" AND recorded_at >= ")
        .push_bind(window.from)
        .push(" AND recorded_at < ")
        .push_bind(window.to);
    match (window.after_time, window.after_event) {
        (Some(time), Some(event)) if (window.from..window.to).contains(&time) => {
            query
                .push(" AND (recorded_at, export_id) > (")
                .push_bind(time)
                .push(", ")
                .push_bind(event)
                .push(")");
        }
        (None, None) => {}
        _ => return Err(ApiError::Invalid),
    }
    query
        .push(" ORDER BY recorded_at, export_id LIMIT ")
        .push_bind((MAX_AUDIT_ROWS + 1) as i64);
    let mut events: Vec<AuditRow> = query.build_query_as().fetch_all(&mut *tx).await?;
    let next = if events.len() > MAX_AUDIT_ROWS {
        events.pop();
        events.last().map(|event| AuditCursor {
            recorded_at: event.recorded_at,
            event_id: event.event_id,
        })
    } else {
        None
    };
    record(
        &mut tx,
        tenant,
        subject,
        Action {
            name: "audit_exported",
            site,
            object: site.unwrap_or(tenant),
            details: json!({"window":window, "rows":events.len()}),
        },
    )
    .await?;
    tx.commit().await?;
    Ok((
        [(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"vellum-audit.json\"",
        )],
        Json(AuditExport {
            tenant,
            site,
            window,
            events,
            next,
        }),
    )
        .into_response())
}
