use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use ir::Sha256Digest;
use serde_json::{Value, json};

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(dir)
        .arg("counter-handoff")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn handoff_preserves_exact_source_identity_digits_and_evidence_bytes() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    let evidence = b"raw-record\xff\r\nstart=0001\r\nnext=0043\r\n";
    fs::write(dir.join("source.bin"), evidence).unwrap();
    let source = "Dépôt LOT-SEQ";
    let args = [
        "source.bin",
        "--source-name",
        source,
        "--verified-next",
        "0043",
    ];
    let output = run(dir, &args);
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({
            "source_name": source,
            "source_sha256": Sha256Digest::of(evidence),
            "verified_next": "0043",
        })
    );
    let replay = run(dir, &args);
    assert!(replay.status.success());
    assert_eq!(replay.stdout, output.stdout);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    assert_eq!(fs::read(dir.join("source.bin")).unwrap(), evidence);
}

#[test]
fn handoff_refuses_implicit_or_malformed_observations_without_output() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fs::write(dir.join("source.txt"), "initial_value=0001").unwrap();
    fs::write(dir.join("empty.txt"), []).unwrap();
    for (path, name, next) in [
        ("source.txt", "   ", "0043"),
        ("source.txt", "bad\nkey", "0043"),
        ("source.txt", &"é".repeat(201), "0043"),
        ("source.txt", "LOT-SEQ", ""),
        ("source.txt", "LOT-SEQ", "00４3"),
        ("source.txt", "LOT-SEQ", "0000000000043"),
        ("empty.txt", "LOT-SEQ", "0043"),
        ("missing.txt", "LOT-SEQ", "0043"),
        (".", "LOT-SEQ", "0043"),
    ] {
        let output = run(dir, &[path, "--source-name", name, "--verified-next", next]);
        assert!(!output.status.success(), "{path:?}, {name:?}, {next:?}");
        assert!(output.stdout.is_empty());
    }
    let no_observation = run(dir, &["source.txt", "--source-name", "LOT-SEQ"]);
    assert!(!no_observation.status.success());
    assert!(no_observation.stdout.is_empty());
}
