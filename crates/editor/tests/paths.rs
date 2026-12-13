use editor::studio::{InsertKind, Output, Property, Sample, Studio};
use formats::OutputFormat;
use ir::{Unit, ValueType};

#[test]
fn blank_path_edits_round_trip_with_a_bound_barcode_and_fixed_reference() {
    let mut s = Studio::new(Sample::Carton).unwrap();
    s.create_blank("Path label", "100", "50", Unit::Mm).unwrap();
    s.insert(InsertKind::Line).unwrap();
    s.add_variable("item", ValueType::Text).unwrap();
    s.insert(InsertKind::Barcode).unwrap();
    s.set_property(Property::Binding, "item").unwrap();
    s.set_variable("item", "000042").unwrap();
    let fixed = s.editor.template().elements.clone();
    s.insert(InsertKind::Path).unwrap();
    s.set_property(Property::X, "8.125").unwrap();
    s.set_property(Property::Y, "4").unwrap();
    s.set_property(Property::PathPoints, "4").unwrap();
    let initial = s.render(OutputFormat::Png).unwrap();
    s.set_property(Property::PathY(2), "2.375").unwrap();
    let edited = s.render(OutputFormat::Png).unwrap();
    assert_ne!(initial.bytes, edited.bytes);
    s.history(false).unwrap();
    assert_eq!(s.render(OutputFormat::Png).unwrap().bytes, initial.bytes);
    s.history(true).unwrap();
    assert_eq!(s.render(OutputFormat::Png).unwrap().bytes, edited.bytes);
    s.set_property(Property::Width, "36").unwrap();
    let svg = s.render(OutputFormat::Svg).unwrap();
    assert!(
        String::from_utf8(svg.bytes)
            .unwrap()
            .contains("M0 10 L18 0 L27 2.375 L36 10")
    );
    let saved = serde_json::to_vec(&s.revision().unwrap()).unwrap();
    assert!(s.set_property(Property::PathX(1), "36.1").is_err());
    assert!(s.set_property(Property::PathPoints, "17").is_err());
    assert_eq!(serde_json::to_vec(&s.revision().unwrap()).unwrap(), saved);
    let pdf = s.render(OutputFormat::Pdf).unwrap();
    s.set_property(Property::PathPoints, "2").unwrap();
    assert!(s.properties().contains(&(Property::PathX(1), "36".into())));
    s.import("moved.vpack", &saved, "", None).unwrap();
    s.output = Output::Template;
    let editable = s.artifact().unwrap().bytes;
    s.import("moved.vellum", &editable, "", None).unwrap();
    assert_eq!(&s.editor.template().elements[..2], fixed.as_slice());
    assert_eq!(s.editor.template().elements[2].bounds.x.mm(), 8.125);
    assert_eq!(s.render(OutputFormat::Pdf).unwrap().bytes, pdf.bytes);
    s.set_variable("item", "000107").unwrap();
    assert_ne!(s.render(OutputFormat::Pdf).unwrap().bytes, pdf.bytes);
}

#[test]
fn imported_complex_paths_keep_their_operations_and_style() {
    let mut s = Studio::new(Sample::Bin).unwrap();
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20">
        <path d="M2 2 C4 5 6 3 8 9 L12 5 Z M14 5 L17 12" stroke="black" stroke-width="0.5" fill="none"/>
    </svg>"#;
    s.import("drawing.svg", svg, "", None).unwrap();
    let original = s.editor.template().clone();
    let layer = &original.elements[0];
    let ir::Content::Vector { path, .. } = &layer.content else {
        panic!("expected editable vector")
    };
    assert!(path.iter().any(|op| matches!(op, ir::PathOp::Cubic { .. })));
    assert!(path.contains(&ir::PathOp::Close));
    s.editor.select([layer.id.as_str()]).unwrap();
    assert!(
        !s.properties()
            .iter()
            .any(|(key, _)| *key == Property::PathPoints)
    );
    assert!(s.set_property(Property::PathPoints, "3").is_err());
    assert!(s.set_property(Property::PathX(0), "1").is_err());
    assert_eq!(s.editor.template(), &original);
    let package = serde_json::to_vec(&s.revision().unwrap()).unwrap();
    s.import("moved.vpack", &package, "", None).unwrap();
    assert_eq!(s.editor.template(), &original);
}
