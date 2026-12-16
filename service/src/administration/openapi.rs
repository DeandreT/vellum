use super::*;

pub(crate) fn samples(samples: &mut Value) {
    let tenant = Uuid::from_u128(10);
    let site = Uuid::from_u128(11);
    let subject = Uuid::from_u128(12);
    let agent = Uuid::from_u128(13);
    let digest = Sha256Digest::of(b"certificate");
    samples["changeIdentity"] = json!({"200": Changed { changed: true }});
    for change in [
        json!({"operation":"role","subject":subject,"role":"operate","assigned":true}),
        json!({"operation":"operator_site","subject":subject,"site":site,"assigned":true}),
        json!({"operation":"revoke_human","subject":subject}),
        json!({"operation":"agent","agent":agent,"site":site,"enabled":true}),
        json!({"operation":"agent_printer","agent":agent,"site":site,"printer":"carton","assigned":true}),
        json!({"operation":"enroll_certificate","agent":agent,"site":site,"principal":subject,
               "certificate_sha256":digest,"not_after":"2099-01-01T00:00:00Z"}),
        json!({"operation":"revoke_certificate","agent":agent,"site":site,"certificate_sha256":digest}),
    ] {
        let _: Change = serde_json::from_value(change.clone()).unwrap();
        let case = if change["operation"] == "role" {
            "request".to_owned()
        } else {
            format!("request:{}", change["operation"])
        };
        samples["changeIdentity"][case] = change;
    }
    let mut analyze = samples["changeIdentity"]["request"].clone();
    analyze["role"] = json!("analyze");
    let _: Change = serde_json::from_value(analyze.clone()).unwrap();
    samples["changeIdentity"]["request:analyze"] = analyze;
    let mut privileged = samples["changeIdentity"]["request"].clone();
    privileged["role"] = json!("identity_admin");
    assert!(serde_json::from_value::<Change>(privileged).is_err());
    samples["fleetInventory"] = json!({"200": fleet::openapi_inventory(tenant, site, agent)});

    for (name, site) in [("exportTenantAudit", None), ("exportSiteAudit", Some(site))] {
        let uri = "/?from=2026-01-01T00:00:00Z&to=2026-01-02T00:00:00Z"
            .parse()
            .unwrap();
        let Query(window) = Query::<AuditWindow>::try_from_uri(&uri).unwrap();
        let recorded_at = window.from;
        let event_id = Uuid::from_u128(14);
        let event = AuditRow {
            event_id,
            subject,
            action: "audit_exported".into(),
            object_id: site.unwrap_or(tenant),
            recorded_at,
            details: Some(json!({"rows":0,"window":window})),
        };
        let export = AuditExport {
            tenant,
            site,
            window,
            events: vec![event],
            next: Some(AuditCursor {
                recorded_at,
                event_id,
            }),
        };
        samples[name] = json!({"200": export});
    }
}
