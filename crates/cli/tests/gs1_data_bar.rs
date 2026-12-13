use std::{fs, process::Command};

use formats::{CompileOptions, OutputFormat, compile};
use ir::{Content, Length, Record, RevisionPackage, Template, Unit};
use serde_json::{Value, json};

const LABEL: &[u8] = include_bytes!("../../../examples/gs1-data-bar.vellum");
const DATA: &[u8] = include_bytes!("../../../examples/gs1-data-bar-data.json");
const GTIN: &str = "(01)00012345600012";
const EXPANDED: &str = "(01)00012345600012(10)L0042(17)271231(21)000042";
const COMPOSITE: &str = "(01)00012345600012(17)271231";
const PROFILES: [(&str, &str, &str, &str); 4] = [
    (
        "gs1_data_bar_omnidirectional",
        "DataBar Omni",
        GTIN,
        "0100012345600012",
    ),
    (
        "gs1_data_bar_limited",
        "DataBar Limited",
        GTIN,
        "0100012345600012",
    ),
    (
        "gs1_data_bar_expanded",
        "DataBar Expanded",
        EXPANDED,
        "010001234560001210L0042\u{1d}1727123121000042",
    ),
    (
        "gs1_data_bar_omni_composite_a",
        "DataBar Omni",
        COMPOSITE,
        "0100012345600012",
    ),
];

fn label_bytes(profile: &str) -> Vec<u8> {
    let mut fixture: Value = serde_json::from_slice(LABEL).unwrap();
    let element = &mut fixture["elements"][0];
    let ais = element["content"]["value"]["value"].as_array_mut().unwrap();
    match profile {
        "gs1_data_bar_expanded" => {}
        "gs1_data_bar_omni_composite_a" => {
            ais.retain(|field| matches!(field["ai"].as_str(), Some("01" | "17")));
            element["bounds"]["height"] = json!(21);
        }
        _ => ais.truncate(1),
    }
    element["content"]["style"]["symbology"] = json!(profile);
    serde_json::to_vec(&fixture).unwrap()
}

#[test]
fn data_bar_reopens_and_rasterizes_the_validated_geometry() {
    let record: Record = serde_json::from_slice(DATA).unwrap();
    for (profile, _, caption, _) in PROFILES {
        let label = Template::from_json(&label_bytes(profile)).unwrap();
        let mut reopened = RevisionPackage::new(&label).unwrap().verify().unwrap();
        assert_eq!(reopened, label);
        let svg = compile(
            &reopened,
            &record,
            OutputFormat::Svg,
            CompileOptions::default(),
        )
        .unwrap();
        assert!(String::from_utf8(svg.bytes).unwrap().contains(caption));

        let Content::Barcode { style, .. } = &mut reopened.elements[0].content else {
            panic!("expected a barcode fixture");
        };
        style.human_readable = false;
        for format in [
            OutputFormat::Zpl,
            OutputFormat::Epl,
            OutputFormat::Tspl,
            OutputFormat::Cpcl,
        ] {
            let result = compile(&reopened, &record, format, CompileOptions::default()).unwrap();
            assert!(
                result
                    .diagnostics
                    .iter()
                    .any(|d| d.code == "thermal_raster"),
                "{profile} {format:?}"
            );
        }
        reopened.elements[0].bounds.height = Length::new(3.0, Unit::Mm).unwrap();
        assert!(
            compile(
                &reopened,
                &record,
                OutputFormat::Png,
                CompileOptions::default()
            )
            .is_err()
        );
    }
}

#[test]
#[ignore = "requires the independent ZXingReader 3.2 CLI on PATH"]
fn independently_decodes_the_exact_data_bar_payloads() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fs::write(dir.join("data.json"), DATA).unwrap();
    for (profile, format, _, wire) in PROFILES {
        fs::write(dir.join("item.vellum"), label_bytes(profile)).unwrap();
        let image = format!("{profile}.png");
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
            .args(["--dpi", "203", "-o", &image])
            .output()
            .unwrap();
        assert!(compiled.status.success(), "{profile}: {compiled:?}");
        let result = Command::new("ZXingReader")
            .current_dir(dir)
            .args(["-formats", format, "-mode", "plain", "-json", &image])
            .output()
            .expect("ZXingReader 3.2 is required");
        assert!(result.status.success(), "{profile}: {result:?}");
        let decoded: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(decoded["Format"], format);
        assert_eq!(decoded["Identifier"], "]e0");
        assert_eq!(decoded["Text"], wire);
    }
}
