use editor::{
    PresentationEdit as Edit,
    studio::{Output, Sample, Studio},
};
use formats::OutputFormat;
use ir::{FormField, RevisionPackage, Sha256Digest};

const LINES: &[u8] = include_bytes!("../../../qualification/f03/order-lines.vellum");
const RECORD: &[u8] = include_bytes!("../../../qualification/f03/order-lines.json");

fn field(title: &str, index: Option<usize>, variable: &str, label: &str) -> Edit {
    Edit::Save {
        title: title.into(),
        index,
        field: FormField {
            variable: variable.into(),
            label: label.into(),
        },
    }
}

#[test]
fn row_form_survives_preview_replacement_history_and_package_only_relocation() {
    let mut s = Studio::new(Sample::Carton).unwrap();
    s.import("order-lines.vellum", LINES, "", None).unwrap();
    s.output = Output::Package;
    let original = s.editor.template().clone();
    s.editor
        .edit_presentation(field("Order", None, "order_lines", "Lines"))
        .unwrap();
    s.save_defaults = false;
    s.set_variable("label_title", "OLD PREVIEW").unwrap();
    s.editor
        .edit_presentation(field("Order", None, "label_title", "Title"))
        .unwrap();
    let package = s.artifact().unwrap().bytes;
    s.history(false).unwrap();
    // One form edit on each stack; discard only the stale preview edit between them.
    s.load_preview_data(RECORD).unwrap();
    let record = s.editor.preview_record().clone();
    s.history(false).unwrap();
    assert_eq!(s.editor.template(), &original);
    assert_eq!(s.editor.preview_record(), &record);
    s.history(true).unwrap();
    s.history(true).unwrap();
    assert_eq!(s.editor.preview_record(), &record);
    assert_eq!(s.artifact().unwrap().bytes, package);

    let mut reopened = Studio::new(Sample::Bin).unwrap();
    reopened
        .import("relocated/lines.vpack", &package, "", None)
        .unwrap();
    assert!(reopened.editor.preview_record().is_empty());
    let mut expected = original;
    expected.operator_form = Some(ir::OperatorForm {
        title: "Order".into(),
        fields: vec![
            FormField {
                variable: "order_lines".into(),
                label: "Lines".into(),
            },
            FormField {
                variable: "label_title".into(),
                label: "Title".into(),
            },
        ],
    });
    assert_eq!(reopened.editor.template(), &expected);
    reopened.load_preview_data(RECORD).unwrap();
    assert_eq!(
        reopened.render(OutputFormat::Pdf).unwrap().bytes,
        s.render(OutputFormat::Pdf).unwrap().bytes
    );
}

#[test]
fn missing_row_fallback_refuses_form_creation_without_mutating_the_draft() {
    let mut label = ir::Template::from_json(LINES).unwrap();
    let fallback = label
        .elements
        .iter()
        .find_map(|element| match &element.content {
            ir::Content::RepeatRows { layout } => {
                layout.columns.iter().find_map(|c| c.style.fallback.first())
            }
            _ => None,
        })
        .unwrap();
    assert!(label.fonts.remove(fallback).is_some());
    let mut editor = editor::Editor::new(label.clone()).unwrap();
    editor.select(["detail"]).unwrap();
    let selection = editor.selection().clone();
    let record: ir::Record = serde_json::from_slice(RECORD).unwrap();
    editor.set_preview_record(record.clone()).unwrap();
    assert!(matches!(
        editor.edit_presentation(field("Order", None, "order_lines", "Lines")),
        Err(editor::EditError::Invalid(ir::Invalid::Font(_)))
    ));
    assert_eq!(editor.template(), &label);
    assert_eq!(editor.selection(), &selection);
    assert_eq!(editor.preview_record(), &record);
    assert!(!editor.can_undo() && !editor.can_redo());
}

#[test]
fn typed_carton_presentation_is_reversible_portable_and_independent_of_print_data() {
    let mut s = Studio::new(Sample::Carton).unwrap();
    s.output = Output::Package;
    let plain = s.artifact().unwrap().bytes;
    let printed = s.render(OutputFormat::Zpl).unwrap().bytes;
    s.save_defaults = false;
    s.set_variable("units", "17").unwrap();
    let record = s.editor.preview_record().clone();
    for edit in [
        field("Confirm carton", None, "order", "Order number"),
        field("Confirm carton", None, "units", "Units"),
    ] {
        s.editor.edit_presentation(edit).unwrap();
    }
    let before = s.artifact().unwrap().bytes;
    s.editor
        .edit_presentation(Edit::Move { from: 1, to: 0 })
        .unwrap();
    s.editor
        .edit_presentation(field("Confirm carton", Some(1), "route", "Dispatch route"))
        .unwrap();
    s.editor
        .edit_presentation(Edit::Rename("Verify shipment".into()))
        .unwrap();
    let after = s.artifact().unwrap().bytes;
    let diff = release_policy::diff_packages(&before, &after).unwrap();
    assert!(
        diff.form_changed
            && diff.layers.is_empty()
            && diff.variables.is_empty()
            && diff.assets.is_empty()
    );
    assert_ne!(
        diff.old_inventory.form_sha256,
        diff.new_inventory.form_sha256
    );
    let old = diff.old_inventory.form.unwrap();
    let new = diff.new_inventory.form.unwrap();
    assert_eq!(old.title, "Confirm carton");
    assert_eq!(new.title, "Verify shipment");
    assert_eq!(new.fields[0], old.fields[1]);
    assert_eq!(
        new.fields[1],
        FormField {
            variable: "route".into(),
            label: "Dispatch route".into()
        }
    );
    s.history(false).unwrap();
    for bad in [
        field("Bad", Some(1), "units", "Duplicate"),
        field("Bad", None, "unknown", "Missing"),
        field("Bad", None, "order", " "),
        Edit::Rename("bad\nname".into()),
        Edit::Rename("x".repeat(257)),
    ] {
        assert!(s.editor.edit_presentation(bad).is_err());
    }
    s.history(true).unwrap();
    assert_eq!(s.artifact().unwrap().bytes, after);
    assert_eq!(s.editor.preview_record(), &record);
    let expected = RevisionPackage::reopen(&after, &Sha256Digest::of(&after)).unwrap();
    s.output = Output::Template;
    let editable = s.artifact().unwrap().bytes;
    for (path, bytes) in [
        ("new/carton.vellum", editable),
        ("relocated/carton.vpack", after),
    ] {
        let mut reopened = Studio::new(Sample::Bin).unwrap();
        reopened.import(path, &bytes, "", None).unwrap();
        assert_eq!(reopened.editor.template(), &expected);
        assert_eq!(reopened.render(OutputFormat::Zpl).unwrap().bytes, printed);
    }
    s.editor.edit_presentation(Edit::Delete(0)).unwrap();
    assert_eq!(
        s.editor
            .template()
            .operator_form
            .as_ref()
            .unwrap()
            .fields
            .len(),
        1
    );
    s.editor.edit_presentation(Edit::Remove).unwrap();
    s.output = Output::Package;
    assert_eq!(s.artifact().unwrap().bytes, plain);
    s.history(false).unwrap();
    assert!(s.editor.template().operator_form.is_some());
    s.history(true).unwrap();
    assert_eq!(s.artifact().unwrap().bytes, plain);
}
