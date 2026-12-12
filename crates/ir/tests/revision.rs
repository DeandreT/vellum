use ir::{Dpi, Length, RevisionPackage, Template, Unit};

#[test]
fn physical_units_and_revision_bytes_are_stable() {
    let template =
        Template::from_json(include_bytes!("../../../examples/carton-4x6.vellum")).unwrap();
    let canonical = template.canonical_json().unwrap();
    assert_eq!(
        ir::Sha256Digest::of(&canonical).as_str(),
        "d18527990d306396028ac2df9ade083563d2ec6e037feac114ea18d2bf9ca2c2"
    );
    assert_eq!(
        Template::from_json(&canonical)
            .unwrap()
            .canonical_json()
            .unwrap(),
        canonical
    );
    assert_eq!(Length::new(4.0, Unit::In).unwrap(), template.stock.width);
    assert_eq!(
        Length::new(812.0, Unit::Dots(Dpi::THERMAL)).unwrap(),
        template.stock.width
    );
    assert_eq!(Length::new(1.25, Unit::Mm).unwrap().mm(), 1.25);
    assert!(Length::new(f64::NAN, Unit::Mm).is_err());
    assert!(Dpi::try_from(0).is_err());
    let package = RevisionPackage::new(&template).unwrap();
    let first = serde_json::to_vec(&package).unwrap();
    let second = serde_json::to_vec(&RevisionPackage::new(&template).unwrap()).unwrap();
    assert_eq!(first, second);
    assert_eq!(package.verify().unwrap(), template);

    let mut altered = serde_json::to_value(&package).unwrap();
    altered["template"] = serde_json::Value::String("{}".into());
    let altered = serde_json::from_value::<RevisionPackage>(altered).unwrap();
    assert!(altered.verify().is_err());
}
