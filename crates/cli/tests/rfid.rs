use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use ir::Sha256Digest;
use serde_json::{Value, json};

const TEMPLATE: &str = include_str!("../../../examples/carton-4x6.vellum");
const DATA: &str = include_str!("../../../examples/carton-data.json");
const PROFILE: &str =
    include_str!("../../../examples/print-qualification/carton-sscc96-profile.json");
const FIXTURE: &str = include_str!("../../../examples/print-qualification/carton-sscc96.json");
const TARGET: &str = "carton-A";
const CONTROL: &str = "carton-B";
const ATTEMPT: &str = "f08-run-001";

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn successful(dir: &Path, args: &[&str]) -> Value {
    let output = run(dir, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn read_json(dir: &Path, name: &str) -> Value {
    serde_json::from_slice(&fs::read(dir.join(name)).unwrap()).unwrap()
}

fn write_json(dir: &Path, name: &str, value: &Value) {
    fs::write(dir.join(name), serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn initialize(dir: &Path) -> Vec<Value> {
    fs::write(dir.join("carton.vellum"), TEMPLATE).unwrap();
    fs::write(dir.join("profile.json"), PROFILE).unwrap();
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let scenarios = fixture["scenarios"].as_array().unwrap().clone();
    let mut record: Value = serde_json::from_str(DATA).unwrap();
    for case in &scenarios {
        record["sscc"]["value"] = case["sscc"].clone();
        write_json(
            dir,
            &format!("{}.json", case["case"].as_str().unwrap()),
            &record,
        );
    }
    scenarios
}

fn prepare_args<'a>(
    template: &'a str,
    record: &'a str,
    control: &'a str,
    artifact: &'a str,
) -> Vec<&'a str> {
    vec![
        "rfid",
        "prepare",
        template,
        "--data",
        record,
        "--control-data",
        control,
        "--profile",
        "profile.json",
        "--attempt-id",
        ATTEMPT,
        "--target-item",
        TARGET,
        "--control-item",
        CONTROL,
        "--target-tid",
        "E28012340001",
        "--control-tid",
        "e28012340002",
        "-o",
        artifact,
    ]
}

fn observation(case: &Value, item: &str, acquisition: &str, tid: &str) -> Value {
    json!({
        "item_id": item,
        "acquisition_id": acquisition,
        "isolated": true,
        "complete": true,
        "scan": format!("]C100{}", case["sscc"].as_str().unwrap()),
        "epc_hex": case["epc_hex"],
        "tid_hex": tid,
    })
}

fn transcript(artifact_sha256: &Value, target: &Value, control: &Value) -> Value {
    json!({
        "schema_version": 1,
        "artifact_sha256": artifact_sha256,
        "attempt_id": ATTEMPT,
        "source": {"kind": "synthetic", "fixture": "F08-RFID-SSCC96"},
        "handoff": "complete",
        "target_after": observation(target, TARGET, "rfid-target-after", "e28012340001"),
        "control_before": observation(control, CONTROL, "rfid-control-before", "E28012340002"),
        "control_after": observation(control, CONTROL, "rfid-control-after", "e28012340002"),
    })
}

fn reconcile(dir: &Path, evidence: &Value, name: &str, journal: Option<&str>) -> (Output, Value) {
    write_json(dir, "observations.json", evidence);
    let mut args = vec![
        "agent",
        "reconcile-rfid",
        "--artifact",
        "artifact.json",
        "--observations",
        "observations.json",
        "-o",
        name,
    ];
    if let Some(journal) = journal {
        args.extend(["--journal", journal, "--job-id", ATTEMPT]);
    }
    let output = run(dir, &args);
    assert!(
        dir.join(name).is_file(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt = read_json(dir, name);
    let original = fs::read(dir.join("observations.json")).unwrap();
    assert_eq!(
        receipt["original_transcript"].as_str().unwrap().as_bytes(),
        original
    );
    assert_eq!(
        receipt["observation_sha256"],
        json!(Sha256Digest::of(&original))
    );
    assert_eq!(receipt["attempt_id"], ATTEMPT);
    assert_eq!(receipt["target"]["item_id"], TARGET);
    assert_eq!(receipt["target"]["tid_hex"], "E28012340001");
    assert_eq!(receipt["control"]["item_id"], CONTROL);
    assert_eq!(receipt["control"]["tid_hex"], "e28012340002");
    assert_eq!(receipt["automatic_reencode"], false);
    (output, receipt)
}

fn finding(receipt: &Value, code: &str) {
    assert!(
        receipt["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value["code"] == code),
        "expected {code}: {}",
        receipt["findings"]
    );
}

#[test]
fn f08_prepares_all_three_bound_cartons_and_accepts_only_synthetic_match() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let cases = initialize(dir);
    successful(dir, &["package", "carton.vellum", "-o", "carton.vpack"]);
    for (index, case) in cases.iter().enumerate() {
        let name = case["case"].as_str().unwrap();
        let record = format!("{name}.json");
        let control = if index == 1 {
            "match.json"
        } else {
            "adjacent_control.json"
        };
        let artifact_name = if index == 0 {
            "artifact.json".to_owned()
        } else {
            format!("{name}.artifact.json")
        };
        let compiled_name = format!("{name}.zpl");
        let prepared = successful(
            dir,
            &prepare_args("carton.vpack", &record, control, &artifact_name),
        );
        assert_eq!(prepared["status"], "encode_ready");
        assert_eq!(prepared["target_epc_hex"], case["epc_hex"]);
        assert_eq!(
            prepared["artifact_sha256"],
            json!(Sha256Digest::of(
                &fs::read(dir.join(&artifact_name)).unwrap()
            ))
        );
        let artifact = read_json(dir, &artifact_name);
        assert_eq!(artifact["target"]["sscc"], case["sscc"]);
        let compiled = successful(
            dir,
            &[
                "compile",
                "carton.vellum",
                "--data",
                &record,
                "--format",
                "zpl",
                "--dpi",
                "203",
                "-o",
                &compiled_name,
            ],
        );
        assert_eq!(artifact["label"]["sha256"], compiled["sha256"]);
        assert_eq!(
            artifact["label"]["zpl"].as_str().unwrap().as_bytes(),
            fs::read(dir.join(compiled_name)).unwrap()
        );
        if index == 0 {
            let mut evidence = transcript(&prepared["artifact_sha256"], case, &cases[1]);
            evidence["target_after"]["epc_hex"] =
                json!(case["epc_hex"].as_str().unwrap().to_lowercase());
            let (output, receipt) = reconcile(dir, &evidence, "matched.json", None);
            assert!(output.status.success());
            assert_eq!(receipt["status"], "synthetic_match");
            assert_eq!(receipt["source"]["kind"], "synthetic");
            assert!(receipt["raw_print_receipt"].is_null());
        }
    }
}

#[test]
fn f08_quarantines_misattributed_changed_missing_and_interrupted_reads() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let cases = initialize(dir);
    let args = prepare_args(
        "carton.vellum",
        "bad_or_interrupted_target.json",
        "adjacent_control.json",
        "artifact.json",
    );
    let prepared = successful(dir, &args);
    let baseline = || transcript(&prepared["artifact_sha256"], &cases[2], &cases[1]);

    let invalid_reads = [
        ("wrong_item", "target_after", "item_id", json!(CONTROL)),
        (
            "adjacent_epc",
            "target_after",
            "epc_hex",
            cases[1]["epc_hex"].clone(),
        ),
        (
            "epc_mismatch",
            "target_after",
            "epc_hex",
            cases[0]["epc_hex"].clone(),
        ),
        (
            "epc_mismatch",
            "target_after",
            "epc_hex",
            json!("315400C0E4"),
        ),
        (
            "scan_mismatch",
            "target_after",
            "scan",
            json!("(00)000123456789012367"),
        ),
        ("tid_mismatch", "target_after", "tid_hex", json!(null)),
        ("same_tag", "target_after", "tid_hex", json!("E28012340002")),
        ("incomplete_read", "target_after", "complete", json!(false)),
        ("not_isolated", "control_after", "isolated", json!(false)),
        (
            "control_tag_changed",
            "control_after",
            "tid_hex",
            json!("E28012340003"),
        ),
        (
            "epc_mismatch",
            "control_after",
            "epc_hex",
            cases[2]["epc_hex"].clone(),
        ),
        (
            "unattributed_acquisition",
            "control_after",
            "acquisition_id",
            json!("rfid-target-after"),
        ),
    ];
    for (index, (code, phase, field, value)) in invalid_reads.into_iter().enumerate() {
        let mut evidence = baseline();
        evidence[phase][field] = value;
        let (output, receipt) =
            reconcile(dir, &evidence, &format!("quarantine-{index}.json"), None);
        assert!(!output.status.success());
        assert_eq!(receipt["status"], "quarantined");
        finding(&receipt, code);
    }
    let invalid_runs = [
        ("handoff_not_complete", "handoff", json!("interrupted")),
        ("handoff_not_complete", "handoff", json!("uncertain")),
        ("missing_observation", "control_before", json!(null)),
        ("attempt_mismatch", "attempt_id", json!("f08-run-002")),
        (
            "artifact_mismatch",
            "artifact_sha256",
            json!(Sha256Digest::of(b"other artifact")),
        ),
    ];
    for (index, (code, field, value)) in invalid_runs.into_iter().enumerate() {
        let mut evidence = baseline();
        evidence[field] = value;
        let (output, receipt) =
            reconcile(dir, &evidence, &format!("failed-run-{index}.json"), None);
        assert!(!output.status.success());
        assert_eq!(receipt["status"], "quarantined");
        finding(&receipt, code);
    }

    let mut profile = read_json(dir, "profile.json");
    profile["company_prefix"] = json!("001234");
    write_json(dir, "profile.json", &profile);
    let rejected = run(dir, &args);
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("partition and company prefix"));
    assert_eq!(
        json!(Sha256Digest::of(
            &fs::read(dir.join("artifact.json")).unwrap()
        )),
        prepared["artifact_sha256"]
    );
}

#[test]
fn sscc_extension_digit_is_part_of_the_serial_reference() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    initialize(dir);
    let mut record = read_json(dir, "match.json");
    record["sscc"]["value"] = json!("900123456789012346");
    write_json(dir, "extension.json", &record);
    let prepared = successful(
        dir,
        &prepare_args(
            "carton.vellum",
            "extension.json",
            "adjacent_control.json",
            "artifact.json",
        ),
    );
    assert_eq!(prepared["target_epc_hex"], "315400C0E640E84FF2000000");
}

#[cfg(unix)]
#[test]
fn f08_keeps_raw_agent_receipt_and_never_counts_capture_or_uncertainty_as_measurement() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let cases = initialize(dir);
    let prepared = successful(
        dir,
        &prepare_args(
            "carton.vellum",
            "match.json",
            "adjacent_control.json",
            "artifact.json",
        ),
    );
    fs::create_dir(dir.join("captures")).unwrap();
    write_json(
        dir,
        "routes.json",
        &json!({
            "f08-software": {"format": "zpl", "destination": {"type": "capture_file", "directory": dir.join("captures")}}
        }),
    );
    successful(
        dir,
        &[
            "print",
            "carton.vellum",
            "--data",
            "match.json",
            "--route",
            "f08-software",
            "--routes",
            "routes.json",
            "--journal",
            "capture.jsonl",
            "--job-id",
            ATTEMPT,
        ],
    );
    let capture = dir.join("captures").join(format!("{ATTEMPT}.print"));
    let original_zpl = fs::read(&capture).unwrap();
    assert_eq!(
        json!(Sha256Digest::of(&original_zpl)),
        prepared["label_sha256"]
    );
    let journal = fs::read_to_string(dir.join("capture.jsonl")).unwrap();
    let mut evidence = transcript(&prepared["artifact_sha256"], &cases[0], &cases[1]);
    let (output, receipt) = reconcile(
        dir,
        &evidence,
        "capture-synthetic.json",
        Some("capture.jsonl"),
    );
    assert!(output.status.success());
    assert_eq!(receipt["status"], "synthetic_match");
    assert_eq!(receipt["raw_print_receipt"]["job_id"], ATTEMPT);
    assert_eq!(
        receipt["raw_print_receipt"]["outcome"]["status"],
        "submitted"
    );
    assert_eq!(
        receipt["raw_print_receipt"]["outcome"]["evidence"]["kind"],
        "capture_file"
    );

    // Deliberately misstate the synthetic observations to exercise the capture guard.
    evidence["source"] = json!({
        "kind": "measured", "station_id": "fixture", "encoder_id": "fixture-encoder",
        "encoder_firmware": "fixture-firmware", "reader_id": "fixture-reader",
        "scanner_id": "fixture-scanner", "inlay_model": "fixture-inlay", "inlay_lot": "fixture-lot",
    });
    let (output, receipt) = reconcile(
        dir,
        &evidence,
        "capture-blocked.json",
        Some("capture.jsonl"),
    );
    assert!(!output.status.success());
    finding(&receipt, "raw_capture_is_not_measurement");

    // A copied journal ending at Started represents an unresolved handoff.
    let started = journal.lines().take(2).collect::<Vec<_>>().join("\n") + "\n";
    fs::write(dir.join("started.jsonl"), &started).unwrap();
    evidence["source"] = json!({"kind": "synthetic", "fixture": "F08-RFID-SSCC96"});
    let (output, receipt) = reconcile(
        dir,
        &evidence,
        "started-blocked.json",
        Some("started.jsonl"),
    );
    assert!(!output.status.success());
    finding(&receipt, "raw_print_handoff_unresolved");
    assert!(receipt["raw_print_receipt"]["outcome"].is_null());

    // A detached synthetic agent snapshot preserves the grant UUID independently
    // of the matching logical job ID and does not require a service enrollment.
    let grant = "fe41291d-0000-4000-8000-912ab4000009";
    let mut records = started
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap());
    let mut init = records.next().unwrap();
    init["scope"] =
        json!({"mode": "agent", "agent_id": "fixture", "endpoint": "https://fixture.invalid"});
    let mut handoff = records.next().unwrap();
    handoff["attempt_id"] = json!(grant);
    let agent_snapshot = format!(
        "{init}\n{}\n{handoff}\n",
        json!({"unix_ms": 0, "event": "claim_key", "key": "fe41291d-0000-4000-8000-912ab4000010"}),
    );
    fs::write(dir.join("agent-snapshot.jsonl"), &agent_snapshot).unwrap();
    let (output, receipt) = reconcile(
        dir,
        &evidence,
        "agent-grant-mismatch.json",
        Some("agent-snapshot.jsonl"),
    );
    assert!(!output.status.success());
    finding(&receipt, "raw_print_attempt_mismatch");
    assert_eq!(receipt["raw_print_receipt"]["attempt_id"], grant);
    assert_eq!(
        fs::read_to_string(dir.join("agent-snapshot.jsonl")).unwrap(),
        agent_snapshot
    );

    assert_eq!(
        fs::read_to_string(dir.join("started.jsonl")).unwrap(),
        started
    );
    assert_eq!(
        fs::read_to_string(dir.join("capture.jsonl")).unwrap(),
        journal
    );
    assert_eq!(fs::read(capture).unwrap(), original_zpl);
    assert_eq!(fs::read_dir(dir.join("captures")).unwrap().count(), 1);
}
