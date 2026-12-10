use std::{
    fs,
    io::Read,
    net::TcpListener,
    path::Path,
    process::{Command, Output},
    time::Duration,
};

use ir::Sha256Digest;
use serde_json::{Value, json};

const TEMPLATE: &str = include_str!("../../../examples/carton-4x6.vellum");
const DATA: &str = include_str!("../../../examples/carton-data.json");
const SSCC: &str = "000123456789012343";

fn run(directory: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(directory)
        .args(args)
        .output()
        .unwrap()
}

fn successful(directory: &Path, args: &[&str]) -> Value {
    let output = run(directory, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn carton_workflow_delivers_identical_compiled_payload_and_receipt() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fs::write(dir.join("carton.vellum"), TEMPLATE).unwrap();
    fs::write(dir.join("carton.json"), DATA).unwrap();

    let inspected = successful(dir, &["inspect", "carton.vellum"]);
    assert_eq!(inspected["diagnostics"], json!([]));
    assert_eq!(inspected["template"]["schema_version"], 1);
    assert_eq!(inspected["template"]["stock"]["width"], 101.6);
    assert_eq!(inspected["template"]["stock"]["height"], 152.4);
    assert_eq!(inspected["template"]["variables"]["sscc"]["kind"], "text");

    let manifest = successful(dir, &["package", "carton.vellum", "-o", "carton.vpack"]);
    assert_eq!(manifest["package_version"], 1);
    assert_eq!(manifest["template_schema_version"], 1);
    assert_eq!(
        successful(dir, &["inspect", "carton.vpack"])["manifest"],
        manifest
    );
    assert_eq!(
        successful(dir, &["package", "carton.vellum", "-o", "duplicate.vpack"]),
        manifest
    );
    let package = fs::read(dir.join("carton.vpack")).unwrap();
    assert_eq!(package, fs::read(dir.join("duplicate.vpack")).unwrap());
    let package: Value = serde_json::from_slice(&package).unwrap();
    let canonical = package["template"].as_str().unwrap().as_bytes();
    assert_eq!(manifest["template_bytes"], canonical.len());
    assert_eq!(
        manifest["template_sha256"],
        Sha256Digest::of(canonical).as_str()
    );
    assert_eq!(
        manifest["template_sha256"],
        "d18527990d306396028ac2df9ade083563d2ec6e037feac114ea18d2bf9ca2c2"
    );

    let mut argv = [
        "compile",
        "carton.vellum",
        "--data",
        "carton.json",
        "--format",
        "zpl",
        "--dpi",
        "203",
        "-o",
        "carton.zpl",
    ];
    let compiled = successful(dir, &argv);
    let zpl = fs::read_to_string(dir.join("carton.zpl")).unwrap();
    assert!(zpl.starts_with("^XA\n^PW812^LL1218"));
    // The two ZPL invocations select Code Set C and start the symbol with FNC1.
    assert!(zpl.contains(&format!("^FD>;>800{SSCC}^FS")));
    assert!(zpl.contains(&format!("^FD(00){SSCC}^FS")));
    assert_eq!(
        compiled["sha256"],
        "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2"
    );

    argv[1] = "carton.vpack";
    argv[9] = "revision.zpl";
    assert_eq!(successful(dir, &argv)["sha256"], compiled["sha256"]);
    assert_eq!(fs::read(dir.join("revision.zpl")).unwrap(), zpl.as_bytes());
    let receipt = json!({
        "bytes": zpl.len(),
        "sha256": Sha256Digest::of(zpl.as_bytes()),
    });
    assert_eq!(compiled["sha256"], receipt["sha256"]);
    assert_eq!(compiled["bytes"], receipt["bytes"]);

    let print = [
        "print",
        "carton.vpack",
        "--data",
        "carton.json",
        "--dpi",
        "203",
    ];
    assert_eq!(
        successful(dir, &[print.as_slice(), &["--dry-run"]].concat()),
        json!({ "status": "dry_run", "format": "zpl", "payload": receipt })
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let target = listener.local_addr().unwrap().to_string();
    assert_eq!(
        successful(dir, &[print.as_slice(), &["--tcp", &target]].concat()),
        json!({ "status": "sent_to_stream", "format": "zpl", "payload": receipt })
    );
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut received = Vec::new();
    stream.read_to_end(&mut received).unwrap();
    assert_eq!(received, zpl.as_bytes());
}

#[test]
fn carton_rejects_bad_input_and_preserves_existing_output() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fs::write(dir.join("carton.vellum"), TEMPLATE).unwrap();
    fs::write(
        dir.join("carton.json"),
        DATA.replace(SSCC, "000123456789012344"),
    )
    .unwrap();
    let args = [
        "compile",
        "carton.vellum",
        "--data",
        "carton.json",
        "--format",
        "zpl",
        "-o",
        "carton.zpl",
    ];
    let invalid = run(dir, &args);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("check digit"));
    assert!(!dir.join("carton.zpl").exists());

    fs::write(dir.join("carton.json"), DATA).unwrap();
    fs::write(dir.join("carton.zpl"), b"keep this").unwrap();
    let existing = run(dir, &args);
    assert!(!existing.status.success());
    assert_eq!(fs::read(dir.join("carton.zpl")).unwrap(), b"keep this");
}

#[test]
fn cli_reports_its_installed_name_and_workspace_version() {
    let output = run(Path::new("."), &["--version"]);
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        concat!("vellum ", env!("CARGO_PKG_VERSION"))
    );
}
