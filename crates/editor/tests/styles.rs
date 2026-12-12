use editor::studio::{Sample, Studio, styles::StyleSlot};
use formats::OutputFormat;
use ir::{Content, REPEATING_ROWS_SCHEMA_VERSION, Template};

const LABEL: &[u8] = include_bytes!("../../../qualification/f03/order-lines.vellum");
const RECORD: &[u8] = include_bytes!("../../../qualification/f03/order-lines.json");

#[test]
fn locked_row_style_refusal_preserves_form_history_and_package_metadata() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    studio.import("lines.vellum", LABEL, "", None).unwrap();
    studio.editor.select(["detail"]).unwrap();
    studio.copy_style(StyleSlot::Column(1)).unwrap();
    studio.editor.set_selection_locked(true).unwrap();
    studio.editor.select(["left-mark", "right-mark"]).unwrap();
    studio.editor.group_selection().unwrap();
    studio.editor.select(["detail"]).unwrap();
    studio
        .editor
        .edit_presentation(editor::PresentationEdit::Save {
            title: "Order".into(),
            index: None,
            field: ir::FormField {
                variable: "order_lines".into(),
                label: "Items".into(),
            },
        })
        .unwrap();
    let expected = studio.editor.template().clone();
    studio.history(false).unwrap();
    studio.load_preview_data(RECORD).unwrap();
    let before = studio.editor.template().clone();
    assert!(matches!(
        studio.apply_style(StyleSlot::Column(0)),
        Err(editor::studio::StudioError::Editor(
            editor::EditError::LockedLayer(_)
        ))
    ));
    assert_eq!(studio.editor.template(), &before);
    studio.history(true).unwrap();
    assert_eq!(studio.revision().unwrap().verify().unwrap(), expected);
}

#[test]
fn identical_column_style_restores_only_the_missing_fallback_in_one_edit() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    studio.import("source.vellum", LABEL, "", None).unwrap();
    studio.editor.select(["detail"]).unwrap();
    let slot = StyleSlot::Column(1);
    studio.copy_style(slot).unwrap();
    studio
        .editor
        .edit_presentation(editor::PresentationEdit::Save {
            title: "Order".into(),
            index: None,
            field: ir::FormField {
                variable: "order_lines".into(),
                label: "Items".into(),
            },
        })
        .unwrap();
    let complete = studio.revision().unwrap();
    let mut destination = studio.editor.template().clone();
    let Content::RepeatRows { layout } = &studio.selected().unwrap().content else {
        panic!("expected the F03 table");
    };
    assert!(
        destination
            .fonts
            .remove(&layout.columns[1].style.fallback[0])
            .is_some()
    );
    studio
        .import(
            "missing.vellum",
            &destination.canonical_json().unwrap(),
            "",
            None,
        )
        .unwrap();
    studio.editor.select(["detail"]).unwrap();
    assert!(studio.revision().is_err());
    studio.editor.set_selection_locked(true).unwrap();
    let locked = studio.editor.template().clone();
    assert!(matches!(
        studio.apply_style(slot),
        Err(editor::studio::StudioError::Editor(
            editor::EditError::LockedLayer(_)
        ))
    ));
    assert_eq!(studio.editor.template(), &locked);
    studio.history(false).unwrap();
    assert_eq!(studio.editor.template(), &destination);

    studio.apply_style(slot).unwrap();
    assert_eq!(studio.revision().unwrap(), complete);
    studio.apply_style(slot).unwrap();
    studio.history(false).unwrap();
    assert_eq!(studio.editor.template(), &destination);
    assert!(studio.revision().is_err());
    studio.history(true).unwrap();
    assert_eq!(studio.revision().unwrap(), complete);
}

#[test]
fn reusing_a_column_style_carries_assets_and_changes_only_typography() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    studio.import("source.vellum", LABEL, "", None).unwrap();
    studio.load_preview_data(RECORD).unwrap();
    studio.editor.select(["detail"]).unwrap();
    let original = studio.revision().unwrap();
    let expected_pdf = studio.render(OutputFormat::Pdf).unwrap();
    studio.copy_style(StyleSlot::Column(1)).unwrap();
    assert_eq!(studio.revision().unwrap().manifest(), original.manifest());

    let mut destination = Template::from_json(LABEL).unwrap();
    let detail = destination
        .elements
        .iter_mut()
        .find(|element| element.id == "detail")
        .unwrap();
    let Content::RepeatRows { layout } = &mut detail.content else {
        panic!("expected the F03 table");
    };
    let removed = std::mem::take(&mut layout.columns[1].style.fallback);
    for font in removed {
        destination.fonts.remove(&font);
    }
    studio
        .import(
            "destination.vellum",
            &destination.canonical_json().unwrap(),
            "",
            None,
        )
        .unwrap();
    studio.load_preview_data(RECORD).unwrap();
    studio.editor.select(["detail"]).unwrap();
    studio.apply_style(StyleSlot::Column(1)).unwrap();
    assert_eq!(
        studio.editor.template().schema_version,
        REPEATING_ROWS_SCHEMA_VERSION
    );
    assert_eq!(studio.revision().unwrap().manifest(), original.manifest());
    assert_eq!(
        studio.render(OutputFormat::Pdf).unwrap().bytes,
        expected_pdf.bytes
    );

    studio.history(false).unwrap();
    assert_eq!(*studio.editor.template(), destination);
    studio.history(true).unwrap();
    assert_eq!(studio.revision().unwrap().manifest(), original.manifest());

    studio.editor.select(["heading"]).unwrap();
    let Some(Content::ShapedText { value, .. }) = studio.selected().map(|element| &element.content)
    else {
        panic!("expected the shaped heading");
    };
    let binding = value.clone();
    studio.apply_style(StyleSlot::Text).unwrap();
    assert_eq!(
        studio.selected().unwrap().content.expression(),
        Some(&binding)
    );
}
