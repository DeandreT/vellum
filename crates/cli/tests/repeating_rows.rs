use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use ir::{Record, Value};

const LABEL: &[u8] = include_bytes!("../../../qualification/f03/order-lines.vellum");
const RECORD: &[u8] = include_bytes!("../../../qualification/f03/order-lines.json");

fn command(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> Output {
    let result = command(dir, args);
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result
}

#[test]
fn normal_package_and_compile_keep_visible_source_order_and_fixed_marks() {
    let workspace = tempfile::tempdir().unwrap();
    let dir = workspace.path();
    fs::write(dir.join("order-lines.vellum"), LABEL).unwrap();
    fs::write(dir.join("order-lines.json"), RECORD).unwrap();
    fs::create_dir(dir.join("relocated")).unwrap();
    ok(
        dir,
        &[
            "package",
            "order-lines.vellum",
            "-o",
            "relocated/order-lines.vpack",
        ],
    );
    let compile = |label: &str, data: &str, output: &str| {
        ok(
            dir,
            &[
                "compile", label, "--data", data, "--format", "svg", "-o", output,
            ],
        )
    };
    let original = compile("order-lines.vellum", "order-lines.json", "source.svg");
    let notes = String::from_utf8(original.stderr).unwrap();
    assert!(
        notes.contains("row_hidden") && notes.contains("000213"),
        "{notes}"
    );
    compile(
        "relocated/order-lines.vpack",
        "order-lines.json",
        "reopened.svg",
    );
    let source = fs::read_to_string(dir.join("source.svg")).unwrap();
    assert_eq!(
        source,
        fs::read_to_string(dir.join("reopened.svg")).unwrap()
    );

    let mut record: Record = serde_json::from_slice(RECORD).unwrap();
    let Some(Value::LookupTable(table)) = record.get_mut("order_lines") else {
        panic!("expected the F03 order lines");
    };
    assert_eq!(table.rows[0]["order_id"], Value::Text("000042".into()));
    assert_eq!(table.rows[1]["order_id"], Value::Text("000107".into()));
    assert_eq!(table.rows[2]["order_id"], Value::Text("000213".into()));
    table.rows.pop();
    fs::write(
        dir.join("visible.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    let visible = compile("order-lines.vellum", "visible.json", "visible.svg");
    assert!(
        !String::from_utf8(visible.stderr)
            .unwrap()
            .contains("row_hidden")
    );
    assert_eq!(source, fs::read_to_string(dir.join("visible.svg")).unwrap());

    let Some(Value::LookupTable(table)) = record.get_mut("order_lines") else {
        panic!("expected the F03 order lines");
    };
    table.rows.swap(0, 1);
    fs::write(
        dir.join("swapped.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    compile("order-lines.vellum", "swapped.json", "swapped.svg");
    let swapped = fs::read_to_string(dir.join("swapped.svg")).unwrap();
    assert_ne!(svg_layer(&source, "detail"), svg_layer(&swapped, "detail"));
    for mark in ["left-mark", "right-mark"] {
        assert_eq!(svg_layer(&source, mark), svg_layer(&swapped, mark));
    }

    let mut overflowing = ir::Template::from_json(LABEL).unwrap();
    let detail = &mut overflowing.elements[1];
    detail.bounds.height = ir::Length::new(8.0, ir::Unit::Mm).unwrap();
    fs::write(
        dir.join("overflow.vellum"),
        overflowing.canonical_json().unwrap(),
    )
    .unwrap();
    let refusal = command(
        dir,
        &[
            "compile",
            "overflow.vellum",
            "--data",
            "order-lines.json",
            "--format",
            "pdf",
            "-o",
            "overflow.pdf",
        ],
    );
    let error = String::from_utf8(refusal.stderr).unwrap();
    assert!(!refusal.status.success());
    assert!(
        error.contains("000107") && error.contains("exceeds the repeating row region"),
        "{error}"
    );
    assert!(!dir.join("overflow.pdf").exists());
}

fn svg_layer<'a>(svg: &'a str, id: &str) -> &'a str {
    svg.split_once(&format!("data-vellum-id=\"{id}\""))
        .unwrap()
        .1
        .split_once("</g>")
        .unwrap()
        .0
}
