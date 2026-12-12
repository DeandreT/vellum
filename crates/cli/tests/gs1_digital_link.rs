use std::{fs, process::Command};

use formats::{CompileOptions, OutputFormat, compile};
use ir::{Content, Record, RevisionPackage, Template};
use serde_json::Value;

const LABEL: &[u8] = include_bytes!("../../../examples/gs1-digital-link.vellum");
const DATA: &[u8] = include_bytes!("../../../examples/gs1-digital-link-data.json");
const HRI: &str = "(01)00012345600012(22)002(10)L/0042(21)000042(17)271231";
const URI: &str = "https://labels.example/01/00012345600012/22/002/10/L%2F0042/21/000042?17=271231";

#[test]
fn digital_link_uses_the_shared_renderer_and_survives_reopen() {
    let label = Template::from_json(LABEL).unwrap();
    let revision = RevisionPackage::new(&label).unwrap().verify().unwrap();
    let record: Record = serde_json::from_slice(DATA).unwrap();
    assert_eq!(revision, label);
    let svg = compile(
        &revision,
        &record,
        OutputFormat::Svg,
        CompileOptions::default(),
    )
    .unwrap();
    assert!(String::from_utf8(svg.bytes).unwrap().contains(HRI));

    // Without a caption there is still no native printer rewrite of the URI.
    let mut label = revision;
    let Content::Barcode { style, .. } = &mut label.elements[0].content else {
        panic!("expected Digital Link barcode");
    };
    style.human_readable = false;
    for format in [
        OutputFormat::Zpl,
        OutputFormat::Epl,
        OutputFormat::Tspl,
        OutputFormat::Cpcl,
    ] {
        let output = compile(&label, &record, format, CompileOptions::default()).unwrap();
        assert!(
            output
                .diagnostics
                .iter()
                .any(|tip| tip.code == "thermal_raster"),
            "{format:?}"
        );
    }
}

#[test]
#[ignore = "requires the independent ZXingReader 3.2 CLI on PATH"]
fn independently_decodes_the_exact_digital_link_uri() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fs::write(dir.join("item.vellum"), LABEL).unwrap();
    fs::write(dir.join("data.json"), DATA).unwrap();
    let compiled = Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(dir)
        .args([
            "compile",
            "item.vellum",
            "--data",
            "data.json",
            "--format",
            "png",
        ])
        .args(["--dpi", "203", "-o", "item.png"])
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{:?}", compiled);
    let result = Command::new("ZXingReader")
        .current_dir(dir)
        .args(["-formats", "QRCode", "-mode", "plain", "-json", "item.png"])
        .output()
        .expect("ZXingReader 3.2 is required for the independent decode fixture");
    assert!(result.status.success(), "{result:?}");
    let decoded: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(decoded["Format"], "QR Code");
    assert_eq!(decoded["Identifier"], "]Q1");
    assert_eq!(decoded["Text"], URI);
}
