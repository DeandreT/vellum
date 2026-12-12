use editor::studio::{Sample, Studio};
use formats::OutputFormat;
use ir::{Content, Dpi};

const SVG: &[u8] = br#"<svg width="50mm" height="40mm" viewBox="0 0 50 40">
  <image id="logo" href="https://example.invalid/logo.png" x="5" y="7" width="10" height="10"/>
</svg>"#;
const ASSET_MAP: &[u8] = br#"{"assets":{"https://example.invalid/logo.png":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGNgAAAAAgABSK+kcQAAAABJRU5ErkJggg=="}}"#;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\
    \x08\x00\x00\x00\x00\x3a\x7e\x9b\x55\x00\x00\x00\x0aIDAT\x78\x9c\x63\x60\
    \x00\x00\x00\x02\x00\x01\x48\xaf\xa4\x71\x00\x00\x00\x00IEND\xae\x42\x60\x82";

#[test]
fn studio_maps_only_supplied_artwork_and_keeps_the_draft_after_refusal() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    let old = studio.revision().unwrap();
    assert!(studio.import("linked.svg", SVG, "", None).is_err());
    assert_eq!(studio.revision().unwrap().manifest(), old.manifest());
    assert!(studio.sample.is_some());

    studio
        .import_with_mappings(
            "linked.svg",
            SVG,
            "",
            None,
            None,
            Some(("https://example.invalid/logo.png", PNG)),
        )
        .unwrap();
    let [image] = studio.editor.template().elements.as_slice() else {
        panic!("expected one embedded PNG");
    };
    assert_eq!(image.bounds.x.mm(), 5.0);
    assert_eq!(image.bounds.y.mm(), 7.0);
    assert!(matches!(
        &image.content,
        Content::Raster { width: 1, height: 1, grayscale } if grayscale == &[0]
    ));
    let placed = studio.revision().unwrap();
    studio
        .import_with_mappings("linked.svg", SVG, "", None, Some(ASSET_MAP), None)
        .unwrap();
    assert_eq!(studio.revision().unwrap().manifest(), placed.manifest());
    let error = studio
        .import_with_mappings("linked.svg", SVG, "", None, None, Some(("logo.png", PNG)))
        .unwrap_err();
    assert!(
        error.to_string().contains("No local PNG mapping"),
        "{error}"
    );
    assert_eq!(studio.revision().unwrap().manifest(), placed.manifest());
    let unsupported = include_str!("../../cli/tests/fixtures/font-stock-label.xml")
        .replace(r#"font_family="Legacy Warehouse Sans" "#, "")
        .replace(r#"style="Code39""#, r#"style="Code39" checksum="True""#);
    for (name, source, mapping, diagnostic) in [
        (
            "linked.svg",
            SVG,
            Some(&b"{"[..]),
            "Invalid import mapping JSON",
        ),
        (
            "linked.svg",
            SVG,
            Some(&br#"{"assets":{"https://example.invalid/logo.png":"/tmp/logo.png"}}"#[..]),
            "base64 PNG bytes",
        ),
        (
            "unsupported.glabels",
            unsupported.as_bytes(),
            None,
            "Mod-43",
        ),
    ] {
        let error = studio
            .import_with_mappings(name, source, "", None, mapping, None)
            .unwrap_err();
        assert!(error.to_string().contains(diagnostic), "{error}");
        assert_eq!(studio.revision().unwrap().manifest(), placed.manifest());
    }
    let bytes = serde_json::to_vec(&placed).unwrap();
    studio.import("relocated.vpack", &bytes, "", None).unwrap();
    assert_eq!(studio.revision().unwrap().manifest(), placed.manifest());
}

#[test]
fn studio_applies_field_font_and_stock_mapping_before_opening_a_draft() {
    let mut studio = Studio::new(Sample::Bin).unwrap();
    let label = include_str!("../../cli/tests/fixtures/editable-carton.xml").replace(
        r#"<Object-text id="caption""#,
        r#"<Object-text id="caption" font_family="Legacy Warehouse Sans""#,
    );
    let maps = br#"{
        "fields":{"carton":"item_id"},
        "fonts":{"Legacy Warehouse Sans":"monospace"},
        "stock":{
          "from":{"width":101.6,"height":152.4,"margins":{"top":5,"right":5,"bottom":5,"left":5}},
          "to":{"width":101.6,"height":76.2}
        }
    }"#;
    studio
        .import_with_mappings(
            "source.glabels",
            label.as_bytes(),
            "",
            None,
            Some(maps),
            None,
        )
        .unwrap();
    let template = studio.editor.template();
    assert_eq!(template.stock.width.mm(), 101.6);
    assert_eq!(template.stock.height.mm(), 76.2);
    assert_eq!(template.elements[0].bounds.x.mm(), 12.7);
    assert_eq!(template.variables.keys().collect::<Vec<_>>(), ["item_id"]);
    let diagnostics = studio.editor.import_diagnostics();
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == "migration_font_mapped")
    );
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == "migration_stock_mapped")
    );
    studio.set_variable("item_id", "000042").unwrap();
    let svg = studio.preview(OutputFormat::Svg, Dpi::THERMAL).unwrap();
    let rendered = std::str::from_utf8(&svg.bytes).unwrap();
    assert!(rendered.contains(">Record: 000042</text>"));
    assert!(rendered.contains(">000042</text>"));
}
