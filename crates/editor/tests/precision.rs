use editor::{
    Axis, LayerAlignment, LayerOrder,
    studio::{InsertKind, Property, Sample, Studio},
};
use formats::OutputFormat;
use ir::{Dpi, Unit, ValueType};

#[test]
fn resize_after_undo_regroups_layers_without_losing_redo() {
    let mut s = Studio::new(Sample::Bin).unwrap();
    s.editor.select(["bin", "scan-location"]).unwrap();
    s.editor.group_selection().unwrap();
    let grouped = s.editor.template().clone();
    s.editor.ungroup_selection().unwrap();
    let separate = s.editor.template().clone();
    s.editor.choose_layer(Some("bin"), false).unwrap();
    s.history(false).unwrap();
    assert!(s.resize("bin", 4., 2.).is_err());
    assert_eq!(s.editor.template(), &grouped);
    s.history(true).unwrap();
    assert_eq!(s.editor.template(), &separate);
    s.editor.choose_layer(Some("scan-location"), false).unwrap();
    assert!(s.resize("bin", 4., 2.).is_err());
    assert_eq!(s.editor.template(), &separate);
}

#[test]
fn mixed_locked_group_refuses_style_copy_and_apply_without_replacing_the_clipboard() {
    use editor::studio::styles::StyleSlot;
    let mut s = Studio::new(Sample::Carton).unwrap();
    s.create_blank("Styles", "90", "55", Unit::Mm).unwrap();
    s.insert(InsertKind::Text).unwrap();
    s.set_property(Property::TextSize, "3").unwrap();
    s.insert(InsertKind::Text).unwrap();
    s.editor.set_selection_locked(true).unwrap();
    s.insert(InsertKind::Text).unwrap();
    s.set_property(Property::TextSize, "5").unwrap();
    s.copy_style(StyleSlot::Text).unwrap();
    s.editor.select(["text", "text-2"]).unwrap();
    s.editor.group_selection().unwrap();
    let grouped = s.editor.template().clone();
    assert!(s.copy_style(StyleSlot::Text).is_err());
    assert!(s.apply_style(StyleSlot::Text).is_err());
    assert_eq!(s.editor.template(), &grouped);
    s.history(false).unwrap();
    assert!(s.editor.template().groups.is_empty());
    s.editor.choose_layer(Some("text"), false).unwrap();
    s.apply_style(StyleSlot::Text).unwrap();
    assert!(s.properties().contains(&(Property::TextSize, "5".into())));
    s.history(false).unwrap();
    assert!(s.properties().contains(&(Property::TextSize, "3".into())));
}

#[test]
fn physical_guides_snap_only_when_enabled_and_only_geometry_is_saved() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    let carton = studio.render(OutputFormat::Zpl).unwrap();
    let original = studio.revision().unwrap();
    studio.add_guide(Axis::X, "12.375").unwrap();
    assert_eq!(
        studio.render(OutputFormat::Zpl).unwrap().bytes,
        carton.bytes
    );
    assert_eq!(studio.revision().unwrap().manifest(), original.manifest());
    assert!(!studio.editor.can_undo());

    studio
        .create_blank("Fixture", "90", "55", Unit::Mm)
        .unwrap();
    assert!(studio.editor.layout_guides().is_empty());
    studio.insert(InsertKind::Rectangle).unwrap();
    studio.set_property(Property::X, "10").unwrap();
    studio.set_property(Property::Y, "10").unwrap();
    for bad in ["-1", "55.1", "NaN", ""] {
        assert!(studio.add_guide(Axis::Y, bad).is_err());
    }
    studio.add_guide(Axis::X, "12.375").unwrap();
    studio.add_guide(Axis::Y, "14.625").unwrap();
    studio.grid = false;
    assert!(studio.drag(2., 5.).unwrap().is_empty());
    assert_eq!(studio.selected().unwrap().bounds.x.mm(), 12.);
    studio.history(false).unwrap();
    studio.grid = true;
    let (shift, lines) = studio
        .editor
        .drag_preview(
            editor::studio::delta(2., 5.).unwrap(),
            studio.snap().unwrap(),
        )
        .unwrap();
    assert_eq!((shift.x.mm(), shift.y.mm()), (2.375, 4.625));
    assert_eq!(studio.drag(2., 5.).unwrap(), lines);
    assert!(
        studio
            .properties()
            .contains(&(Property::X, "12.375".into()))
    );
    assert!(
        studio
            .properties()
            .contains(&(Property::Y, "14.625".into()))
    );
    let placed = studio.editor.template().clone();
    let saved = serde_json::to_vec(&studio.revision().unwrap()).unwrap();
    studio.editor.clear_guides();
    assert!(studio.editor.layout_guides().is_empty());
    studio.history(false).unwrap();
    assert_eq!(studio.selected().unwrap().bounds.x.mm(), 10.);
    studio.history(true).unwrap();
    assert_eq!(studio.editor.template(), &placed);
    studio.import("moved.vpack", &saved, "", None).unwrap();
    assert_eq!(studio.editor.template(), &placed);
    assert!(studio.editor.layout_guides().is_empty());
}

#[test]
fn duplicate_move_and_stack_preserve_original_artwork_and_round_trip() {
    let mut studio = Studio::new(Sample::Bin).unwrap();
    let originals = studio.editor.template().elements.clone();
    studio.editor.select(["bin", "scan-location"]).unwrap();
    studio.editor.duplicate_selection().unwrap();
    assert_eq!(
        studio
            .editor
            .selection()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["bin-copy", "scan-location-copy"]
    );
    assert_eq!(studio.editor.template().elements[..3], originals);
    for (index, element) in studio.editor.template().elements[3..].iter().enumerate() {
        assert_eq!(element.bounds, originals[index + 1].bounds);
        assert_eq!(element.content, originals[index + 1].content);
    }
    studio.nudge(2.0, 3.0).unwrap();
    studio.editor.stack_selection(LayerOrder::Back).unwrap();
    let back = studio.editor.template();
    assert_eq!(back.elements[0].id, "bin-copy");
    assert_eq!(back.elements[1].id, "scan-location-copy");
    assert_eq!(
        back.elements[0].bounds.x.mm(),
        originals[1].bounds.x.mm() + 2.0
    );
    assert_eq!(
        back.elements[0].bounds.y.mm(),
        originals[1].bounds.y.mm() + 3.0
    );
    assert_eq!(back.elements[2..], originals);
    let saved = studio.revision().unwrap();
    studio.history(false).unwrap();
    assert_eq!(studio.editor.template().elements[..3], originals);
    studio.history(true).unwrap();
    assert_eq!(saved.verify().unwrap(), *studio.editor.template());
    studio.editor.stack_selection(LayerOrder::Front).unwrap();
    assert_eq!(studio.editor.template().elements[..3], originals);
}

#[test]
fn physical_alignment_grouping_and_turn_survive_a_package_round_trip() {
    let mut studio = Studio::new(Sample::Bin).unwrap();
    studio
        .create_blank("Fixture", "90", "55", Unit::Mm)
        .unwrap();
    studio.insert(InsertKind::Rectangle).unwrap();
    for (property, value) in [
        (Property::X, "10"),
        (Property::Y, "12"),
        (Property::Width, "20"),
        (Property::Height, "8"),
    ] {
        studio.set_property(property, value).unwrap();
    }
    studio.insert(InsertKind::Line).unwrap();
    studio.set_property(Property::Width, "20").unwrap();
    studio.set_property(Property::X, "30").unwrap();
    studio.editor.choose_layer(Some("rectangle"), true).unwrap();
    studio.editor.align_selection(Axis::X).unwrap();
    studio
        .editor
        .align_layers(Axis::X, LayerAlignment::Center)
        .unwrap();
    studio
        .editor
        .align_layers(Axis::Y, LayerAlignment::End)
        .unwrap();
    studio.editor.group_selection().unwrap();
    assert_eq!(studio.editor.selected_group(), Some("Group"));
    studio.editor.choose_layer(Some("line"), false).unwrap();
    assert_eq!(studio.editor.selection().len(), 2);
    studio.editor.duplicate_selection().unwrap();
    assert_eq!(studio.editor.selected_group(), Some("Group copy"));
    assert!(studio.set_property(Property::GroupName, "Group").is_err());
    studio
        .set_property(Property::GroupName, "Badge artwork")
        .unwrap();
    assert_eq!(studio.editor.selected_group(), Some("Badge artwork"));
    studio.nudge(2.0, 3.0).unwrap();
    let [_, _, width, height] = studio.editor.selection_frame().unwrap();
    studio.editor.turn_selection().unwrap();
    let [_, _, new_width, new_height] = studio.editor.selection_frame().unwrap();
    assert!((new_width - height).abs() < 0.000_002);
    assert!((new_height - width).abs() < 0.000_002);
    studio.editor.stack_selection(LayerOrder::Back).unwrap();
    let revision = studio.revision().unwrap();
    assert_eq!(revision.verify().unwrap(), *studio.editor.template());
    studio.history(false).unwrap();
    assert_eq!(studio.editor.template().elements[0].id, "rectangle");
    studio.history(true).unwrap();
    assert_eq!(studio.editor.template().elements[0].id, "rectangle-copy");
    studio.editor.delete_selection().unwrap();
    assert!(
        !studio
            .editor
            .template()
            .groups
            .contains_key("Badge artwork")
    );
    studio.history(false).unwrap();
    assert_eq!(studio.revision().unwrap().manifest(), revision.manifest());
}

#[test]
fn partial_preview_omits_an_invalid_grouped_layer_without_changing_the_design() {
    let mut studio = Studio::new(Sample::Bin).unwrap();
    studio
        .create_blank("Fixture", "90", "55", Unit::Mm)
        .unwrap();
    studio.insert(InsertKind::Rectangle).unwrap();
    studio.insert(InsertKind::Text).unwrap();
    studio.add_variable("missing", ValueType::Text).unwrap();
    studio.set_property(Property::Binding, "missing").unwrap();
    studio.editor.choose_layer(Some("rectangle"), true).unwrap();
    studio.editor.group_selection().unwrap();
    studio.editor.set_selection_locked(true).unwrap();
    let before = studio.revision().unwrap();
    assert_eq!(
        studio
            .preview(OutputFormat::Svg, Dpi::CSS)
            .unwrap()
            .issues
            .len(),
        1
    );
    assert!(studio.render(OutputFormat::Svg).is_err());
    assert_eq!(studio.revision().unwrap().manifest(), before.manifest());
}

#[test]
fn locked_layers_block_mixed_geometry_edits_and_keep_editable_copies() {
    let mut studio = Studio::new(Sample::Bin).unwrap();
    let original_export = studio.render(OutputFormat::Png).unwrap();
    studio.editor.choose_layer(Some("bin"), false).unwrap();
    studio.editor.set_selection_locked(true).unwrap();
    let revision = studio.revision().unwrap();
    assert!(revision.verify().unwrap().locked_layers.contains("bin"));
    assert_eq!(
        studio.render(OutputFormat::Png).unwrap().bytes,
        original_export.bytes
    );
    assert!(studio.set_property(Property::X, "15").is_err());
    studio
        .editor
        .choose_layer(Some("scan-location"), true)
        .unwrap();
    assert!(studio.nudge(2.0, 3.0).is_err());
    assert!(studio.editor.align_selection(Axis::X).is_err());
    assert!(studio.editor.turn_selection().is_err());
    assert!(studio.editor.stack_selection(LayerOrder::Back).is_err());
    assert!(studio.editor.delete_selection().is_err());
    assert_eq!(studio.revision().unwrap().manifest(), revision.manifest());
    studio.editor.duplicate_selection().unwrap();
    assert!(!studio.editor.has_locked_selection());
    studio.nudge(2.0, 3.0).unwrap();
    studio.history(false).unwrap();
    studio.history(false).unwrap();
    assert!(studio.editor.has_locked_selection());
    studio.editor.set_selection_locked(false).unwrap();
    studio.nudge(2.0, 3.0).unwrap();
}
