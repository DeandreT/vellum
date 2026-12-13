use editor::{
    Axis,
    studio::{InsertKind, Property, Sample, Studio, stock::StockField},
};
use formats::{CompileOptions, OutputFormat, compile};
use ir::{Length, Orientation, Point, Record, StockFeed, StockProfile, Unit};

#[test]
fn oriented_stock_keeps_media_and_safe_geometry_with_the_editable_design() {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    studio
        .create_blank("Preprinted ticket", "90", "55", Unit::Mm)
        .unwrap();
    let profile = StockProfile {
        feed: StockFeed::BlackMarkRoll,
        irregular: true,
        preprinted: true,
        ..StockProfile::default()
    };
    let fields = ["90", "55", "2", "5", "9", "7", "8", "2", "4", "-1.5", "0.5"];
    studio
        .configure_stock(Orientation::Landscape, profile, |field| {
            fields[field as usize].into()
        })
        .unwrap();
    assert_eq!(studio.safe_stock_frame(), Some([5.0, 9.0, 43.0, 73.0]));
    let mm = |distance| Length::new(distance, Unit::Mm).unwrap();
    let configured = StockProfile {
        origin: Point {
            x: mm(2.0),
            y: mm(4.0),
        },
        offset: Point {
            x: mm(-1.5),
            y: mm(0.5),
        },
        ..profile
    };
    assert_eq!(studio.editor.template().stock_profile, Some(configured));
    let svg = String::from_utf8(studio.render(OutputFormat::Svg).unwrap().bytes).unwrap();
    assert!(svg.contains("viewBox=\"0 0 55 90\""), "{svg}");

    studio.insert(InsertKind::Rectangle).unwrap();
    studio.set_property(Property::X, "4.7").unwrap();
    studio.set_property(Property::Y, "4.8").unwrap();
    let mut physical = studio.editor.template().clone();
    physical.stock_profile = None;
    physical.elements[0].bounds.x = mm(5.2);
    physical.elements[0].bounds.y = mm(9.3);
    for format in [
        OutputFormat::Svg,
        OutputFormat::Pdf,
        OutputFormat::Png,
        OutputFormat::Zpl,
    ] {
        let expected = compile(
            &physical,
            &Record::new(),
            format,
            CompileOptions { dpi: studio.dpi },
        )
        .unwrap();
        assert_eq!(
            studio.render(format).unwrap().bytes,
            expected.bytes,
            "{format:?}"
        );
    }
    let (shift, guides) = studio
        .editor
        .drag_preview(Point::default(), studio.snap().unwrap())
        .unwrap();
    assert_eq!((shift.x.mm(), shift.y.mm()), (-0.2, -0.3));
    assert!(
        guides
            .iter()
            .any(|g| g.axis == Axis::X && g.coordinate.mm() == 5.0)
    );
    assert!(
        guides
            .iter()
            .any(|g| g.axis == Axis::Y && g.coordinate.mm() == 9.0)
    );
    let before = studio.revision().unwrap();
    assert!(
        studio
            .configure_stock(Orientation::Landscape, profile, |field| {
                match field {
                    StockField::Left => "60".into(),
                    _ => fields[field as usize].into(),
                }
            })
            .is_err()
    );
    assert_eq!(studio.revision().unwrap().manifest(), before.manifest());

    let mut reopened = Studio::new(Sample::Carton).unwrap();
    reopened
        .import(
            "stock.vpack",
            &serde_json::to_vec(&before).unwrap(),
            "",
            None,
        )
        .unwrap();
    assert_eq!(reopened.safe_stock_frame(), studio.safe_stock_frame());
    assert_eq!(reopened.editor.template().stock_profile, Some(configured));
    assert_eq!(reopened.revision().unwrap().manifest(), before.manifest());
}
