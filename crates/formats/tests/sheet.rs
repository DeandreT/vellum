use formats::{SheetSelection, compile_sheet_pdf};
use ir::{Length, Point, Record, RevisionPackage, SheetCell, SheetPreset, Template, Unit, Value};
use lopdf::{Document, content::Content};

fn mm(value: f64) -> Length {
    Length::new(value, Unit::Mm).unwrap()
}

fn cell(row: u16, column: u16) -> SheetCell {
    SheetCell { row, column }
}

#[test]
fn partial_sheet_preserves_used_cells_and_places_overflow_on_new_page() {
    let mut template =
        Template::from_json(include_bytes!("../../../examples/bin-location.vellum")).unwrap();
    template.stock.width = mm(90.0);
    template.stock.height = mm(55.0);
    for item in &mut template.elements {
        item.bounds.width = mm(item.bounds.width.mm().min(75.0));
    }
    template.sheet = Some(SheetPreset {
        width: mm(210.0),
        height: mm(297.0),
        origin: Point {
            x: mm(10.0),
            y: mm(10.0),
        },
        columns: 2,
        rows: 4,
        column_pitch: mm(95.0),
        row_pitch: mm(60.0),
    });
    assert_eq!(
        RevisionPackage::new(&template).unwrap().verify().unwrap(),
        template
    );
    let records: Vec<_> = (1..=7)
        .map(|item| Record::from([("location".into(), Value::Text(format!("X-{item:06}")))]))
        .collect();
    let selection = SheetSelection {
        first_cell: Some(cell(1, 2)),
        used_cells: [cell(1, 1), cell(2, 2)].into(),
    };
    let result = compile_sheet_pdf(&template, &records, &selection).unwrap();
    let actual = Document::load_mem(&result.bytes).unwrap();
    let pages = actual.get_pages();
    assert_eq!(pages.len(), 2);
    let translations = |page_id| {
        let bounds = actual
            .get_dictionary(page_id)
            .unwrap()
            .get(b"MediaBox")
            .unwrap()
            .as_array()
            .unwrap();
        assert!((bounds[2].as_float().unwrap() * 25.4 / 72.0 - 210.0).abs() < 0.001);
        assert!((bounds[3].as_float().unwrap() * 25.4 / 72.0 - 297.0).abs() < 0.001);
        let content = actual.get_page_content(page_id).unwrap();
        let mut origins = Vec::new();
        let ops = Content::decode(&content).unwrap().operations;
        for pair in ops.windows(3) {
            if pair[0].operator == "cm" && pair[1].operator == "re" && pair[2].operator == "W" {
                let cm = &pair[0].operands;
                let clip = &pair[1].operands;
                assert_eq!(
                    (clip[2].as_float().unwrap(), clip[3].as_float().unwrap()),
                    (90.0, 55.0)
                );
                origins.push((cm[4].as_float().unwrap(), cm[5].as_float().unwrap()));
            }
        }
        origins
    };
    assert_eq!(
        translations(pages[&1]),
        [
            (105.0, 10.0),
            (10.0, 70.0),
            (10.0, 130.0),
            (105.0, 130.0),
            (10.0, 190.0),
            (105.0, 190.0)
        ]
    );
    assert_eq!(translations(pages[&2]), [(10.0, 10.0)]);
    let first = actual.extract_text(&[1]).unwrap();
    for index in 1..=6 {
        assert!(first.contains(&format!("X-{index:06}")));
    }
    assert!(!first.contains("X-000007"));
    assert!(actual.extract_text(&[2]).unwrap().contains("X-000007"));
}
