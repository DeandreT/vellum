use formats::{CompileOptions, OutputFormat, compile};
use ir::{Content, Length, Record, RevisionPackage, Template, Unit};
use roxmltree::Document;
use serde_json::json;

const LABEL: &[u8] = include_bytes!("../../../examples/usps-intelligent-mail.vellum");
const DATA: &[u8] = include_bytes!("../../../examples/usps-intelligent-mail-data.json");
const EXAMPLE_4: &str = include_str!("../../../examples/print-qualification/postal-imb.svg");
const DISTINCT_STATES: &str = "DDDTTAFTDATTFFFAFTAAATFFADDTDDDFAFFTAFTAAFDAFADDFFADFFDTFFAFFFTAT";

fn bar_rectangles(svg: &str) -> Vec<[f64; 4]> {
    let doc = Document::parse(svg).unwrap();
    doc.descendants()
        .find(|node| node.has_tag_name("path"))
        .unwrap()
        .attribute("d")
        .unwrap()
        .split('M')
        .skip(1)
        .map(|rect| {
            let mut coordinates = rect
                .split([' ', ',', 'h', 'v'])
                .filter(|part| !part.trim().is_empty());
            std::array::from_fn(|_| coordinates.next().unwrap().trim().parse().unwrap())
        })
        .collect()
}

fn record(tracking: &str, routing: &str) -> Record {
    serde_json::from_value(json!({
        "tracking": {"type": "text", "value": tracking},
        "routing": {"type": "text", "value": routing}
    }))
    .unwrap()
}

#[test]
fn editable_example_four_matches_the_existing_postal_fixture() {
    let template = Template::from_json(LABEL).unwrap();
    let reopened = RevisionPackage::new(&template).unwrap().verify().unwrap();
    assert_eq!(reopened, template);
    let input: Record = serde_json::from_slice(DATA).unwrap();
    let compiled = compile(
        &reopened,
        &input,
        OutputFormat::Svg,
        CompileOptions::default(),
    )
    .unwrap();
    let svg = String::from_utf8(compiled.bytes).unwrap();
    assert!(svg.contains("01 234 567094 987654321 01234 5678 91"));
    let reference = bar_rectangles(EXAMPLE_4);
    let bars = bar_rectangles(&svg);
    assert_eq!(bars.len(), 65);
    assert_eq!(reference.len(), bars.len());
    let bounds = reopened.elements[0].bounds;
    for ([x, y, w, h], [rx, ry, rw, rh]) in bars.into_iter().zip(reference) {
        assert!((bounds.x.mm() + x - rx).abs() < 0.000_1);
        assert!((bounds.y.mm() + y - ry).abs() < 0.000_1);
        assert!((w - rw).abs() < 0.000_001);
        assert!((h - rh).abs() < 0.000_001);
    }
}

#[test]
fn distinct_tracking_and_routing_change_bar_states_and_print_as_graphics() {
    let mut label = Template::from_json(LABEL).unwrap();
    let input = record("01234567094987654322", "00123");
    let compiled = compile(&label, &input, OutputFormat::Svg, CompileOptions::default()).unwrap();
    let svg = String::from_utf8(compiled.bytes).unwrap();
    assert!(svg.contains("01 234 567094 987654322 00123"));
    let states: String = bar_rectangles(&svg)
        .into_iter()
        .map(
            |[_, y, _, height]| match (y < 1.0, height > 3.0, height < 2.0) {
                (true, true, false) => 'F',
                (true, false, false) => 'A',
                (false, false, false) => 'D',
                (false, false, true) => 'T',
                geometry => panic!("invalid Intelligent Mail bar geometry: {geometry:?}"),
            },
        )
        .collect();
    // Independent Zint USPS_IMAIL result for this 5-digit routing vector.
    assert_eq!(states, DISTINCT_STATES);

    let Content::Barcode { style, .. } = &mut label.elements[0].content else {
        panic!("expected Intelligent Mail barcode");
    };
    style.human_readable = false;
    for output in [
        OutputFormat::Zpl,
        OutputFormat::Epl,
        OutputFormat::Tspl,
        OutputFormat::Cpcl,
    ] {
        let compiled = compile(&label, &input, output, CompileOptions::default()).unwrap();
        assert!(
            compiled
                .diagnostics
                .iter()
                .any(|d| d.code == "thermal_raster"),
            "{output:?}"
        );
    }
}

#[test]
fn production_rejects_invalid_fields_and_unfittable_geometry() {
    let mut label = Template::from_json(LABEL).unwrap();
    let invalid_id = record("05234567094987654321", "01234567891");
    let invalid_route = record("01234567094987654321", "1234");
    for input in [invalid_id, invalid_route] {
        assert!(compile(&label, &input, OutputFormat::Png, CompileOptions::default()).is_err());
    }
    let input = record("01234567094987654321", "");
    assert!(compile(&label, &input, OutputFormat::Png, CompileOptions::default()).is_ok());
    label.elements[0].bounds.width = Length::new(75.0, Unit::Mm).unwrap();
    assert!(compile(&label, &input, OutputFormat::Png, CompileOptions::default()).is_err());
}
