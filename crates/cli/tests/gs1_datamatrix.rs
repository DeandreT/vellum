use std::{fs, path::Path, process::Command};

use formats::{CompileOptions, OutputFormat, compile};
use ir::{Content, Expr, Length, Record, RevisionPackage, Template, Unit};
use serde_json::Value;

const LABEL: &[u8] = include_bytes!("../../../examples/gs1-datamatrix.vellum");
const DATA: &[u8] = include_bytes!("../../../examples/gs1-datamatrix-data.json");
const HRI: &str = "(01)00012345600012(10)L0042(17)271231(21)000042";
const SCANNER_DATA: &str = "010001234560001210L0042\x1d1727123121000042";

#[test]
fn trade_item_round_trips_and_exports_with_shared_geometry() {
    let template = Template::from_json(LABEL).unwrap();
    let record = serde_json::from_slice(DATA).unwrap();
    let package = RevisionPackage::new(&template).unwrap();
    let reopened = package.verify().unwrap();
    assert_eq!(reopened, template);

    for (format, prefix) in [
        (OutputFormat::Zpl, &b"^XA"[..]),
        (OutputFormat::Epl, b"N\r\n"),
        (OutputFormat::Tspl, b"SIZE "),
        (OutputFormat::Cpcl, b"! 0 "),
        (OutputFormat::Svg, b"<svg "),
        (OutputFormat::Html, b"<!doctype html>"),
        (OutputFormat::Pdf, b"%PDF-"),
        (OutputFormat::Png, b"\x89PNG\r\n\x1a\n"),
    ] {
        let output = compile(&reopened, &record, format, CompileOptions::default()).unwrap();
        assert!(output.bytes.starts_with(prefix), "{format:?}");
        if matches!(format, OutputFormat::Svg | OutputFormat::Html) {
            assert!(String::from_utf8(output.bytes).unwrap().contains(HRI));
        }
        if matches!(
            format,
            OutputFormat::Zpl | OutputFormat::Epl | OutputFormat::Tspl | OutputFormat::Cpcl
        ) {
            assert!(
                output
                    .diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.code == "thermal_raster"),
                "{format:?} must preserve the GS1 module matrix as a graphic"
            );
        }
    }
}

#[test]
fn trade_item_rejects_invalid_associations_and_impossible_fit() {
    let original = Template::from_json(LABEL).unwrap();
    let record: Record = serde_json::from_slice(DATA).unwrap();
    for (input, reason) in [
        ("(10)L0042", "requires a GTIN in (01)"),
        ("(01)00012345600012(37)2", "not supported by"),
        ("(01)00012345600013", "incorrect check digit"),
        ("(01)00012345600012(17)271332", "invalid YYMMDD date"),
        ("(01)00012345600012(10)L\x1d42", "invalid GS1 characters"),
        ("(01)00012345600012(21)1(21)2", "duplicate"),
        ("(01)00012345600012(99)1", "not supported by"),
        (
            "(01)00012345600012(89)1",
            "unsupported GS1 application identifier",
        ),
    ] {
        let mut template = original.clone();
        let Content::Barcode { value, .. } = &mut template.elements[0].content else {
            panic!("expected trade item barcode");
        };
        *value = Expr::Literal(input.into());
        let error = compile(
            &template,
            &record,
            OutputFormat::Zpl,
            CompileOptions::default(),
        )
        .unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }

    let mut template = original.clone();
    template.elements[0].bounds.width = Length::new(8.0, Unit::Mm).unwrap();
    let error = compile(
        &template,
        &record,
        OutputFormat::Png,
        CompileOptions::default(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("barcode and quiet zones"));

    let mut template = original;
    let Content::Barcode { style, .. } = &mut template.elements[0].content else {
        panic!("expected trade item barcode");
    };
    style.module = Length::new(0.04, Unit::Mm).unwrap();
    let error = compile(
        &template,
        &record,
        OutputFormat::Zpl,
        CompileOptions::default(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("smaller than one target dot"));
}

#[test]
#[ignore = "requires the independent ZXingReader 3.2 CLI on PATH"]
fn independently_decodes_gs1_png_and_thermal_raster() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fs::write(dir.join("item.vellum"), LABEL).unwrap();
    fs::write(dir.join("item-data.json"), DATA).unwrap();
    for (format, output) in [("png", "item.png"), ("zpl", "item.zpl")] {
        let status = Command::new(env!("CARGO_BIN_EXE_vellum"))
            .current_dir(dir)
            .args([
                "compile",
                "item.vellum",
                "--data",
                "item-data.json",
                "--format",
                format,
            ])
            .args(["--dpi", "203", "-o", output])
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
    }
    let zpl = fs::read_to_string(dir.join("item.zpl")).unwrap();
    fs::write(dir.join("thermal.pgm"), zpl_graphic_as_pgm(&zpl)).unwrap();
    for image in ["item.png", "thermal.pgm"] {
        let result = zxing(&dir.join(image));
        assert_eq!(result["Identifier"], "]d2", "{image}");
        assert_eq!(result["Format"], "Data Matrix", "{image}");
        assert_eq!(result["Text"], SCANNER_DATA, "{image}");
        assert_eq!(result["HRI"], HRI, "{image}");
    }

    let ordinary = String::from_utf8(LABEL.to_vec())
        .unwrap()
        .replace("gs1_data_matrix", "data_matrix");
    let template = Template::from_json(ordinary.as_bytes()).unwrap();
    let record = serde_json::from_slice(DATA).unwrap();
    let output = compile(
        &template,
        &record,
        OutputFormat::Png,
        CompileOptions::default(),
    )
    .unwrap();
    let ordinary = dir.join("ordinary.png");
    fs::write(&ordinary, output.bytes).unwrap();
    let result = zxing(&ordinary);
    assert_eq!(result["Identifier"], "]d1");
    assert_eq!(result["Text"], HRI);
}

fn zxing(path: &Path) -> Value {
    let result = Command::new("ZXingReader")
        .args(["-formats", "DataMatrix", "-mode", "plain", "-json"])
        .arg(path)
        .output()
        .expect("ZXingReader 3.2 is required for the independent decode fixture");
    assert!(result.status.success(), "{:?}: {result:?}", path);
    serde_json::from_slice(&result.stdout).unwrap()
}

fn zpl_graphic_as_pgm(zpl: &str) -> Vec<u8> {
    // The 90 × 28 mm specimen is emitted as one uncompressed packed graphic.
    assert!(zpl.contains("^PW719^LL224"));
    let [graphic]: [_; 1] = zpl
        .lines()
        .filter_map(|line| line.strip_prefix("^FO0,0^GFA,20160,20160,90,"))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let hex = graphic.strip_suffix("^FS").unwrap();
    assert_eq!(hex.len(), 2 * 90 * 224);
    let header = b"P5\n720 224\n255\n";
    let mut pgm = header.to_vec();
    for hex_pair in hex.as_bytes().as_chunks::<2>().0 {
        let packed = u8::from_str_radix(std::str::from_utf8(hex_pair).unwrap(), 16).unwrap();
        pgm.extend(
            (0..8)
                .rev()
                .map(|bit| if packed & (1 << bit) == 0 { 255 } else { 0 }),
        );
    }
    let pixels = &pgm[header.len()..];
    // The 2 mm origin rounds to 16 dots; the 0.48 mm module adds a four-dot quiet zone.
    assert!(pixels[..20 * 720].iter().all(|&pixel| pixel == 255));
    assert_eq!(
        &pixels[20 * 720 + 16..20 * 720 + 24],
        &[255, 255, 255, 255, 0, 0, 0, 0]
    );
    pgm
}
