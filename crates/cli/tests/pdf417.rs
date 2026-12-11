use std::{fs, path::Path, process::Command};

use formats::{CompileOptions, OutputFormat, compile};
use ir::{Record, RevisionPackage, Template, Value as LabelValue};
use serde_json::Value;

const LABEL: &[u8] = include_bytes!("../../../examples/pdf417-utf8.vellum");
const DATA: &[u8] = include_bytes!("../../../examples/pdf417-utf8-data.json");
const PAYLOAD: &str = "000042 Café 箱";

#[test]
fn pdf417_round_trips_and_uses_shared_thermal_raster() {
    let label = Template::from_json(LABEL).unwrap();
    let reopened = RevisionPackage::new(&label).unwrap().verify().unwrap();
    assert_eq!(reopened, label);
    let record = serde_json::from_slice(DATA).unwrap();
    for format in [
        OutputFormat::Zpl,
        OutputFormat::Epl,
        OutputFormat::Tspl,
        OutputFormat::Cpcl,
    ] {
        let compiled = compile(&reopened, &record, format, CompileOptions::default()).unwrap();
        assert!(
            compiled
                .diagnostics
                .iter()
                .any(|tip| tip.code == "thermal_raster"),
            "{format:?}"
        );
    }
}

#[test]
#[ignore = "requires the independent ZXingReader 3.2 CLI on PATH"]
fn independently_decodes_pdf417_utf8_eci_and_byte_compaction() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    let label = dir.join("label.vellum");
    let data = dir.join("data.json");
    let png = dir.join("parcel.png");
    fs::write(&label, LABEL).unwrap();
    fs::write(&data, DATA).unwrap();
    let compiled = Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(dir)
        .args([
            "compile",
            "label.vellum",
            "--data",
            "data.json",
            "--format",
            "png",
        ])
        .args(["--dpi", "203", "-o", "parcel.png"])
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    let decoded = assert_decode(&png, PAYLOAD);
    // Level 2 contributes eight check codewords in the fixture's 7 × 4 grid.
    assert_eq!(decoded["ECLevel"], "28%");

    let template = Template::from_json(LABEL).unwrap();
    let png = dir.join("compaction.png");
    for payload in [
        "0",
        "00",
        "000",
        "0000",
        "00000",
        "000042",
        "00004200001",
        "é",
    ] {
        let record = Record::from([("payload".to_owned(), LabelValue::Text(payload.to_owned()))]);
        let compiled = compile(
            &template,
            &record,
            OutputFormat::Png,
            CompileOptions::default(),
        )
        .unwrap();
        fs::write(&png, compiled.bytes).unwrap();
        assert_decode(&png, payload);
    }
}

fn assert_decode(png: &Path, payload: &str) -> Value {
    let result = Command::new("ZXingReader")
        .args(["-formats", "PDF417", "-mode", "plain", "-json"])
        .arg(png)
        .output()
        .expect("ZXingReader 3.2 is required for the independent decode fixture");
    assert!(result.status.success(), "{result:?}");
    let decoded: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(decoded["Format"], "PDF417", "{payload:?}");
    assert_eq!(decoded["Identifier"], "]L2", "{payload:?}");
    assert_eq!(decoded["Text"], payload);
    assert!(
        decoded["TextECI"].as_str().unwrap().contains("\\000026"),
        "{decoded}"
    );
    decoded
}
