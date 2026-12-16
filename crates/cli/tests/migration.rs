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
fn preflight_checks_every_input_without_paths_or_output_files() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let good = dir.join("good.zpl");
    let bad = dir.join("bad.btw");
    fs::write(&good, GRAPHIC).unwrap();
    fs::write(&bad, b"not a layout").unwrap();
    let output = run(
        dir,
        &[
            "import-batch",
            good.to_str().unwrap(),
            bad.to_str().unwrap(),
            "--preflight",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains(dir.to_str().unwrap()));
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["blocked"], true);
    assert_eq!(report["results"][0]["blocked"], false);
    assert_eq!(report["results"][1]["input"], "bad.btw");
    assert_eq!(report["results"][1]["blocked"], true);
    assert!(
        !report["results"][1]["blockers"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    for args in [
        &["import", "good.zpl", "--preflight", "-o", "draft.vellum"][..],
        &["import-batch", "good.zpl", "--preflight", "-o", "."],
        &["import", "good.zpl", "--json"],
    ] {
        assert_eq!(run(dir, args).status.code(), Some(2));
    }
    assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
    assert_eq!(fs::read(&bad).unwrap(), b"not a layout");
}

#[test]
fn only_reviewed_substitute_entries_can_reach_conversion() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("label.btw"), b"not a layout").unwrap();
    let replacement = formats::workstation::carlito(700).unwrap();
    let path = dir.join("fonts.json");
    fs::write(
        &path,
        json!({"Original":{"substitute":replacement}}).to_string(),
    )
    .unwrap();
    let output = run(
        dir,
        &[
            "inspect",
            "label.btw",
            "--font-map",
            "fonts.json",
            "--preflight",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["results"][0]["proposed"]["Original"],
        json!(replacement)
    );
    assert!(report["results"][0]["blockers"].as_array().unwrap().len() >= 2);
    let args = [
        "import",
        "label.btw",
        "--font-map",
        "fonts.json",
        "-o",
        "draft.vellum",
    ];
    let refused = run(dir, &args);
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--allow-substitutes"));
    let approved = run(dir, &[args.as_slice(), &["--allow-substitutes"]].concat());
    assert!(!approved.status.success());
    assert!(!String::from_utf8_lossy(&approved.stderr).contains("--allow-substitutes"));
    fs::write(&path, r#"{"Original":"monospace","Original":"monospace"}"#).unwrap();
    assert!(String::from_utf8_lossy(&run(dir, &args).stderr).contains("once"));
    assert!(!dir.join("draft.vellum").exists());
}

#[test]
fn linked_copy_reopens_only_with_exact_bytes_and_renders_new_data() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let latin = include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf");
    let other = include_bytes!("../../../qualification/f03/fonts/VellumF03LatinBold.ttf");
    let id = formats::workstation::identify(latin).unwrap();
    let local = dir.join("private-name.ttf");
    fs::write(&local, latin).unwrap();
    let original=json!({
        "schema_version":2,"name":"Local label","stock":{"width":54,"height":43},
        "variables":{"code":{"kind":"text"}},
        "fonts":{(id.sha256.as_str()):{"identity":id,"substitute":false}},
        "font_uses":[{"object":"Code","requested":id.family,"weight":id.weight,"italic":id.italic,
            "digest":id.sha256,"specialized":false,"symbol_slot":null,"meaning":null,"monospace":false}],
        "elements":[{"id":"code","name":"Code","bounds":{"x":4,"y":4,"width":40,"height":10},
            "content":{"kind":"shaped_text","value":{"kind":"field","value":"code"},
                "style":{"size":4,"align":"left","direction":"auto","overflow":"error","font":id.sha256,"fallback":[]}}}]
    }).to_string();
    fs::write(dir.join("label.vellum"), &original).unwrap();
    let check = success(
        dir,
        &[
            "inspect",
            "label.vellum",
            "--preflight",
            "--json",
            "--font-file",
            "private-name.ttf",
        ],
    );
    assert_eq!(check["selected"][0], json!(id));
    assert_eq!(check["results"][0]["resources"][0]["status"], "exact");
    assert!(!check.to_string().contains("private-name"));
    success(
        dir,
        &[
            "package",
            "label.vellum",
            "--font-file",
            "private-name.ttf",
            "-o",
            "label.vpack",
        ],
    );
    fs::write(
        dir.join("fonts.json"),
        json!({(id.family.as_str()):{"linked":id}}).to_string(),
    )
    .unwrap();
    success(
        dir,
        &[
            "import",
            "label.vpack",
            "--font-map",
            "fonts.json",
            "--font-file",
            "private-name.ttf",
            "-o",
            "copy.vellum",
        ],
    );
    let saved = fs::read_to_string(dir.join("copy.vellum")).unwrap();
    assert!(!saved.contains("private-name"));
    assert!(!saved.contains("\"data\""));
    for (value, name) in [("000042", "first.png"), ("000107", "next.png")] {
        fs::write(
            dir.join("row.json"),
            json!({"code":{"type":"text","value":value}}).to_string(),
        )
        .unwrap();
        success(
            dir,
            &[
                "compile",
                "copy.vellum",
                "--font-file",
                "private-name.ttf",
                "--data",
                "row.json",
                "-f",
                "png",
                "-o",
                name,
            ],
        );
    }
    assert_ne!(
        fs::read(dir.join("first.png")).unwrap(),
        fs::read(dir.join("next.png")).unwrap()
    );
    fs::write(&local, other).unwrap();
    let compile = [
        "compile",
        "label.vpack",
        "--font-file",
        "private-name.ttf",
        "--data",
        "row.json",
        "-f",
        "png",
        "-o",
        "refused.png",
    ];
    assert!(!run(dir, &compile).status.success());
    fs::remove_file(local).unwrap();
    assert!(!run(dir, &compile).status.success());
    assert!(!dir.join("refused.png").exists());
    assert_eq!(
        fs::read_to_string(dir.join("label.vellum")).unwrap(),
        original
    );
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

#[test]
fn explicitly_mapped_svg_artwork_renders_identically_after_package_relocation() {
    let source = tempfile::tempdir().unwrap();
    let dir = source.path();
    let relocated = tempfile::tempdir().unwrap();
    let draw_png = r#"<svg width="1in" height="1in" viewBox="0 0 20 20">
      <rect width="10" height="20"/>
    </svg>"#;
    fs::write(dir.join("asset.svg"), draw_png).unwrap();
    success(dir, &["import", "asset.svg", "-o", "asset.vellum"]);
    success(
        dir,
        &["compile", "asset.vellum", "-f", "png", "-o", "asset.png"],
    );
    let svg = r#"<svg width="10cm" height="10cm" viewBox="0 0 100 100">
      <image id="logo" href="asset.png" x="5" y="10" width="20" height="20"/>
    </svg>"#;
    fs::write(dir.join("label.svg"), svg).unwrap();
    let report = success(dir, &["inspect", "label.svg", "--report"]);
    assert_eq!(report["migration"]["blocked"], true);
    assert_eq!(
        report["migration"]["diagnostics"][0]["code"],
        "migration_required_artwork"
    );
    assert_eq!(report["migration"]["diagnostics"][0]["location"], "logo");
    let refused = run(dir, &["import", "label.svg", "-o", "label.vellum"]);
    assert!(!refused.status.success());
    assert!(!dir.join("label.vellum").exists());

    let remote_key = "https://example.invalid/original.png";
    fs::create_dir(dir.join("maps")).unwrap();
    fs::write(
        dir.join("maps/labels.json"),
        json!({(remote_key): "../asset.png"}).to_string(),
    )
    .unwrap();
    let attributes = r#"x="5" y="10" width="20" height="20""#;
    let inline_geometry = r#"style="x:5px;y:10px;width:20px;height:20px""#;
    let css_only = svg
        .replace("asset.png", remote_key)
        .replace(attributes, inline_geometry);
    fs::write(dir.join("css-only.svg"), &css_only).unwrap();
    let report = success(
        dir,
        &[
            "inspect",
            "css-only.svg",
            "--asset-map",
            "maps/labels.json",
            "--report",
        ],
    );
    let expected_bounds = json!({"x": 5.0, "y": 10.0, "width": 20.0, "height": 20.0});
    assert_eq!(report["template"]["elements"][0]["bounds"], expected_bounds);

    fs::write(
        dir.join("zero.svg"),
        svg.replace(attributes, r#"style="x:5px;y:10px;width:0;height:20px""#),
    )
    .unwrap();
    let empty = success(
        dir,
        &[
            "import",
            "zero.svg",
            "--strict",
            "--report",
            "-o",
            "zero.vellum",
        ],
    );
    assert_eq!(empty["migration"]["objects"], json!([]));
    assert_eq!(
        empty["migration"]["diagnostics"][0]["code"],
        "svg_empty_image"
    );

    let conflicting = css_only.replace(
        inline_geometry,
        &format!(r#"x="99" y="99" width="1" height="2" {inline_geometry}"#),
    );
    fs::write(dir.join("label.svg"), conflicting).unwrap();
    let mapped = success(
        dir,
        &[
            "import",
            "label.svg",
            "--asset-map",
            "maps/labels.json",
            "--strict",
            "--report",
            "-o",
            "label.vellum",
        ],
    );
    assert_eq!(mapped["migration"]["origin"], "rendered_capture");
    let object = &mapped["migration"]["objects"][0];
    assert_eq!(object["treatment"], "placed_artwork");
    assert_eq!(object["fields"], json!([]));
    let diagnostic = &mapped["migration"]["diagnostics"][0];
    assert_eq!(diagnostic["code"], "svg_embedded_asset");
    let hash = ir::Sha256Digest::of(&fs::read(dir.join("asset.png")).unwrap());
    assert!(
        diagnostic["message"]
            .as_str()
            .unwrap()
            .contains(hash.as_str())
    );

    success(dir, &["package", "label.vellum", "-o", "label.vpack"]);
    let template = success(dir, &["inspect", "label.vpack"]);
    let image = &template["template"]["elements"][0];
    assert_eq!(image["bounds"], expected_bounds);
    assert_eq!(image["content"]["width"], 203);
    assert_eq!(image["content"]["grayscale"][0], 0);
    assert_eq!(image["content"]["grayscale"][202], 255);
    success(
        dir,
        &["compile", "label.vpack", "-f", "png", "-o", "before.png"],
    );
    let expected = fs::read(dir.join("before.png")).unwrap();
    fs::copy(
        dir.join("label.vpack"),
        relocated.path().join("relocated.vpack"),
    )
    .unwrap();
    source.close().unwrap();

    success(
        relocated.path(),
        &["compile", "relocated.vpack", "-f", "png", "-o", "after.png"],
    );
    assert_eq!(
        fs::read(relocated.path().join("after.png")).unwrap(),
        expected
    );
}

#[test]
fn explicit_font_and_stock_maps_reopen_without_source_dependencies() {
    const LABEL: &str = include_str!("fixtures/font-stock-label.xml");
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fs::write(dir.join("source.glabels"), LABEL).unwrap();
    let original = success(dir, &["inspect", "source.glabels", "--report"]);
    assert_eq!(original["migration"]["blocked"], true);
    let font = &original["migration"]["diagnostics"][0];
    assert_eq!(font["code"], "migration_required_font");
    assert_eq!(font["location"], "caption");

    let stock = &original["template"]["stock"];
    let target = json!({
        "width": 101.6, "height": 76.2, "gap": 2.0,
        "margins": {"top": 4.0, "right": 4.0, "bottom": 4.0, "left": 4.0}
    });
    fs::write(
        dir.join("stock.json"),
        json!({"from": stock, "to": target}).to_string(),
    )
    .unwrap();
    let refused = run(
        dir,
        &[
            "import",
            "source.glabels",
            "--stock-map",
            "stock.json",
            "-o",
            "refused.vellum",
        ],
    );
    assert_eq!(refused.status.code(), Some(1));
    assert!(!dir.join("refused.vellum").exists());

    fs::write(
        dir.join("fonts.json"),
        r#"{"Legacy Warehouse Sans":"monospace"}"#,
    )
    .unwrap();
    for (name, replacement, detail) in [
        (
            "small",
            json!({"from":stock, "to":{"width":70.0,"height":76.2}}),
            "replacement stock edge",
        ),
        (
            "wrong",
            json!({"from":{"width":120.0,"height":100.0}, "to":target}),
            "does not match",
        ),
    ] {
        let map = format!("{name}.json");
        let output = format!("{name}.vellum");
        fs::write(dir.join(&map), replacement.to_string()).unwrap();
        let refused = run(
            dir,
            &[
                "import",
                "source.glabels",
                "--font-map",
                "fonts.json",
                "--stock-map",
                &map,
                "-o",
                &output,
            ],
        );
        assert_eq!(refused.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&refused.stderr).contains(detail));
        assert!(!dir.join(output).exists());
    }
    let mapped = success(
        dir,
        &[
            "import",
            "source.glabels",
            "--font-map",
            "fonts.json",
            "--stock-map",
            "stock.json",
            "--strict",
            "--report",
            "-o",
            "remapped.vellum",
        ],
    );
    assert_eq!(mapped["migration"]["blocked"], false);
    let diagnostics = mapped["migration"]["diagnostics"].as_array().unwrap();
    assert!(diagnostics.iter().any(|item| {
        item["code"] == "migration_font_mapped"
            && item["location"] == "caption"
            && item["message"]
                .as_str()
                .unwrap()
                .contains("Legacy Warehouse Sans")
    }));
    assert!(
        diagnostics
            .iter()
            .any(|item| item["code"] == "migration_stock_mapped")
    );
    assert_eq!(
        fs::read_to_string(dir.join("source.glabels")).unwrap(),
        LABEL
    );

    success(dir, &["package", "remapped.vellum", "-o", "remapped.vpack"]);
    let reopened = tempfile::tempdir().unwrap();
    fs::copy(
        dir.join("remapped.vpack"),
        reopened.path().join("remapped.vpack"),
    )
    .unwrap();
    fixture.close().unwrap();
    let dir = reopened.path();
    let inspection = success(dir, &["inspect", "remapped.vpack"]);
    let converted = &inspection["template"];
    assert_eq!(converted["stock"]["width"], 101.6);
    assert_eq!(converted["stock"]["height"], 76.2);
    assert_eq!(converted["stock"]["gap"], 2.0);
    assert_eq!(converted["stock"]["margins"], target["margins"]);
    assert_eq!(converted["elements"], original["template"]["elements"]);
    success(
        dir,
        &[
            "compile",
            "remapped.vpack",
            "-f",
            "svg",
            "-o",
            "reopened.svg",
        ],
    );
    let svg = fs::read_to_string(dir.join("reopened.svg")).unwrap();
    assert!(svg.contains(r#"viewBox="0 0 101.6 76.2""#));
    assert!(svg.contains(r#"font-family="monospace""#));
    assert!(svg.contains(">RECEIVING 000042</text>"));
}

#[test]
fn stock_mapping_checks_transformed_line_footprint() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    let source = r#"<Glabels-document>
      <Template><Label-rectangle id="0" width="120mm" height="100mm"/></Template>
      <Objects id="0"><Object-line id="edge" x="80mm" y="30mm" dx="-20mm" dy="10mm"
                rotation="180" line_width="1pt"/></Objects>
    </Glabels-document>"#;
    fs::write(dir.join("line.glabels"), source).unwrap();
    let original = success(dir, &["inspect", "line.glabels"]);
    for (name, width) in [("narrow", 90), ("fitting", 105)] {
        fs::write(
            dir.join(format!("{name}.json")),
            json!({"from": original["template"]["stock"], "to": {"width": width, "height": 100}})
                .to_string(),
        )
        .unwrap();
    }
    let failure = run(
        dir,
        &[
            "import",
            "line.glabels",
            "--stock-map",
            "narrow.json",
            "-o",
            "narrow.vellum",
        ],
    );
    assert_eq!(failure.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&failure.stderr).contains("migration blocked at edge"));
    assert!(!dir.join("narrow.vellum").exists());

    success(
        dir,
        &[
            "import",
            "line.glabels",
            "--stock-map",
            "fitting.json",
            "--strict",
            "-o",
            "fitting.vellum",
        ],
    );
    let control = success(dir, &["inspect", "fitting.vellum"]);
    assert_eq!(control["template"]["stock"]["width"], 105.0);
    assert_eq!(
        control["template"]["elements"],
        original["template"]["elements"]
    );
    assert_eq!(
        fs::read_to_string(dir.join("line.glabels")).unwrap(),
        source
    );
}

#[test]
fn explicitly_named_monospace_requires_a_map_but_unnamed_fonts_keep_the_default() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    let source = include_str!("fixtures/font-stock-label.xml");
    let named = source.replace("Legacy Warehouse Sans", "Monospace");
    fs::write(dir.join("named.glabels"), &named).unwrap();
    let refusal = run(
        dir,
        &[
            "import",
            "named.glabels",
            "--strict",
            "-o",
            "refused.vellum",
        ],
    );
    assert_eq!(refusal.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refusal.stderr).contains("requires an explicit font map"));
    assert!(!dir.join("refused.vellum").exists());
    fs::write(dir.join("fonts.json"), r#"{"Monospace":"monospace"}"#).unwrap();
    let mapped = success(
        dir,
        &[
            "import",
            "named.glabels",
            "--font-map",
            "fonts.json",
            "--strict",
            "--report",
            "-o",
            "named.vellum",
        ],
    );
    assert!(
        mapped["migration"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["code"] == "migration_font_mapped"
                    && item["message"]
                        .as_str()
                        .unwrap()
                        .contains("source font \"Monospace\"")
            })
    );
    let absent = source.replace(r#"font_family="Legacy Warehouse Sans" "#, "");
    fs::write(dir.join("default.glabels"), absent).unwrap();
    success(
        dir,
        &[
            "import",
            "default.glabels",
            "--strict",
            "-o",
            "default.vellum",
        ],
    );
}
