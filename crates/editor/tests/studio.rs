use editor::studio::{InsertKind, Output, Property, Sample, Studio, element_frame, token_map};
use formats::OutputFormat;
use ir::{Dpi, Unit, Value, ValueType};

#[test]
fn draft_defaults_drive_preview_outputs_and_revision_and_are_undoable() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    let revision = studio.revision().unwrap();
    let zpl = studio.artifact().unwrap();
    studio.set_variable("destination", "ATL HUB-17").unwrap();
    assert_ne!(studio.revision().unwrap().manifest(), revision.manifest());
    assert_ne!(studio.artifact().unwrap().sha256, zpl.sha256);
    let rendered = studio.preview(OutputFormat::Svg, Dpi::THERMAL).unwrap();
    assert!(
        std::str::from_utf8(&rendered.bytes)
            .unwrap()
            .contains(">ATL HUB-17</text>")
    );
    studio.editor.undo().unwrap();
    assert_eq!(studio.revision().unwrap().manifest(), revision.manifest());
    studio.save_defaults = false;
    studio.set_variable("destination", "PREVIEW ONLY").unwrap();
    assert_eq!(studio.revision().unwrap().manifest(), revision.manifest());
    assert_ne!(studio.artifact().unwrap().sha256, zpl.sha256);
    studio.save_defaults = true;
    studio.set_variable("destination", "DEN DOCK-11").unwrap();
    assert!(!studio.editor.preview_record().contains_key("destination"));
    assert_eq!(studio.variable_text("destination"), "DEN DOCK-11");
    studio.open_sample(Sample::Bin).unwrap();
    studio.open_sample(Sample::Carton).unwrap();
    assert_eq!(studio.variable_text("destination"), "DEN DOCK-11");
    studio.history(false).unwrap();
    assert_eq!(studio.variable_text("destination"), "PREVIEW ONLY");
    assert_eq!(studio.revision().unwrap().manifest(), revision.manifest());
    studio.history(true).unwrap();
    assert_eq!(studio.variable_text("destination"), "DEN DOCK-11");
}

#[test]
fn preview_edit_mode_stays_with_the_draft_that_loaded_the_record() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    let revision = studio.revision().unwrap();
    let editable_outputs = [Output::Template, Output::Package];
    let original = editable_outputs.map(|output| {
        studio.output = output;
        studio.artifact().unwrap()
    });
    studio
        .load_preview_data(br#"{"destination":{"type":"text","value":"PREVIEW DOCK"}}"#)
        .unwrap();
    studio.open_sample(Sample::Bin).unwrap();
    assert!(studio.save_defaults);
    studio.save_defaults = false;
    studio.open_sample(Sample::Carton).unwrap();
    assert_eq!(studio.variable_text("destination"), "PREVIEW DOCK");
    studio.open_sample(Sample::Bin).unwrap();
    assert!(!studio.save_defaults);
    studio.save_defaults = true;

    studio.open_sample(Sample::Carton).unwrap();
    assert!(!studio.save_defaults);
    studio
        .set_variable("destination", "EDITED PREVIEW")
        .unwrap();
    assert_eq!(
        studio.editor.preview_record()["destination"],
        Value::Text("EDITED PREVIEW".into())
    );
    assert_eq!(studio.revision().unwrap().manifest(), revision.manifest());
    for (output, saved) in editable_outputs.into_iter().zip(original) {
        studio.output = output;
        assert_eq!(studio.artifact().unwrap(), saved);
    }
    studio.open_sample(Sample::Bin).unwrap();
    assert!(studio.save_defaults);
}

#[test]
fn schema_undo_and_redo_only_restore_values_from_the_current_preview_record() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    studio
        .create_blank("Item label", "4", "2", Unit::In)
        .unwrap();
    studio.add_variable("batch", ValueType::Text).unwrap();
    studio.add_variable("item_id", ValueType::Text).unwrap();
    studio
        .load_preview_data(
            br#"{"batch":{"type":"text","value":"batch-A"},"item_id":{"type":"text","value":"000042"}}"#,
        )
        .unwrap();
    let original_preview = studio.editor.preview_record().clone();

    for _ in 0..2 {
        studio.history(false).unwrap();
        assert!(!studio.editor.template().variables.contains_key("item_id"));
        assert!(!studio.editor.preview_record().contains_key("item_id"));
        studio.history(true).unwrap();
        assert_eq!(studio.editor.preview_record(), &original_preview);
        assert_eq!(studio.editor.template().variables["item_id"].default, None);
    }

    studio.history(false).unwrap();
    studio
        .load_preview_data(br#"{"batch":{"type":"text","value":"batch-B"}}"#)
        .unwrap();
    studio.history(true).unwrap();
    assert!(studio.editor.template().variables.contains_key("item_id"));
    assert!(!studio.editor.preview_record().contains_key("item_id"));
    assert_eq!(studio.variable_text("batch"), "batch-B");
}

#[test]
fn incomplete_typed_fields_keep_edit_text_and_block_stale_prints() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    assert!(studio.set_variable("units", "24x").is_err());
    assert_eq!(studio.variable_text("units"), "24x");
    studio.set_variable("destination", "DOCK-11").unwrap();
    assert!(studio.artifact().is_err());
    assert!(studio.render(OutputFormat::Zpl).is_err());
    studio.set_variable("units", "28").unwrap();
    assert!(studio.artifact().is_ok());

    studio.open_sample(Sample::Pallet).unwrap();
    assert!(studio.set_variable("expiry", "202").is_err());
    assert_eq!(studio.variable_text("expiry"), "202");
    studio.set_variable("expiry", "2027-11-30").unwrap();
    assert!(studio.variable_error("expiry").is_none());
}

#[test]
fn extracts_editable_properties_and_stages_bad_barcode_data_without_exporting_it() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    studio.editor.select(["destination"]).unwrap();
    let (before, _) = element_frame(studio.selected().unwrap());
    studio.set_property(Property::X, "10").unwrap();
    assert_eq!(studio.selected().unwrap().bounds.x.mm(), 10.0);
    studio.editor.undo().unwrap();
    assert_eq!(element_frame(studio.selected().unwrap()).0, before);
    studio.set_variable("sscc", "bad").unwrap();
    let draft = studio.preview(OutputFormat::Svg, Dpi::THERMAL).unwrap();
    assert!(!draft.issues.is_empty());
    assert!(
        std::str::from_utf8(&draft.bytes)
            .unwrap()
            .contains("RNO DC-04")
    );
    assert!(studio.artifact().is_err());
}

#[test]
fn imports_capture_tokens_and_keeps_imported_draft() {
    assert_eq!(token_map("{{DOCK}}=location\n%SKU%=sku").unwrap().len(), 2);
    assert!(token_map("A=a\nA=b").is_err());
    let mut studio = Studio::new(Sample::Bin).unwrap();
    studio
        .import(
            "carton.prn",
            b"^XA^PW812^LL1218^FO40,60^FD{{DOCK}}^FS^XZ",
            "{{DOCK}}=location",
            None,
        )
        .unwrap();
    assert!(studio.sample.is_none());
    studio.set_variable("location", "DOCK-11").unwrap();
    let zpl = studio.artifact().unwrap();
    assert!(
        zpl.text(Output::Render(OutputFormat::Zpl))
            .unwrap()
            .contains("DOCK-11")
    );

    let revision = studio.revision().unwrap();
    studio.open_sample(Sample::Bin).unwrap();
    assert_eq!(studio.imported_source(), Some("carton.prn"));
    studio.open_imported();
    assert_eq!(studio.revision().unwrap().manifest(), revision.manifest());
    assert!(studio.editor.can_undo());
    assert!(
        studio
            .import("proprietary.btw", b"opaque", "", None)
            .unwrap_err()
            .to_string()
            .contains("Print to File")
    );
    assert_eq!(studio.revision().unwrap().manifest(), revision.manifest());
}

#[test]
fn from_blank_preserves_physical_layout_and_live_bindings_across_both_editable_formats() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    let carton = studio.artifact().unwrap();
    assert!(
        studio
            .create_blank("Bad stock", "0", "2", Unit::In)
            .is_err()
    );
    assert_eq!(studio.artifact().unwrap(), carton);

    studio
        .create_blank("Item label", "4", "2", Unit::In)
        .unwrap();
    assert!(studio.editor.template().elements.is_empty());
    let (width, height) = studio.editor.template().stock.page_size();
    assert_eq!((width.mm(), height.mm()), (101.6, 50.8));
    let mut metric = Studio::new(Sample::Carton).unwrap();
    metric
        .create_blank("Item label", "101.6", "50.8", Unit::Mm)
        .unwrap();
    assert_eq!(metric.editor.template(), studio.editor.template());
    assert_eq!(
        (width.dots(Dpi::THERMAL), height.dots(Dpi::THERMAL)),
        (812, 406)
    );

    studio.insert(InsertKind::Text).unwrap();
    studio
        .set_property(Property::Text, "WAREHOUSE ITEM")
        .unwrap();
    studio.set_property(Property::Y, "3").unwrap();
    studio.insert(InsertKind::Text).unwrap();
    studio.set_property(Property::Y, "12").unwrap();
    let pre_bind = studio.revision().unwrap();
    assert!(studio.set_property(Property::Binding, "item_id").is_err());
    assert_eq!(studio.revision().unwrap().manifest(), pre_bind.manifest());
    studio.add_variable("item_id", ValueType::Text).unwrap();
    assert!(studio.add_variable("item_id", ValueType::Integer).is_err());
    studio.set_property(Property::Binding, "item_id").unwrap();
    studio.insert(InsertKind::Barcode).unwrap();
    studio.set_property(Property::Binding, "item_id").unwrap();
    studio.insert(InsertKind::Line).unwrap();
    studio.insert(InsertKind::Rectangle).unwrap();
    studio.set_property(Property::Y, "45").unwrap();
    studio.set_property(Property::Height, "3").unwrap();
    assert!(studio.render(OutputFormat::Png).is_err());
    assert_eq!(
        studio
            .preview(OutputFormat::Svg, Dpi::CSS)
            .unwrap()
            .issues
            .len(),
        2
    );
    studio.set_variable("item_id", "000042").unwrap();
    let first = studio.render(OutputFormat::Png).unwrap();
    let layout = studio.editor.template().clone();
    let revision = studio.revision().unwrap();
    studio.save_defaults = false;
    studio.set_variable("item_id", "000107").unwrap();
    let second = studio.render(OutputFormat::Png).unwrap();
    assert_ne!(first.sha256, second.sha256);
    assert_eq!(studio.revision().unwrap().manifest(), revision.manifest());

    for kind in [Output::Template, Output::Package] {
        studio.output = kind;
        let bytes = studio.artifact().unwrap().bytes;
        studio.import(&kind.filename(), &bytes, "", None).unwrap();
        assert!(studio.is_imported());
        assert_eq!(studio.editor.template(), &layout);
        assert_eq!(studio.render(OutputFormat::Png).unwrap().bytes, first.bytes);
        studio.set_variable("item_id", "000107").unwrap();
        assert_eq!(
            studio.editor.preview_value("text-2").unwrap().as_deref(),
            Some("000107")
        );
        assert_eq!(
            studio.editor.preview_value("barcode").unwrap().as_deref(),
            Some("000107")
        );
        assert_eq!(
            studio.render(OutputFormat::Png).unwrap().bytes,
            second.bytes
        );
        studio.open_blank();
        assert!(studio.is_blank());
        assert_eq!(
            studio.render(OutputFormat::Png).unwrap().bytes,
            second.bytes
        );
    }
    studio.open_sample(Sample::Carton).unwrap();
    studio.output = Output::Render(OutputFormat::Zpl);
    assert_eq!(studio.artifact().unwrap(), carton);
    assert_eq!(carton.bytes.len(), 544);
}

#[test]
fn unresolved_migration_does_not_replace_the_active_draft() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    let before = studio.revision().unwrap();
    let source = include_bytes!("../../cli/tests/fixtures/editable-carton.xml");
    let error = studio
        .import("missing-merge.glabels", source, "", None)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Map every referenced merge field")
    );
    assert!(studio.imported_source().is_none());
    assert_eq!(studio.revision().unwrap().manifest(), before.manifest());
}

#[test]
fn default_code128_uses_whole_dots_and_refuses_a_box_that_cannot_fit() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    for (dpi, dots) in [(203, 1.0), (300, 2.0)] {
        studio.dpi = Dpi::try_from(dpi).unwrap();
        studio
            .create_blank("Small label", "20", "12", Unit::Mm)
            .unwrap();
        studio.insert(InsertKind::Barcode).unwrap();
        let ir::Content::Barcode { style, .. } = studio.selected().unwrap().content else {
            panic!("expected a barcode");
        };
        assert_eq!(
            style.module,
            ir::Length::new(dots, Unit::Dots(studio.dpi)).unwrap()
        );
        assert!(
            studio
                .preview(OutputFormat::Svg, studio.dpi)
                .unwrap()
                .issues
                .is_empty()
        );
        assert!(studio.render(OutputFormat::Png).is_ok());
    }

    studio.dpi = Dpi::THERMAL;
    studio
        .create_blank("Too narrow", "12", "12", Unit::Mm)
        .unwrap();
    let error = studio.insert(InsertKind::Barcode).unwrap_err().to_string();
    assert!(error.contains("need more width at 203 DPI"), "{error}");
    assert!(studio.editor.template().elements.is_empty());
    assert!(!studio.editor.can_undo());
}
