use tokio::time::{Duration, Instant};

use super::*;
use crate::{api::human, release::review::Snapshot};

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(label_review::REVIEW_DEADLINE_SECS)
}

fn bearer(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    headers
}

pub(super) async fn verify(
    db: &PgPool,
    api: &Service,
    agents: &Service,
    issuer: &Issuer,
    admin: Uuid,
    admin_token: &str,
) {
    let tenant = TENANT.parse().unwrap();
    let subject = Uuid::new_v4();
    let grant = |subject, assigned| json!({"operation":"role", "subject":subject, "role":"analyze", "assigned":assigned});
    let token = issuer.token(
        subject,
        json!({"scp":"Jobs.Operate Labels.Analyze Revisions.Publish"}),
    );
    let headers = bearer(&token);
    let analyze =
        async |app: &App, headers: &HeaderMap| human(app, headers, tenant, Scope::Analyze).await;
    let inspect = async |service: &Service, token: &str, status| {
        let url = service.path(&format!("/v1/tenants/{tenant}/label-inspections"));
        let response = service
            .client
            .post(url)
            .header(header::CONTENT_TYPE, "application/json")
            .bearer_auth(token)
            .body(include_str!(
                "../../../../crates/label-review/fixtures/inspect-badge.json"
            ))
            .send()
            .await
            .unwrap();
        let response = expect_status(response, status).await;
        if status != StatusCode::NOT_FOUND {
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
    };
    inspect(api, &token, StatusCode::FORBIDDEN).await;
    assert!(matches!(
        analyze(&api.app, &headers).await,
        Err(ApiError::Forbidden)
    ));
    expect_status(
        api.change(admin_token, TENANT, grant(admin, true)).await,
        StatusCode::FORBIDDEN,
    )
    .await;
    for changed in [true, false] {
        success(
            api.change(admin_token, TENANT, grant(subject, true)).await,
            changed,
        )
        .await;
    }
    assert_eq!(analyze(&api.app, &headers).await.unwrap(), subject);
    inspect(api, &token, StatusCode::OK).await;
    inspect(agents, &token, StatusCode::NOT_FOUND).await;
    for claims in [
        json!({"scp":"Jobs.Operate Releases.Review Labels.Analyze.More"}),
        json!({"roles":["Labels.Analyze"]}),
        json!({"idtyp":"app","scp":"Labels.Analyze"}),
    ] {
        let unauthorized = issuer.token(subject, claims);
        inspect(api, &unauthorized, StatusCode::UNAUTHORIZED).await;
        assert!(matches!(
            analyze(&api.app, &bearer(&unauthorized)).await,
            Err(ApiError::Unauthorized)
        ));
    }
    let other = OTHER_TENANT.parse().unwrap();
    assert!(matches!(
        human(&api.app, &headers, other, Scope::Analyze).await,
        Err(ApiError::Forbidden)
    ));
    for scope in [Scope::Publish, Scope::Operate] {
        assert!(matches!(
            human(&api.app, &headers, tenant, scope).await,
            Err(ApiError::Forbidden)
        ));
    }
    assert_eq!(api.job(&token, TENANT, JOB).await, StatusCode::FORBIDDEN);

    let user = Uuid::new_v4().to_string();
    let agent = Uuid::new_v4().to_string();
    let local = App {
        auth: Auth::local(
            &json!({
                (Sha256Digest::of(user.as_bytes()).as_str()): {"kind":"human","subject":subject},
                (Sha256Digest::of(agent.as_bytes()).as_str()): {
                    "kind":"agent", "id":subject, "site":SITE, "tenant":TENANT
                }
            })
            .to_string(),
        )
        .unwrap(),
        ..api.app.clone()
    };
    assert_eq!(analyze(&local, &bearer(&user)).await.unwrap(), subject);
    assert!(matches!(
        analyze(&local, &bearer(&agent)).await,
        Err(ApiError::Unauthorized)
    ));
    success(
        api.change(admin_token, TENANT, grant(subject, false)).await,
        true,
    )
    .await;
    assert!(matches!(
        analyze(&local, &bearer(&user)).await,
        Err(ApiError::Forbidden)
    ));
    inspect(api, &token, StatusCode::FORBIDDEN).await;
    success(
        api.change(admin_token, TENANT, grant(subject, true)).await,
        true,
    )
    .await;
    let revoke = json!({"operation":"revoke_human","subject":subject});
    success(api.change(admin_token, TENANT, revoke).await, true).await;
    inspect(api, &token, StatusCode::FORBIDDEN).await;
    assert!(matches!(
        analyze(&api.app, &headers).await,
        Err(ApiError::Forbidden)
    ));
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit WHERE tenant_id = $1 AND subject = $2 AND object_id = $3
         AND action = 'work_role_changed' AND details->>'role' = 'analyze'",
    )
    .bind(tenant)
    .bind(admin)
    .bind(subject)
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(audited, 3);
    versions(db, api, issuer, subject, &local, &user, &agent).await;
}

async fn versions(
    db: &PgPool,
    api: &Service,
    issuer: &Issuer,
    subject: Uuid,
    local: &App,
    user: &str,
    agent: &str,
) {
    let app = &api.app;
    let tenant = TENANT.parse::<Uuid>().unwrap();
    let label = Uuid::new_v4();
    let digest = Sha256Digest::try_from("a".repeat(64)).unwrap();
    let mismatch = Sha256Digest::of(b"a different package");
    let reviewer = issuer.token(subject, json!({"scp":"Releases.Review"}));
    let headers = bearer(&reviewer);
    let current = async |pin: &Sha256Digest| {
        Snapshot::pinned(app, &headers, tenant, label, 1, pin, deadline()).await
    };
    // The signed fixture has no blob service. A bad pin exercises the complete
    // authorization boundary and must fail before any storage access.
    let request = json!({"source":{
        "kind":"stored_version", "label_id":label,
        "revision_number":1, "package_sha256":mismatch
    }});
    let inspect = async |token: &str, status| {
        let response = api
            .client
            .post(api.path(&format!("/v1/tenants/{tenant}/label-inspections")))
            .bearer_auth(token)
            .json(&request)
            .send()
            .await
            .unwrap();
        let response = expect_status(response, status).await;
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        if status == StatusCode::SERVICE_UNAVAILABLE {
            let error = response.json::<Value>().await.unwrap();
            assert_eq!(error, json!({"error":"unavailable"}));
        }
    };
    sqlx::query("INSERT INTO release_labels (tenant_id, id) VALUES ($1, $2)")
        .bind(tenant)
        .bind(label)
        .execute(db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO release_versions (tenant_id, label_id, number, revision_id, author_id)
         SELECT tenant_id, $2, 1, id, published_by FROM revisions
         WHERE tenant_id = $1 AND sha256 = $3",
    )
    .bind(tenant)
    .bind(label)
    .bind(digest.as_str())
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE release_labels SET candidate_number = 1, candidate_stage = 'in_review'
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(label)
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO release_roles (tenant_id, label_id, subject, role)
         VALUES ($1, $2, $3, 'author'), ($1, $2, $3, 'reviewer')",
    )
    .bind(tenant)
    .bind(label)
    .bind(subject)
    .execute(db)
    .await
    .unwrap();
    // A reviewer grant on an uncontrolled tenant is insufficient.
    assert!(matches!(current(&digest).await, Err(ApiError::Forbidden)));
    sqlx::query("UPDATE tenants SET controlled_releases = true WHERE id = $1")
        .bind(tenant)
        .execute(db)
        .await
        .unwrap();
    for claims in [
        json!({"scp":"Labels.Analyze"}),
        json!({"idtyp":"app", "scp":"Releases.Review"}),
    ] {
        let wrong = issuer.token(subject, claims);
        inspect(&wrong, StatusCode::UNAUTHORIZED).await;
    }
    let author = issuer.token(subject, json!({"scp":"Releases.Author"}));
    inspect(&author, StatusCode::FORBIDDEN).await;
    inspect(&reviewer, StatusCode::CONFLICT).await;
    let other = OTHER_TENANT.parse().unwrap();
    for (t, l) in [(tenant, Uuid::new_v4()), (other, label)] {
        assert!(matches!(
            Snapshot::pinned(app, &headers, t, l, 1, &mismatch, deadline()).await,
            Err(ApiError::Forbidden)
        ));
    }
    assert!(matches!(
        Snapshot::pinned(local, &bearer(agent), tenant, label, 1, &digest, deadline()).await,
        Err(ApiError::Unauthorized)
    ));
    Snapshot::pinned(local, &bearer(user), tenant, label, 1, &digest, deadline())
        .await
        .unwrap();
    assert!(matches!(current(&mismatch).await, Err(ApiError::Conflict)));
    assert!(matches!(
        Snapshot::pinned(app, &headers, tenant, label, 2, &mismatch, deadline()).await,
        Err(ApiError::NotFound)
    ));
    for number in [0, u64::MAX] {
        assert!(matches!(
            Snapshot::pinned(app, &headers, tenant, label, number, &digest, deadline()).await,
            Err(ApiError::Invalid)
        ));
    }

    // Holding the authorized snapshot cannot block a writer. A second review
    // must wait for that writer and see the new stage, not a pre-lock snapshot.
    let _snapshot = current(&digest).await.unwrap();
    let mut writer = db.begin().await.unwrap();
    let locked: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 56))")
            .bind(format!("release/{tenant}/{label}"))
            .fetch_one(&mut *writer)
            .await
            .unwrap();
    assert!(locked);
    sqlx::query(
        "UPDATE release_labels SET candidate_stage = 'rejected' WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(label)
    .execute(&mut *writer)
    .await
    .unwrap();
    crate::analysis::tests::cancelled_snapshot(app, &mut writer, tenant, &headers, &request).await;
    // A connected caller gets 503 on its own deadline, not the 429 returned
    // to a second caller while the cancelled transaction was still pending.
    inspect(&reviewer, StatusCode::SERVICE_UNAVAILABLE).await;
    crate::analysis::tests::wait_for_drain(tenant, Instant::now()).await;
    let waiting = current(&mismatch);
    tokio::pin!(waiting);
    let wait = Duration::from_millis(100);
    assert!(tokio::time::timeout(wait, &mut waiting).await.is_err());
    writer.commit().await.unwrap();
    assert!(matches!(waiting.await, Err(ApiError::NotFound)));
    inspect(&reviewer, StatusCode::NOT_FOUND).await;

    sqlx::query("INSERT INTO retained_publications VALUES ($1, $2, 1, 1)")
        .bind(tenant)
        .bind(label)
        .execute(db)
        .await
        .unwrap();
    current(&digest).await.unwrap();
    sqlx::query(
        "UPDATE release_labels SET retain_history = false WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(label)
    .execute(db)
    .await
    .unwrap();
    assert!(matches!(current(&mismatch).await, Err(ApiError::NotFound)));
    sqlx::query(
        "UPDATE release_labels SET published_number = 1, published_activation = 2
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(label)
    .execute(db)
    .await
    .unwrap();
    current(&digest).await.unwrap();
    sqlx::query(
        "DELETE FROM release_roles WHERE tenant_id = $1 AND label_id = $2
         AND subject = $3 AND role = 'reviewer'",
    )
    .bind(tenant)
    .bind(label)
    .bind(subject)
    .execute(db)
    .await
    .unwrap();
    assert!(matches!(current(&mismatch).await, Err(ApiError::Forbidden)));
    inspect(&reviewer, StatusCode::FORBIDDEN).await;
}
