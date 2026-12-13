use super::*;

const PAGE: usize = 200;

#[cfg(test)]
pub(super) fn openapi_inventory(tenant_id: Uuid, site_id: Uuid, agent: Uuid) -> Inventory {
    let Query(page) = Query::<Page>::try_from_uri(&"/?after=agent%3A1".parse().unwrap()).unwrap();
    assert_eq!(page.after.as_deref(), Some("agent:1"));
    Inventory {
        tenant_id,
        site_id,
        as_of: OffsetDateTime::UNIX_EPOCH,
        items: vec![
            json!({"kind":"agent","agent_id":agent,"enabled":true,"enrollment_available":false,
                   "last_contact":null,"contact":"never","needs_reconciliation":1}),
            json!({"kind":"assignment","agent_id":agent,"printer_id":"carton"}),
            json!({"kind":"attempt","attempt_id":Uuid::from_u128(15),"agent_id":agent,
                   "printer_id":"carton","claimed_at":"1970-01-01T00:00:00Z",
                   "offline":true,"state":"awaiting_receipt"}),
            json!({"kind":"printer","printer_id":"carton"}),
        ],
        next: None,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Page {
    after: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Inventory {
    tenant_id: Uuid,
    site_id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    as_of: OffsetDateTime,
    items: Vec<Value>,
    next: Option<String>,
}

pub(super) async fn inventory(
    State(app): State<App>,
    Path((tenant, site)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Inventory>, ApiError> {
    let subject = actor(&app, &headers, Scope::ManageIdentity).await?;
    let mut tx = app.db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    if !member(&mut tx, tenant, subject, "identity_admin").await? {
        return Err(ApiError::Forbidden);
    }
    require_site(&mut tx, tenant, site).await?;
    let after = page.after.unwrap_or_default();
    if after.len() > 128 || after.contains('\0') {
        return Err(ApiError::Invalid);
    }
    let as_of = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await?;
    let rows: Vec<(String, Value)> = sqlx::query_as(include_str!("fleet.sql"))
        .bind(tenant)
        .bind(site)
        .bind(after)
        .bind((PAGE + 1) as i64)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    let next = (rows.len() > PAGE).then(|| rows[PAGE - 1].0.clone());
    let items = rows.into_iter().take(PAGE).map(|(_, item)| item).collect();
    Ok(Json(Inventory {
        tenant_id: tenant,
        site_id: site,
        as_of,
        items,
        next,
    }))
}
