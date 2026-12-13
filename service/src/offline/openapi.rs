use super::*;
use serde_json::{Value, from_value, json};

pub(crate) fn samples(samples: &mut Value) {
    let mut input = samples["submitJob"]["request:normalized"].clone();
    let agent_id = Uuid::from_u128(13);
    let expires = 1_800_000_060_000_i64;
    input["agent_id"] = json!(agent_id);
    input["stock_id"] = json!("carton-stock");
    input["expires_unix_ms"] = json!(expires);
    let request: prepare::Prepare = from_value(input.clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), input);
    let batch: crate::production::Batch = from_value(input["production"].clone()).unwrap();
    batch.check_offline().unwrap();
    let selection = Selection {
        job_id: Uuid::from_u128(16),
        request_key: Uuid::from_u128(0x4000_8000_0000_0000_0001),
        scope: PrintScope {
            tenant_id: Uuid::from_u128(10),
            agent_id,
            requested_by: Uuid::from_u128(12),
            site_id: from_value(input["site_id"].clone()).unwrap(),
            revision_id: from_value(input["revision_id"].clone()).unwrap(),
            revision_sha256: from_value(
                input["production"]["publication"]["package_sha256"].clone(),
            )
            .unwrap(),
            printer_id: from_value(input["printer_id"].clone()).unwrap(),
            stock_id: from_value(input["stock_id"].clone()).unwrap(),
        },
    };
    samples["prepareOffline"] = json!({"request": input, "200": selection, "201": selection});
    let journal_id = Uuid::from_u128(17);
    let checkout = json!({"journal_id":journal_id,"selection":selection});
    let parsed: CheckoutRequest = from_value(checkout.clone()).unwrap();
    assert!(parsed.selection == selection);
    let bytes = b"^XA^XZ";
    let manifest = Manifest {
        journal_id,
        attempt_id: Uuid::from_u128(15),
        reservation_job_id: selection.job_id,
        selection,
        not_before_unix_ms: expires - 60000,
        expires_unix_ms: expires,
        content_format: "zpl",
        content_sha256: Sha256Digest::of(bytes),
        content_length: bytes.len() as i64,
        serial_values: vec!["0043".into()],
    };
    let response = Checkout {
        manifest,
        payload: base64::Engine::encode(&STANDARD, bytes),
    };
    samples["checkoutOffline"] = json!({"request":checkout,"200":response});
    let receipt = json!({"journal_id":journal_id, "started_unix_ms":expires-1000,
                         "finished_unix_ms":expires, "outcome":"uncertain"});
    let parsed: Receipt = from_value(receipt.clone()).unwrap();
    assert_eq!(parsed.outcome.as_str(), "uncertain");
    assert!(from_value::<Receipt>(samples["recordReceipt"]["request"].clone()).is_err());
    samples["offlineReceipt"] = json!({"request": receipt});
}
