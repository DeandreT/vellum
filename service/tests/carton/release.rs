use super::*;
use time::{Duration as DateDuration, OffsetDateTime, format_description::well_known::Rfc3339};
use vellum_service::release::{PublicationProof, check_current};

pub(super) const AUTHOR_ID: &str = "30000000-0000-4000-8000-000000000011";
pub(super) const REVIEWER_ID: &str = "30000000-0000-4000-8000-000000000012";
pub(super) const PUBLISHER_ID: &str = "30000000-0000-4000-8000-000000000013";
const LABEL: &str = "50000000-0000-4000-8000-000000000001";
pub(super) const UNASSIGNED_ID: &str = "30000000-0000-4000-8000-000000000014";

pub(super) struct Actors {
    pub unassigned: Uuid,
    pub author: Uuid,
    pub reviewer: Uuid,
    pub publisher: Uuid,
}

pub(super) async fn verify(
    app: &Service,
    db: &sqlx::PgPool,
    api_url: &reqwest::Url,
    worker_url: &reqwest::Url,
    operator: Uuid,
    actors: &Actors,
    template: &Template,
) {
    let tenant = OTHER_TENANT.parse::<Uuid>().unwrap();
    let label = LABEL.parse::<Uuid>().unwrap();
    sqlx::query("UPDATE tenants SET controlled_releases = true WHERE id = $1")
        .bind(tenant)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO release_labels (tenant_id, id) VALUES ($1, $2)")
        .bind(tenant)
        .bind(label)
        .execute(db)
        .await
        .unwrap();
    for (id, role) in [
        (AUTHOR_ID, "author"),
        (AUTHOR_ID, "reviewer"),
        (REVIEWER_ID, "reviewer"),
        (PUBLISHER_ID, "publisher"),
    ] {
        sqlx::query("INSERT INTO release_roles (tenant_id, label_id, subject, role) VALUES ($1, $2, $3, $4)")
            .bind(tenant).bind(label).bind(id.parse::<Uuid>().unwrap()).bind(role).execute(db).await.unwrap();
    }
    sqlx::query("INSERT INTO memberships (tenant_id, subject, role) VALUES ($1, $2, 'operate')")
        .bind(tenant)
        .bind(UNASSIGNED_ID.parse::<Uuid>().unwrap())
        .execute(db)
        .await
        .unwrap();
    // Only the controlled package declares this unused, server-side field.
    let mut template = template.clone();
    template.variables.insert(
        "internal_supplier_note".into(),
        template.variables["order"].clone(),
    );
    let package = RevisionPackage::new(&template).unwrap();
    let mut data: Value =
        serde_json::from_str(include_str!("../../../examples/carton-data.json")).unwrap();
    data["internal_supplier_note"] = json!({"type":"text","value":"UNUSED-SUPPLIER-9B14"});
    sqlx::query(
        "INSERT INTO operator_orders (tenant_id, site_id, order_key, label_id, printer_id, data)
         VALUES ($1, $2, 'SO-482613', $3, 'carton-capture', $4)",
    )
    .bind(tenant)
    .bind(OTHER_SITE.parse::<Uuid>().unwrap())
    .bind(label)
    .bind(sqlx::types::Json(&data))
    .execute(db)
    .await
    .unwrap();
    let base = format!("/v1/tenants/{tenant}/labels/{label}");
    let created = json_value(
        app.request(
            Method::POST,
            &format!("{base}/candidates"),
            actors.author,
            None,
            Some(&json!({"package":package,"expected":null,"reason":"New carton profile"})),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(created["candidate"]["stage"], "draft");
    let download = async |token, status| {
        let path = format!("{base}/versions/1/package");
        let response = checked(
            app.request(Method::GET, &path, token, None, None).await,
            status,
        )
        .await;
        if status == StatusCode::OK {
            let version = &created["candidate"];
            let headers = response.headers();
            assert_eq!(headers["cache-control"], "no-store");
            assert_eq!(headers["content-type"], "application/octet-stream");
            assert_eq!(headers["x-vellum-revision-number"], "1");
            assert_eq!(
                headers["x-vellum-revision-id"],
                version["revision_id"].as_str().unwrap()
            );
            assert_eq!(
                headers["x-vellum-package-sha256"],
                version["package_sha256"].as_str().unwrap()
            );
            assert_eq!(
                response.bytes().await.unwrap(),
                serde_json::to_vec(&package).unwrap()
            );
        }
    };
    download(actors.reviewer, StatusCode::NOT_FOUND).await;
    let transition = format!("{base}/transitions");
    let change = async |token, snapshot: &Value, action, status| {
        json_value(
            app.request(Method::POST, &transition, token, None,
                Some(&json!({"expected":snapshot["expected"],"action":action,"reason":"Carton qualification"}))).await,
            status,
        ).await
    };
    let review = change(actors.author, &created, "submit_for_review", StatusCode::OK).await;
    assert_eq!(review["candidate"]["stage"], "in_review");
    download(actors.publisher, StatusCode::FORBIDDEN).await;
    download(operator, StatusCode::FORBIDDEN).await;
    download(actors.reviewer, StatusCode::OK).await;
    change(actors.author, &review, "approve", StatusCode::FORBIDDEN).await;
    let approved = change(actors.reviewer, &review, "approve", StatusCode::OK).await;
    download(actors.reviewer, StatusCode::NOT_FOUND).await;
    change(actors.reviewer, &approved, "publish", StatusCode::FORBIDDEN).await;
    let released = change(actors.publisher, &approved, "publish", StatusCode::OK).await;
    assert_eq!(released["candidate"]["stage"], "released");
    download(actors.reviewer, StatusCode::OK).await;

    let context = format!("/v1/tenants/{tenant}/sites/{OTHER_SITE}/operator/context");
    for (token, status) in [
        (Uuid::new_v4(), StatusCode::UNAUTHORIZED),
        (actors.author, StatusCode::FORBIDDEN),
        (actors.unassigned, StatusCode::NOT_FOUND),
        (operator, StatusCode::OK),
    ] {
        let response = checked(
            app.request(Method::GET, &context, token, None, None).await,
            status,
        )
        .await;
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body = response.json::<Value>().await.unwrap();
        if status == StatusCode::OK {
            assert_eq!(
                body,
                json!({"operator_id":"30000000-0000-4000-8000-000000000002"})
            );
        } else {
            assert!(body.get("operator_id").is_none());
        }
    }
    let order = format!("/v1/tenants/{tenant}/sites/{OTHER_SITE}/operator/lookups");
    let scan = json!({"order_key":"SO-482613"});
    let denied_site = format!("/v1/tenants/{tenant}/sites/{SITE}/operator/lookups");
    checked(
        app.request(Method::POST, &denied_site, operator, None, Some(&scan))
            .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    checked(
        app.request(
            Method::POST,
            &format!("{order}?mode=supplier"),
            actors.unassigned,
            None,
            Some(&scan),
        )
        .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    let response = checked(
        app.request(Method::POST, &order, operator, None, Some(&scan))
            .await,
        StatusCode::OK,
    )
    .await;
    let wire = response.text().await.unwrap();
    assert!(!wire.contains("internal_supplier_note"));
    assert!(!wire.contains("UNUSED-SUPPLIER-9B14"));
    let lookup: Value = serde_json::from_str(&wire).unwrap();
    assert_eq!(lookup["preview"]["content_sha256"], CARTON_SHA256);
    assert_eq!(lookup["preview"]["content_length"], 544);
    assert_eq!(lookup["max_copies"], 1);
    assert!(lookup.get("data").is_none());
    let stored: sqlx::types::Json<Value> =
        sqlx::query_scalar("SELECT data FROM operator_lookups WHERE id = $1")
            .bind(serde_json::from_value::<Uuid>(lookup["lookup_id"].clone()).unwrap())
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(stored.0, data);
    let proof_json = json!({
        "label_id": label, "package_sha256": lookup["publication"]["package_sha256"],
        "revision_number": lookup["publication"]["revision_number"], "activation": lookup["publication"]["activation"],
    });
    let proof: PublicationProof = serde_json::from_value(proof_json.clone()).unwrap();
    let revision_id = lookup["publication"]["revision_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let request = json!({
        "revision_id":revision_id, "site_id":OTHER_SITE, "printer_id":"carton-capture",
        "lookup_id":lookup["lookup_id"], "publication_proof":proof_json,
    });
    let jobs = format!("/v1/tenants/{tenant}/jobs");
    checked(
        app.request(
            Method::POST,
            &format!("{jobs}?mode=supplier"),
            actors.unassigned,
            Some(Uuid::new_v4()),
            Some(&request),
        )
        .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    let bare = json!({"revision_id":revision_id, "site_id":OTHER_SITE,"printer_id":"carton-capture","data":data});
    checked(
        app.request(
            Method::POST,
            &jobs,
            operator,
            Some(Uuid::new_v4()),
            Some(&bare),
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    let key = Uuid::new_v4();
    let job = json_value(
        app.request(Method::POST, &jobs, operator, Some(key), Some(&request))
            .await,
        StatusCode::CREATED,
    )
    .await;

    let password = Uuid::new_v4().to_string();
    sqlx::raw_sql(&format!("CREATE ROLE fixture_release_reader LOGIN PASSWORD '{password}'; GRANT vellum_agent TO fixture_release_reader;"))
        .execute(db).await.unwrap();
    let mut reader = api_url.clone();
    reader.set_username("fixture_release_reader").unwrap();
    reader.set_password(Some(&password)).unwrap();
    let reader = database::connect(reader.as_str(), false, None)
        .await
        .unwrap();
    let mut checkout = reader.begin().await.unwrap();
    assert_eq!(
        check_current(&mut checkout, tenant, revision_id, &proof)
            .await
            .unwrap()
            .revision
            .id,
        revision_id
    );
    checkout.commit().await.unwrap();
    assert!(
        sqlx::query("UPDATE release_labels SET published_number = NULL")
            .execute(&reader)
            .await
            .is_err()
    );

    let when = (OffsetDateTime::now_utc() + DateDuration::seconds(5))
        .format(&Rfc3339)
        .unwrap();
    let schedule = json!({"expected":released["expected"],"action":"withdraw","due_at":when,"reason":"End the reviewed pilot window"});
    checked(
        app.request(
            Method::POST,
            &format!("{base}/schedules"),
            actors.publisher,
            None,
            Some(&schedule),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let _worker = Process(
        Command::new(env!("CARGO_BIN_EXE_vellum-service"))
            .arg("worker")
            .env("DATABASE_URL", worker_url.as_str())
            .spawn()
            .unwrap(),
    );
    ready(async || {
        let snapshot = json_value(
            app.request(
                Method::GET,
                &format!("{base}/release"),
                actors.publisher,
                None,
                None,
            )
            .await,
            StatusCode::OK,
        )
        .await;
        snapshot["published"].is_null().then_some(())
    })
    .await;
    // With history enabled the retained package is still reviewable, even
    // without reprint permission. It is no longer valid for checkout.
    download(actors.reviewer, StatusCode::OK).await;
    let mut checkout = reader.begin().await.unwrap();
    assert!(matches!(
        check_current(&mut checkout, tenant, revision_id, &proof).await,
        Err(vellum_service::api::ApiError::StalePublication)
    ));
    checkout.rollback().await.unwrap();
    let denied = json_value(
        app.request(
            Method::POST,
            &jobs,
            operator,
            Some(Uuid::new_v4()),
            Some(&request),
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(denied["error"], "stale_publication");
    sqlx::query("UPDATE operator_lookups SET expires_at = now() WHERE id = $1")
        .bind(
            lookup["lookup_id"]
                .as_str()
                .unwrap()
                .parse::<Uuid>()
                .unwrap(),
        )
        .execute(db)
        .await
        .unwrap();
    assert_eq!(
        json_value(
            app.request(Method::POST, &jobs, operator, Some(key), Some(&request))
                .await,
            StatusCode::OK
        )
        .await,
        job
    );
}
