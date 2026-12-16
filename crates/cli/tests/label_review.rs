use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

use label_review::{
    InspectRequest, MAX_REQUEST_BYTES, PreviewRequest, PreviewResponse, VerifyRequest,
    inspect_label, preview_label, verify_label,
};
use serde_json::{Value, json};

const INSPECT: &[u8] = include_bytes!("../../label-review/fixtures/inspect-badge.json");
const PREVIEW: &[u8] = include_bytes!("../../label-review/fixtures/preview-badge.json");
const VERIFY: &[u8] = include_bytes!("../../label-review/fixtures/verify-badge.json");
const SEATS: &[u8] = include_bytes!("../../label-review/fixtures/verify-disabled-seats.json");
const STORED: &[u8] = include_bytes!("../../label-review/fixtures/inspect-stored.json");
const CONDITION: &[u8] =
    include_bytes!("../../../integrations/fixtures/label-review/verify-condition-only.json");

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_vellum"));
    command.arg("label");
    command
}

fn pipe(operation: &str, request: &[u8]) -> Output {
    let mut process = command()
        .args([operation, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    process.stdin.take().unwrap().write_all(request).unwrap();
    process.wait_with_output().unwrap()
}

fn report(output: &Output, code: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Share the contract's selected golden fields, without pinning build-specific receipts.
fn golden(fixture: &str, actual: &Value) {
    fn compare(actual: &Value, expected: &Value) {
        match expected {
            Value::Object(fields) => {
                for (name, expected) in fields {
                    compare(&actual[name], expected);
                }
            }
            Value::Array(items) => {
                assert_eq!(actual.as_array().unwrap().len(), items.len());
                for (i, expected) in items.iter().enumerate() {
                    compare(&actual[i], expected);
                }
            }
            value => assert_eq!(actual, value),
        }
    }
    let expected: Value =
        serde_json::from_slice(include_bytes!("../../label-review/fixtures/expected.json"))
            .unwrap();
    compare(actual, &expected[fixture]);
}

fn preview_file(dir: &Path) -> Output {
    command()
        .current_dir(dir)
        .args(["preview", "request.json", "--png", "design.png"])
        .output()
        .unwrap()
}

#[test]
fn inspect_and_preview_are_the_same_reports_as_the_offline_library() {
    let inspect: InspectRequest = serde_json::from_slice(INSPECT).unwrap();
    let description = report(&pipe("inspect", INSPECT), 0);
    assert_eq!(
        description,
        serde_json::to_value(inspect_label(&inspect).unwrap()).unwrap()
    );
    golden("inspect-badge.json", &description);

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("request.json"), PREVIEW).unwrap();
    let output = preview_file(dir.path());
    let received = report(&output, 0);
    let request: PreviewRequest = serde_json::from_slice(PREVIEW).unwrap();
    let local = preview_label(&request).unwrap();
    assert_eq!(received, serde_json::to_value(&local).unwrap());
    let PreviewResponse::Rendered {
        preview, output, ..
    } = local
    else {
        panic!("expected the Unicode badge to render");
    };
    let png = fs::read(dir.path().join("design.png")).unwrap();
    assert_eq!(preview.decode().unwrap(), png);
    assert_eq!(output.content_sha256, ir::Sha256Digest::of(&png));
    golden("preview-badge.json", &received);

    let existing = b"existing artwork";
    fs::write(dir.path().join("design.png"), existing).unwrap();
    let refused = preview_file(dir.path());
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty());
    assert_eq!(fs::read(dir.path().join("design.png")).unwrap(), existing);
}

#[test]
fn portable_preview_does_not_resolve_even_a_bundled_workstation_substitute() {
    // The CLI enables formats/workstation for ordinary compile and preflight.
    // This valid local link would resolve there even without a --font-file.
    let face = formats::workstation::carlito(400).unwrap();
    let mut body: Value = serde_json::from_slice(PREVIEW).unwrap();
    body["strict"] = json!(false);
    let design = &mut body["source"]["template"];
    design["schema_version"] = json!(2);
    design["fonts"] = json!({(face.sha256.as_str()): {"identity": face, "substitute": true}});
    let template: ir::Template = serde_json::from_value(design.clone()).unwrap();
    let package = ir::RevisionPackage::new(&template).unwrap();

    let blocked = report(&pipe("preview", &serde_json::to_vec(&body).unwrap()), 2);
    assert_eq!(blocked["status"], "blocked");
    assert_eq!(blocked["diagnostics"][0]["code"], "linked_font");
    assert!(blocked.get("preview").is_none() && blocked.get("output").is_none());

    body["source"] = json!({"kind": "package", "package": package});
    let rejected = pipe("preview", &serde_json::to_vec(&body).unwrap());
    assert_eq!(rejected.status.code(), Some(1));
    assert!(rejected.stdout.is_empty());
}

#[test]
fn blocked_preview_writes_a_report_not_an_image() {
    let dir = tempfile::tempdir().unwrap();
    // The inspection request also has the preview shape with absent data.
    fs::write(dir.path().join("request.json"), INSPECT).unwrap();
    let blocked = report(&preview_file(dir.path()), 2);
    assert_eq!(blocked["status"], "blocked");
    assert!(blocked.get("preview").is_none() && blocked.get("output").is_none());
    assert!(!dir.path().join("design.png").exists());
}

#[test]
fn only_a_passing_suite_exits_zero_and_invalid_cases_are_isolated() {
    for bytes in [VERIFY, SEATS, CONDITION] {
        let request: VerifyRequest = serde_json::from_slice(bytes).unwrap();
        let actual = report(&pipe("verify", bytes), 2);
        assert_eq!(actual["verdict"], "fail");
        assert_eq!(
            actual,
            serde_json::to_value(verify_label(&request).unwrap()).unwrap()
        );
        if bytes == VERIFY {
            golden("verify-badge.json", &actual);
        } else if bytes == CONDITION {
            assert_eq!(actual["cases"][0]["render_status"], "rendered");
            assert_eq!(actual["cases"][0]["checks"][0]["verdict"], "fail");
        } else {
            golden("verify-disabled-seats.json", &actual);
        }
    }
    let mut only_valid: VerifyRequest = serde_json::from_slice(VERIFY).unwrap();
    only_valid.suite.cases.truncate(1);
    let bytes = serde_json::to_vec(&only_valid).unwrap();
    assert_eq!(report(&pipe("verify", &bytes), 0)["verdict"], "pass");
}

#[test]
fn missing_thermal_stock_is_not_a_passing_proof_of_absence() {
    // ^XA^XZ is a single empty format with neither stock dimension declared.
    let source =
        json!({"kind":"thermal", "format":"zpl", "source_dpi":203, "bytes_base64":"XlhBXlha"});
    let request = serde_json::to_vec(&json!({"source":source})).unwrap();
    assert_eq!(report(&pipe("inspect", &request), 2)["status"], "blocked");
    let request = serde_json::to_vec(&json!({
        "source":source,
        "suite":{
            "schema":"vellum.verification.v1", "target":{"format":"png","dpi":203},
            "requirements":[{"id":"none","check":"absent","binding":{"field":"guest"}}],
            "cases":[{"id":"sample","data":{}}]
        }
    }))
    .unwrap();
    assert_eq!(
        report(&pipe("verify", &request), 2)["verdict"],
        "inconclusive"
    );
}

#[test]
fn invalid_arguments_bad_json_stored_versions_and_large_inputs_are_not_findings() {
    let invalid = br#"{"source":{"kind":"sensitive-sample"}}"#;
    let mut oversized = INSPECT.to_vec();
    oversized.resize(MAX_REQUEST_BYTES + 1, b' ');
    for output in [
        command().args(["verify", "--print"]).output().unwrap(),
        pipe("inspect", invalid),
        pipe("inspect", &oversized),
        pipe("inspect", STORED),
        pipe("verify", PREVIEW),
    ] {
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("sensitive-sample"));
    }
}
