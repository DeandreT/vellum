//! Joined client qualification against the running Local service, not a replay.
use std::{
    ffi::OsStr,
    io::{Seek, Write},
    process::Output,
    time::Duration,
};

use label_review::{INSPECTIONS_PATH, PREVIEWS_PATH, VERIFICATIONS_PATH, Verdict};
use reqwest::StatusCode;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::{INSPECT, PREVIEW, Service, VERIFY};

struct Fixture<'a> {
    binary: &'a OsStr,
    app: &'a Service,
    tenant: Uuid,
    analyze: Uuid,
}

impl Fixture<'_> {
    async fn invoke(&self, operation: &str, token: Uuid, body: &[u8]) -> Output {
        // Only the synthetic document goes to stdin. The child receives no
        // database, storage, proxy or other credentials from the test runner.
        let mut input = tempfile::tempfile().unwrap();
        input.write_all(body).unwrap();
        input.rewind().unwrap();
        let mut command = tokio::process::Command::new(self.binary);
        command
            .env_clear()
            .env("VELLUM_URL", &self.app.base)
            .env("VELLUM_TOKEN", token.to_string())
            .arg("--tenant")
            .arg(self.tenant.to_string())
            .arg(operation)
            .stdin(input)
            .kill_on_drop(true);
        tokio::time::timeout(Duration::from_secs(45), command.output())
            .await
            .expect("review_sdk timed out")
            .expect("cannot run review_sdk")
    }

    async fn compare(
        &self,
        operation: &str,
        path: &str,
        request: &impl Serialize,
        local: &impl Serialize,
        exit: i32,
    ) {
        // Serialize the same typed request once, including defaults and the
        // raw bytes of undecodable case data. Compare every field, not just
        // the expected projection, without dumping reports on a mismatch.
        let body = serde_json::to_vec(request).unwrap();
        let url = format!("{}/v1/tenants/{}{path}", self.app.base, self.tenant);
        let response = self
            .app
            .client
            .post(url)
            .bearer_auth(self.analyze)
            .header("content-type", "application/json")
            .body(body.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let direct: Value = response.json().await.unwrap();
        let expected: Value = serde_json::from_slice(&serde_json::to_vec(local).unwrap()).unwrap();
        assert!(direct == expected, "{operation}: HTTP and local differ");

        let output = self.invoke(operation, self.analyze, &body).await;
        assert_eq!(output.status.code(), Some(exit), "review_sdk {operation}");
        assert!(
            output.stderr.is_empty(),
            "unexpected review_sdk diagnostics"
        );
        let sdk: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(sdk == direct, "{operation}: SDK and HTTP differ");
    }
}

pub(super) async fn verify(
    binary: &OsStr,
    app: &Service,
    tenant: Uuid,
    analyze: Uuid,
    reviewer: Uuid,
) {
    let fixture = Fixture {
        binary,
        app,
        tenant,
        analyze,
    };
    let inspect = serde_json::from_str(INSPECT).unwrap();
    let report = label_review::inspect_label(&inspect).unwrap();
    fixture
        .compare("inspect", INSPECTIONS_PATH, &inspect, &report, 0)
        .await;
    let preview = serde_json::from_str(PREVIEW).unwrap();
    let report = label_review::preview_label(&preview).unwrap();
    fixture
        .compare("preview", PREVIEWS_PATH, &preview, &report, 0)
        .await;

    let mut suite = serde_json::from_str(VERIFY).unwrap();
    let report = label_review::verify_label(&suite).unwrap();
    assert_eq!(report.verdict, Verdict::Fail);
    fixture
        .compare("verify", VERIFICATIONS_PATH, &suite, &report, 2)
        .await;
    suite.suite.cases.retain(|case| case.id == "unicode");
    let report = label_review::verify_label(&suite).unwrap();
    assert_eq!(report.verdict, Verdict::Pass);
    fixture
        .compare("verify", VERIFICATIONS_PATH, &suite, &report, 0)
        .await;

    // A label reviewer has no inline grant. Offline execution alone cannot
    // satisfy this control, and an arbitrary process failure is not a denial.
    let body = serde_json::to_vec(&inspect).unwrap();
    let denied = fixture.invoke("inspect", reviewer, &body).await;
    assert_eq!(denied.status.code(), Some(1));
    assert!(denied.stdout.is_empty());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("status: 403"));
    println!("LABEL_REVIEW_SDK_API_OK");
}
