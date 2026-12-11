use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use serde_json::{Value, json};

const EDITABLE: &str = include_str!("fixtures/editable-carton.xml");
const GRAPHIC: &str = "^XA^PW8^LL8^FO0,0^GFA,8,8,1,FFFFFFFFFFFFFFFF^FS^XZ";

fn run(directory: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(directory)
        .args(args)
        .output()
        .unwrap()
}

fn success(directory: &Path, args: &[&str]) -> Value {
    let output = run(directory, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn editable_import_maps_a_shared_field_and_requires_real_record_values() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fs::write(dir.join("carton.glabels"), EDITABLE).unwrap();
    let inspected = success(dir, &["inspect", "carton.glabels", "--report"]);
    assert_eq!(inspected["migration"]["blocked"], true);
    assert_eq!(
        inspected["migration"]["objects"][0]["fields"],
        json!(["carton"])
    );
    assert_eq!(
        inspected["migration"]["objects"][1]["fields"],
        json!(["carton"])
    );
    let refused = run(dir, &["import", "carton.glabels", "-o", "carton.vellum"]);
    assert!(!refused.status.success());
    assert!(!dir.join("carton.vellum").exists());

    fs::write(dir.join("fields.json"), r#"{"carton":"carton_id"}"#).unwrap();
    let imported = success(
        dir,
        &[
            "import",
            "carton.glabels",
            "-o",
            "carton.vellum",
            "--field-map",
            "fields.json",
            "--strict",
            "--report",
        ],
    );
    assert_eq!(imported["migration"]["origin"], "editable");
    assert_eq!(imported["migration"]["blocked"], false);
    let template = success(dir, &["inspect", "carton.vellum"]);
    assert_eq!(template["template"]["stock"]["width"], 101.6);
    assert_eq!(template["template"]["stock"]["height"], 152.4);
    assert_eq!(template["template"]["stock"]["margins"]["left"], 5.0);
    assert_eq!(template["template"]["elements"][0]["bounds"]["x"], 12.7);
    assert_eq!(
        template["template"]["elements"][1]["content"]["style"]["module"],
        0.5
    );
    assert_eq!(
        template["template"]["elements"][1]["content"]["style"]["human_readable"],
        true
    );
    assert_eq!(
        template["template"]["variables"],
        json!({"carton_id": {"kind": "text"}})
    );

    success(dir, &["package", "carton.vellum", "-o", "carton.vpack"]);
    assert!(
        !run(dir, &["print", "carton.vpack", "--dry-run"])
            .status
            .success()
    );
    for value in ["00001234", "00005678"] {
        let output = format!("{value}.svg");
        fs::write(
            dir.join("row.json"),
            json!({"carton_id": {"type": "text", "value": value}}).to_string(),
        )
        .unwrap();
        success(
            dir,
            &[
                "compile",
                "carton.vpack",
                "--data",
                "row.json",
                "-f",
                "svg",
                "-o",
                &output,
            ],
        );
        let svg = fs::read_to_string(dir.join(output)).unwrap();
        assert!(svg.contains(&format!("Record: {value}")), "{svg}");
        assert!(svg.contains(&format!(">{value}</text>")), "{svg}");
    }
    assert_eq!(
        fs::read_to_string(dir.join("carton.glabels")).unwrap(),
        EDITABLE
    );
}

#[test]
fn batch_reports_rendered_artwork_and_blocks_symbol_loss_and_counter_reset() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fs::create_dir(dir.join("converted")).unwrap();
    fs::write(dir.join("fields.json"), r#"{"carton":"carton_id"}"#).unwrap();
    let checksummed = EDITABLE.replace(r#"checksum="False""#, r#"checksum="True""#);
    fs::write(dir.join("check.glabels"), &checksummed).unwrap();
    let counter = EDITABLE.replace(
        r#"<Merge src="never-open-this.csv"/>"#,
        r#"<Variables><Variable name="carton" type="counter" initial_value="0001" next="0043"/></Variables>"#,
    );
    fs::write(dir.join("counter.glabels"), &counter).unwrap();
    fs::write(dir.join("graphic.zpl"), GRAPHIC).unwrap();
    fs::write(
        dir.join("captured.zpl"),
        "^XA^PW812^LL1218^FO48,56^FDStatic^FS^XZ",
    )
    .unwrap();
    fs::write(dir.join("converted/captured.zpl.vellum"), "keep this").unwrap();

    let output = run(
        dir,
        &[
            "import-batch",
            "check.glabels",
            "counter.glabels",
            "graphic.zpl",
            "captured.zpl",
            "-o",
            "converted",
        ],
    );
    assert!(!output.status.success());
    let batch: Value = serde_json::from_slice(&output.stdout).unwrap();
    let results = batch["results"].as_array().unwrap();
    assert_eq!(results.len(), 4);
    assert!(results[0]["migration"]["diagnostics"].as_array().unwrap().iter().any(
        |item| item["code"] == "migration_required_symbol" && item["location"] == "symbol"
    ));
    assert!(results[1]["error"].as_str().unwrap().contains("live-state"));
    assert_eq!(results[2]["migration"]["origin"], "rendered_capture");
    assert_eq!(
        results[2]["migration"]["objects"][0]["treatment"],
        "placed_artwork"
    );
    assert_eq!(results[2]["migration"]["objects"][0]["fields"], json!([]));
    assert!(dir.join("converted/graphic.zpl.vellum").is_file());
    assert_eq!(
        fs::read_to_string(dir.join("converted/captured.zpl.vellum")).unwrap(),
        "keep this"
    );
    for (name, original) in [("check.glabels", checksummed), ("counter.glabels", counter)] {
        assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), original);
        assert!(!dir.join(format!("converted/{name}.vellum")).exists());
        let attempted = run(
            dir,
            &[
                "import",
                name,
                "--field-map",
                "fields.json",
                "-o",
                "unsafe.vellum",
            ],
        );
        assert!(!attempted.status.success());
        assert!(!dir.join("unsafe.vellum").exists());
    }
}

#[cfg(unix)]
#[test]
fn batch_reports_non_utf8_paths_and_continues_without_writing_them() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    let invalid = OsStr::from_bytes(b"bad-\xff.zpl");
    for name in [OsStr::new("first.zpl"), invalid, OsStr::new("last.zpl")] {
        fs::write(dir.join(name), GRAPHIC).unwrap();
    }
    fs::create_dir(dir.join("converted")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(dir)
        .args(["import-batch", "first.zpl"])
        .arg(invalid)
        .args(["last.zpl", "-o", "converted"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let entries = report["results"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["output"]["path"], "converted/first.zpl.vellum");
    assert!(
        entries[1]["error"]
            .as_str()
            .unwrap()
            .contains("valid UTF-8")
    );
    assert_eq!(entries[2]["output"]["path"], "converted/last.zpl.vellum");
    assert_eq!(fs::read_dir(dir.join("converted")).unwrap().count(), 2);

    let invalid_output = OsStr::from_bytes(b"converted-\xff");
    fs::create_dir(dir.join(invalid_output)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(dir)
        .args(["import-batch", "first.zpl", "-o"])
        .arg(invalid_output)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["results"][0]["error"]
            .as_str()
            .unwrap()
            .contains("valid UTF-8")
    );
    assert_eq!(fs::read_dir(dir.join(invalid_output)).unwrap().count(), 0);
}

#[test]
fn explicit_literal_module_must_fit_and_strict_batch_reports_its_policy() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    let source = EDITABLE.replace(r#"<Merge src="never-open-this.csv"/>"#, "");
    let literal = source.replace(r#"field="carton"/>"#, r#"data="00001234567890"/>"#);
    fs::write(
        dir.join("oversize.glabels"),
        literal.replace(r#"module_width="0.5mm""#, r#"module_width="2mm""#),
    )
    .unwrap();
    let inspected = success(dir, &["inspect", "oversize.glabels", "--report"]);
    assert_eq!(inspected["migration"]["blocked"], true);
    assert!(
        inspected["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["code"] == "migration_required_symbol"
                    && item["location"] == "symbol"
                    && item["message"].as_str().unwrap().contains("quiet zones")
            })
    );
    let refused = run(
        dir,
        &["import", "oversize.glabels", "-o", "oversize.vellum"],
    );
    assert!(!refused.status.success());
    assert!(!dir.join("oversize.vellum").exists());

    let physical = source
        .replace(r#"<Field name="carton"/>"#, "00001234")
        .replace(r#"field="carton"/>"#, r#"data="00001234"/>"#)
        .replace(r#"module_width="0.5mm""#, r#"module_width="0.52mm""#);
    // At 203 DPI, rounding down to four dots fits 76 mm, but the physical
    // module width used by SVG and PDF requires 77.480 mm.
    fs::write(
        dir.join("vector-overflow.glabels"),
        physical.replace(r#"w="78mm""#, r#"w="76mm""#),
    )
    .unwrap();
    let refused = run(
        dir,
        &[
            "import",
            "vector-overflow.glabels",
            "--strict",
            "-o",
            "vector-overflow.vellum",
        ],
    );
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("77.480 mm"));
    assert!(!dir.join("vector-overflow.vellum").exists());

    let automatic = literal.replace(r#" module_width="0.5mm""#, "");
    fs::write(dir.join("automatic.glabels"), &automatic).unwrap();
    success(
        dir,
        &[
            "import",
            "automatic.glabels",
            "--strict",
            "-o",
            "automatic.vellum",
        ],
    );
    fs::write(
        dir.join("row.json"),
        r#"{"carton":{"type":"text","value":"TEST"}}"#,
    )
    .unwrap();
    success(
        dir,
        &[
            "compile",
            "automatic.vellum",
            "--data",
            "row.json",
            "-f",
            "png",
            "-o",
            "auto.png",
        ],
    );

    let unsupported = automatic.replace("</Objects>", r#"<Unmapped id="omitted"/></Objects>"#);
    fs::write(dir.join("lossy.glabels"), unsupported).unwrap();
    assert_eq!(
        success(dir, &["inspect", "lossy.glabels", "--report"])["migration"]["blocked"],
        false
    );
    fs::create_dir(dir.join("converted")).unwrap();
    let refused = run(
        dir,
        &[
            "import-batch",
            "lossy.glabels",
            "--strict",
            "-o",
            "converted",
        ],
    );
    assert_eq!(refused.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&refused.stdout).unwrap();
    let entry = &report["results"][0];
    assert_eq!(entry["migration"]["blocked"], true);
    assert_eq!(entry["error"], "strict import refused unsupported features");
    assert_eq!(fs::read_dir(dir.join("converted")).unwrap().count(), 0);
}
