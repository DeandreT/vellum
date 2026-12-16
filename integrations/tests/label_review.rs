//! Send real SDK HTTP requests to a disposable loopback peer, using the offline
//! engine's reports as responses. No hosted credentials, devices or Jobs traffic.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::Duration,
};

use serde::Serialize;
use serde_json::json;
use uuid::Uuid;
use vellum_integrations::{
    Client, ReviewClientError,
    review::{
        Check, InspectRequest, InspectStatus, MAX_RESPONSE_BYTES, PreviewRequest, PreviewResponse,
        Verdict, VerifyRequest, VerifyResponse,
    },
};

const INSPECT: &[u8] = include_bytes!("../../crates/label-review/fixtures/inspect-badge.json");
const PREVIEW: &[u8] = include_bytes!("../../crates/label-review/fixtures/preview-badge.json");
const VERIFY: &[u8] = include_bytes!("../../crates/label-review/fixtures/verify-badge.json");
const STORED: &[u8] = include_bytes!("../../crates/label-review/fixtures/inspect-stored.json");

struct Reply {
    status: u16,
    body: Vec<u8>,
    retry_after: Option<u32>,
}

impl Reply {
    fn ok(report: &impl Serialize) -> Self {
        Self {
            status: 200,
            body: serde_json::to_vec(report).unwrap(),
            retry_after: None,
        }
    }

    fn error(status: u16, code: &str, retry_after: Option<u32>) -> Self {
        Self {
            status,
            body: serde_json::to_vec(&json!({"error":code})).unwrap(),
            retry_after,
        }
    }
}

fn exchange<T>(
    suffix: &'static str,
    request: &impl Serialize,
    replies: Vec<Reply>,
    send: impl FnOnce(&Client, Uuid) -> Result<T, ReviewClientError>,
) -> Result<T, ReviewClientError> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let tenant = Uuid::from_u128(0x1234);
    let expected = serde_json::to_vec(request).unwrap();
    let client = Client::new(&format!("http://{address}/"), "fixture").unwrap();
    let peer = thread::spawn(move || {
        for reply in replies {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut input = BufReader::new(&socket);
            let mut line = String::new();
            input.read_line(&mut line).unwrap();
            assert_eq!(
                line,
                format!("POST /v1/tenants/{tenant}/{suffix} HTTP/1.1\r\n")
            );
            let mut headers = std::collections::BTreeMap::new();
            loop {
                line.clear();
                assert_ne!(input.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (name, value) = line.trim_end().split_once(':').unwrap();
                headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
            }
            assert_eq!(headers["authorization"], "Bearer fixture");
            assert_eq!(headers["content-type"], "application/json");
            assert_eq!(headers["accept"], "application/json");
            assert!(!headers.contains_key("idempotency-key"));
            assert_eq!(headers["content-length"], expected.len().to_string());
            let mut bytes = vec![0; expected.len()];
            input.read_exact(&mut bytes).unwrap();
            assert_eq!(bytes, expected);
            if reply.status == 0 {
                // The request reached the peer but no response came back.
                continue;
            }
            let retry = reply
                .retry_after
                .map(|s| format!("Retry-After: {s}\r\n"))
                .unwrap_or_default();
            write!(socket, "HTTP/1.1 {} fixture\r\nContent-Type: application/json; charset=utf-8\r\n{retry}Connection: close\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n", reply.status, reply.body.len()).unwrap();
            socket.write_all(&reply.body).unwrap();
            // An oversized body can be rejected without reading its trailer.
            let _ = socket.write_all(b"\r\n0\r\n\r\n");
        }
    });
    let result = send(&client, tenant);
    // If the client unexpectedly stopped early, wake accept() so the header
    // assertion fails rather than leaving an indefinitely blocked fixture.
    if !peer.is_finished() {
        let _ = TcpStream::connect_timeout(&address, Duration::from_secs(1));
    }
    peer.join().unwrap();
    result
}

#[test]
fn typed_reports_use_the_three_tenant_routes_and_preserve_nonpassing_results() {
    let inspect: InspectRequest = serde_json::from_slice(INSPECT).unwrap();
    let description = label_review::inspect_label(&inspect).unwrap();
    let report = exchange(
        "label-inspections",
        &inspect,
        vec![Reply::ok(&description)],
        |c, t| c.inspect_label(t, &inspect),
    )
    .unwrap();
    assert_eq!(report.status, InspectStatus::Ready);
    assert_eq!(report.layers[0].element_id, "name");

    let preview: PreviewRequest = serde_json::from_slice(PREVIEW).unwrap();
    let proof = label_review::preview_label(&preview).unwrap();
    let mut padded = Reply::ok(&proof);
    padded.body.resize(128 * 1024, b' ');
    let report = exchange("label-previews", &preview, vec![padded], |c, t| {
        c.preview_label(t, &preview)
    })
    .unwrap();
    let PreviewResponse::Rendered {
        preview, output, ..
    } = report
    else {
        panic!("expected badge PNG");
    };
    assert_eq!(preview.decode().unwrap().len(), output.content_length);
    assert_eq!(preview.content_sha256, output.content_sha256);

    let missing: PreviewRequest = serde_json::from_slice(INSPECT).unwrap();
    let blocked = label_review::preview_label(&missing).unwrap();
    let report = exchange(
        "label-previews",
        &missing,
        vec![Reply::ok(&blocked)],
        |c, t| c.preview_label(t, &missing),
    )
    .unwrap();
    assert!(matches!(report, PreviewResponse::Blocked { .. }));

    let verify: VerifyRequest = serde_json::from_slice(VERIFY).unwrap();
    let verdict = label_review::verify_label(&verify).unwrap();
    let report = exchange(
        "label-verifications",
        &verify,
        vec![Reply::ok(&verdict)],
        |c, t| c.verify_label(t, &verify),
    )
    .unwrap();
    assert_eq!(report.verdict, Verdict::Fail);
    assert_eq!(report.cases[2].id, "invalid");
    assert_eq!(report.cases[3].verdict, Verdict::Pass);

    let mut valid = verify;
    valid.suite.cases.truncate(1);
    let proof = label_review::verify_label(&valid).unwrap();
    let passed = exchange(
        "label-verifications",
        &valid,
        vec![Reply::ok(&proof)],
        |c, t| c.verify_label(t, &valid),
    )
    .unwrap();
    assert_eq!(passed.verdict, Verdict::Pass);
}

#[test]
fn only_transport_saturation_and_unavailability_retry_with_identical_payloads() {
    let request: InspectRequest = serde_json::from_slice(INSPECT).unwrap();
    let success = label_review::inspect_label(&request).unwrap();
    for replies in [
        vec![Reply::error(0, "disconnected", None), Reply::ok(&success)],
        vec![
            Reply::error(429, "review_busy", Some(0)),
            Reply::error(503, "unavailable", Some(0)),
            Reply::ok(&success),
        ],
    ] {
        assert!(
            exchange("label-inspections", &request, replies, |c, t| c
                .inspect_label(t, &request))
            .is_ok()
        );
    }
    for (status, delay) in [(422, None), (500, None), (429, Some(60)), (503, Some(90))] {
        let reply = Reply::error(status, "fixture_code", delay);
        let error = exchange("label-inspections", &request, vec![reply], |c, t| {
            c.inspect_label(t, &request)
        })
        .unwrap_err();
        assert_eq!(error.can_retry(), matches!(status, 429 | 503));
        assert_eq!(
            error.retry_after(),
            delay.map(|d| Duration::from_secs(u64::from(d)))
        );
        assert!(
            matches!(error, ReviewClientError::Http { status: s, error: Some(code), .. } if status == s && code == "fixture_code")
        );
    }
}

#[test]
fn digest_pins_are_sent_and_denials_are_structured_without_exposing_raw_errors() {
    let pin: InspectRequest = serde_json::from_slice(STORED).unwrap();
    for (status, code) in [
        (401, "unauthenticated"),
        (403, "forbidden"),
        (404, "not_found"),
        (409, "conflict"),
    ] {
        let reply = Reply::error(status, code, None);
        let error = exchange("label-inspections", &pin, vec![reply], |c, t| {
            c.inspect_label(t, &pin)
        })
        .unwrap_err();
        assert!(
            matches!(error, ReviewClientError::Http { status: s, error: Some(e), .. } if status == s && e == code)
        );
    }
    // An otherwise well-formed report must still match the requested pin.
    let design: InspectRequest = serde_json::from_slice(INSPECT).unwrap();
    let mut stale = label_review::inspect_label(&design).unwrap();
    stale.identity = pin.identity().unwrap();
    stale.identity.package_sha256 = Some(ir::Sha256Digest::of(b"other revision"));
    let result = exchange(
        "label-inspections",
        &pin,
        vec![Reply::ok(&stale)],
        |c, t| c.inspect_label(t, &pin),
    );
    assert!(matches!(result, Err(ReviewClientError::Report)));
    let reply = Reply::error(422, "bad private record: 123", None);
    let error = exchange("label-inspections", &pin, vec![reply], |c, t| {
        c.inspect_label(t, &pin)
    })
    .unwrap_err();
    assert!(matches!(error, ReviewClientError::Http { error: None, .. }));
    assert!(!format!("{error:?}").contains("private"));
}

#[test]
fn rejects_oversized_corrupt_or_unrelated_reports_without_retrying() {
    let request: PreviewRequest = serde_json::from_slice(PREVIEW).unwrap();
    let proof = label_review::preview_label(&request).unwrap();
    let mut too_large = Reply::ok(&proof);
    too_large.body.resize(MAX_RESPONSE_BYTES + 1, b' ');
    let mut invalid = serde_json::to_value(&proof).unwrap();
    invalid["preview"]["bytes_base64"] = json!("AAAA");
    let mut stale = serde_json::to_value(&proof).unwrap();
    stale["identity"]["input_sha256"] = json!("0".repeat(64));
    let mut mismatch = serde_json::to_value(&proof).unwrap();
    mismatch["output"]["content_length"] = json!(1);
    for reply in [
        too_large,
        Reply::ok(&invalid),
        Reply::ok(&stale),
        Reply::ok(&mismatch),
        Reply::ok(&json!({})),
    ] {
        let received = exchange("label-previews", &request, vec![reply], |c, t| {
            c.preview_label(t, &request)
        });
        assert!(matches!(received, Err(ReviewClientError::Report)));
    }
    let verify: VerifyRequest = serde_json::from_slice(VERIFY).unwrap();
    let mut verdict = label_review::verify_label(&verify).unwrap();
    verdict.cases.pop();
    let received = exchange(
        "label-verifications",
        &verify,
        vec![Reply::ok(&verdict)],
        |c, t| c.verify_label(t, &verify),
    );
    assert!(matches!(received, Err(ReviewClientError::Report)));
}

#[test]
fn a_pass_needs_each_original_row_once_but_only_one_scoped_absence() {
    let mut request: VerifyRequest = serde_json::from_slice(include_bytes!(
        "../../crates/label-review/fixtures/verify-disabled-seats.json"
    ))
    .unwrap();
    let suite = &mut request.suite;
    let mut other = suite.cases[0].clone();
    other.id = "no-detail".into();
    let mut absent = suite.requirements[0].clone();
    absent.id = "not-printed".into();
    absent.check = Check::Absent;
    absent.case_ids = Some(vec![other.id.clone()]);
    let provided = &mut suite.requirements[0];
    provided.check = Check::Provided;
    provided.channel = None;
    provided.element_id = None;
    provided.case_ids = Some(vec![suite.cases[0].id.clone()]);
    suite.cases.push(other);
    suite.requirements.push(absent);

    let send = |report: &VerifyResponse| {
        exchange(
            "label-verifications",
            &request,
            vec![Reply::ok(report)],
            |c, t| c.verify_label(t, &request),
        )
    };
    let proof = label_review::verify_label(&request).unwrap();
    assert_eq!(send(&proof).unwrap().verdict, Verdict::Pass);
    assert_eq!(proof.cases[0].checks.len(), 2);
    assert_eq!(proof.cases[1].checks.len(), 1);

    let mut truncated = proof.clone();
    truncated.cases[0].checks.pop();
    let mut duplicate = proof.clone();
    duplicate.cases[0].checks[1].location.source_row = Some(1);
    let mut wrong_id = proof.clone();
    wrong_id.cases[0].checks[1].requirement_id = "not-printed".into();
    let mut extra = proof.clone();
    extra.cases[1].checks.push(proof.cases[1].checks[0].clone());
    for invalid in [truncated, duplicate, wrong_id, extra] {
        assert!(matches!(send(&invalid), Err(ReviewClientError::Report)));
    }
}

#[test]
fn invalid_requests_stop_before_transport() {
    let mut request: VerifyRequest = serde_json::from_slice(VERIFY).unwrap();
    request.suite.requirements.clear();
    let result = exchange("label-verifications", &request, vec![], |c, t| {
        c.verify_label(t, &request)
    });
    assert!(matches!(result, Err(ReviewClientError::Request(_))));
    let mut large: PreviewRequest = serde_json::from_slice(PREVIEW).unwrap();
    large.data.insert(
        "guest".into(),
        ir::Value::Text("x".repeat(label_review::MAX_REQUEST_BYTES)),
    );
    let result = exchange("label-previews", &large, vec![], |c, t| {
        c.preview_label(t, &large)
    });
    assert!(matches!(
        result,
        Err(ReviewClientError::Request(
            label_review::ReviewError::LimitExceeded(_)
        ))
    ));
}
