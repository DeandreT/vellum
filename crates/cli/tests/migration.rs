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
