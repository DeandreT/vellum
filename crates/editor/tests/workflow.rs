use editor::{Axis, EditError, Editor, SearchTarget, Snap};
use formats::{CompileOptions, ImportOptions, InputFormat, OutputFormat, import};
use ir::{Length, Point, Record, Template, Unit};

fn mm(value: f64) -> Length {
    Length::new(value, Unit::Mm).unwrap()
}

#[test]
fn editor_workflow_search_preview_snap_and_reversible_commands() {
    let imported = import(
        InputFormat::Vellum,
        include_bytes!("../../../examples/carton-4x6.vellum"),
        &ImportOptions::default(),
    )
    .unwrap();
    let mut editor = Editor::from_import(imported).unwrap();
    let original = editor.template().clone();
    let data: Record =
        serde_json::from_slice(include_bytes!("../../../examples/carton-data.json")).unwrap();
    editor.set_preview_record(data).unwrap();
    assert_eq!(
        editor.preview_value("destination").unwrap().as_deref(),
        Some("RNO DC-04")
    );
    assert!(
        editor
            .search("barcode sscc")
            .iter()
            .any(|hit| hit.target == SearchTarget::Element("sscc-barcode".into()))
    );
    assert!(
        editor
            .search("rno dc-04")
            .iter()
            .any(|hit| hit.property == "preview")
    );
    let preview = editor
        .compile_preview(OutputFormat::Svg, CompileOptions::default())
        .unwrap();
    assert!(
        std::str::from_utf8(&preview.bytes)
            .unwrap()
            .contains("SO-482613")
    );

    editor.select(["heading"]).unwrap();
    let snap = Snap {
        grid: Some(mm(2.0)),
        guide_tolerance: Some(mm(0.6)),
    };
    let delta = Point {
        x: mm(-0.9),
        y: mm(5.3),
    };
    let (predicted, guides) = editor.drag_preview(delta, snap).unwrap();
    assert_eq!(predicted.x, mm(-1.0));
    assert!(
        guides
            .iter()
            .any(|g| g.axis == Axis::X && g.coordinate == mm(5.0))
    );
    editor.drag(delta, snap).unwrap();
    assert_eq!(editor.template().elements[0].bounds.x, mm(5.0));
    let mut bounds = editor.template().elements[0].bounds;
    bounds.width = mm(71.6);
    editor.resize("heading", bounds, Some(mm(2.0))).unwrap();
    assert_eq!(editor.template().elements[0].bounds.width, mm(72.0));
    assert!(editor.can_undo() && !editor.can_redo());
    assert!(editor.undo().unwrap());
    assert!(editor.undo().unwrap());
    assert_eq!(editor.template(), &original);
    assert!(editor.redo().unwrap());
    assert_eq!(editor.template().elements[0].bounds.x, mm(5.0));
    editor.delete_selection().unwrap();
    assert!(!editor.can_redo());
    assert_eq!(
        editor.template().elements.len(),
        original.elements.len() - 1
    );
    assert!(editor.undo().unwrap());
    assert!(editor.selection().contains("heading"));
}

#[test]
fn failed_edits_and_import_diagnostics_do_not_alter_edit_history() {
    let mut editor = Editor::new(
        Template::from_json(include_bytes!("../../../examples/bin-location.vellum")).unwrap(),
    )
    .unwrap();
    let original = editor.template().clone();
    let mut bad_bounds = original.elements[0].bounds;
    bad_bounds.width = mm(0.0);
    assert!(matches!(
        editor.resize("zone", bad_bounds, None),
        Err(EditError::Invalid(_))
    ));
    assert_eq!(editor.template(), &original);
    assert!(!editor.can_undo());
    assert!(editor.insert(original.elements[0].clone()).is_err());
    assert_eq!(editor.template(), &original);

    let parsed = import(
        InputFormat::Zpl,
        b"^XA^MNY^FO40,50^FDDock^FS^XZ",
        &ImportOptions::default(),
    )
    .unwrap();
    let editor = Editor::from_import(parsed).unwrap();
    assert!(
        editor
            .import_diagnostics()
            .iter()
            .any(|item| item.location.contains("^MN"))
    );
}
