use editor::studio::{Output, Property, Sample, Studio, element_frame, token_map};
use formats::OutputFormat;
use ir::Dpi;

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
