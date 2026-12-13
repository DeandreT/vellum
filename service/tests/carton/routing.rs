use super::super::{SITE, Storage, TENANT, worker};
use super::*;

const PRIMARY: &str = "40000000-0000-4000-8000-000000000001";
const PEER: &str = "40000000-0000-4000-8000-000000000003";

pub(crate) async fn verify(
    app: &Service,
    db: &sqlx::PgPool,
    worker_db: &sqlx::PgPool,
    storage: &Storage,
    actors: &release::Actors,
    operator: Uuid,
    [primary, peer, foreign]: [Uuid; 3],
) {
    let tenant: Uuid = TENANT.parse().unwrap();
    sqlx::query("UPDATE tenants SET controlled_releases = true WHERE id = $1")
        .bind(tenant)
        .execute(db)
        .await
        .unwrap();
    let [online, mut offline] =
        prepare_inputs(app, db, actors, TENANT, SITE, &json!(PRIMARY), None).await;
    let eligible = async || {
        let agents: Vec<Uuid> = sqlx::query_scalar(
            "SELECT p.agent_id FROM agent_printers p JOIN agents a
             ON (a.tenant_id,a.site_id,a.id) = (p.tenant_id,p.site_id,p.agent_id)
             WHERE p.tenant_id=$1 AND p.site_id=$2 AND p.printer_id=$3 AND a.enabled
             ORDER BY p.agent_id",
        )
        .bind(tenant)
        .bind(SITE.parse::<Uuid>().unwrap())
        .bind(PRINTER)
        .fetch_all(db)
        .await
        .unwrap();
        assert_eq!(
            agents,
            [PRIMARY.parse::<Uuid>().unwrap(), PEER.parse().unwrap()]
        );
    };
    eligible().await;
    let jobs = format!("/v1/tenants/{TENANT}/jobs");
    let mut request = online.prepare;
    let fields = request.as_object_mut().unwrap();
    fields.remove("agent_id");
    fields.remove("stock_id");
    let job = json_value(
        app.request(
            Method::POST,
            &jobs,
            operator,
            Some(Uuid::new_v4()),
            Some(&request),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let id: Uuid = serde_json::from_value(job["job_id"].clone()).unwrap();
    assert!(worker::dispatch(worker_db, storage).await.unwrap());
    let consume = async || {
        let mut messages = worker::receive(storage, 30).await.unwrap();
        assert_eq!(messages.len(), 1);
        let message = messages.pop().unwrap();
        assert_eq!(
            message.message_text.as_deref(),
            Some(id.to_string().as_str())
        );
        worker::consume(worker_db, storage, message).await.unwrap();
    };
    consume().await;

    // Primary never polls before grant. Nothing changes either assignment.
    let empty = async |token| {
        checked(
            app.claim(token, Uuid::new_v4()).await,
            StatusCode::NO_CONTENT,
        )
        .await;
    };
    empty(foreign).await;
    let key = Uuid::new_v4();
    let grant = json_value(app.claim(peer, key).await, StatusCode::OK).await;
    assert_eq!(grant["job_id"], job["job_id"]);
    assert_eq!(grant["printer_id"], PRINTER);
    assert_eq!(grant["content_format"], "zpl");
    assert_eq!(
        grant["content_sha256"],
        Sha256Digest::of(&online.expected_payload).as_str()
    );
    assert_eq!(grant["content_length"], online.expected_payload.len());
    checked(app.claim(primary, key).await, StatusCode::NO_CONTENT).await;
    empty(primary).await;
    assert_eq!(
        json_value(app.claim(peer, key).await, StatusCode::OK).await,
        grant
    );
    let attempt = format!(
        "/v1/agent/attempts/{}",
        grant["attempt_id"].as_str().unwrap()
    );
    let payload = format!("{attempt}/payload");
    let receipt = format!("{attempt}/receipt");
    checked(
        app.request(Method::GET, &payload, primary, None, None)
            .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    checked(
        app.request(
            Method::PUT,
            &receipt,
            primary,
            None,
            Some(&json!({"outcome":"accepted"})),
        )
        .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    let bytes = checked(
        app.request(Method::GET, &payload, peer, None, None).await,
        StatusCode::OK,
    )
    .await
    .bytes()
    .await
    .unwrap();
    assert_eq!(bytes.as_ref(), online.expected_payload);
    checked(
        app.request(
            Method::PUT,
            &receipt,
            peer,
            None,
            Some(&json!({"outcome":"uncertain"})),
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
    storage.enqueue(id).await.unwrap();
    consume().await;
    empty(primary).await;
    empty(peer).await;
    let status = json_value(
        app.request(Method::GET, &format!("{jobs}/{id}"), operator, None, None)
            .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(status["state"], "uncertain");

    // The very peer that just won the online job cannot take a reservation.
    offline.prepare["expires_unix_ms"] = json!(now() + 300_000);
    let selection = json_value(
        app.request(
            Method::POST,
            &format!("/v1/tenants/{TENANT}/offline/jobs"),
            operator,
            Some(Uuid::new_v4()),
            Some(&offline.prepare),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(selection["scope"]["agent_id"], PRIMARY);
    let reserved = selection["job_id"].as_str().unwrap();
    let checkout = format!("/v1/agent/offline/{reserved}/checkout");
    let body = json!({"journal_id":Uuid::new_v4(), "selection":selection});
    let denied = async || {
        empty(peer).await;
        checked(
            app.request(Method::POST, &checkout, peer, None, Some(&body))
                .await,
            StatusCode::NOT_FOUND,
        )
        .await;
    };
    denied().await;
    let result = json_value(
        app.request(Method::POST, &checkout, primary, None, Some(&body))
            .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        result["manifest"]["serial_values"],
        json!([offline.expected_serial])
    );
    assert_eq!(
        result["manifest"]["content_sha256"],
        Sha256Digest::of(&offline.expected_payload).as_str()
    );
    denied().await;
    eligible().await;
    let history: Vec<(String, Uuid, Option<String>, bool)> = sqlx::query_as(
        "SELECT s.serial, a.agent_id, r.outcome, o.job_id IS NOT NULL
         FROM production_serials s JOIN attempts a USING (job_id)
         LEFT JOIN receipts r ON r.attempt_id=a.id LEFT JOIN outbox o USING (job_id)
         WHERE s.job_id IN ($1,$2) ORDER BY s.serial",
    )
    .bind(id)
    .bind(reserved.parse::<Uuid>().unwrap())
    .fetch_all(db)
    .await
    .unwrap();
    assert_eq!(
        history,
        [
            (
                online.expected_serial,
                PEER.parse().unwrap(),
                Some("uncertain".into()),
                true
            ),
            (
                offline.expected_serial,
                PRIMARY.parse().unwrap(),
                None,
                false
            ),
        ]
    );
    eprintln!(
        "Same-route peer claimed exact released bytes; grant, uncertainty and offline reservation stayed pinned"
    );
}
