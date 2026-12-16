use formats::{FormatError, ImportOptions, InputFormat, import, import_zpl_with_stock};
use ir::{Dpi, Invalid, Length, Unit};

#[test]
fn bare_stock_commands_do_not_turn_default_dots_into_declarations() {
    let data = b"^XA^PW^LL^FO20,20^A0N,30,18^FD[[guest]]^FS^XZ";
    let options = ImportOptions {
        dpi: Dpi::try_from(300).unwrap(),
        tokens: [("[[guest]]".into(), "guest".into())].into(),
        ..Default::default()
    };
    let unknown = import_zpl_with_stock(data, &options, None).unwrap();
    assert_eq!(unknown.declared_width, None);
    assert_eq!(unknown.declared_height, None);
    assert!(!unknown.stock_conflict);
    assert_eq!(
        unknown
            .imported
            .diagnostics
            .iter()
            .filter(|d| d.code == "default_stock")
            .count(),
        2
    );

    let supplied = (
        Length::new(80., Unit::Mm).unwrap(),
        Length::new(35., Unit::Mm).unwrap(),
    );
    let known = import_zpl_with_stock(data, &options, Some(supplied)).unwrap();
    assert_eq!(known.declared_width, None);
    assert_eq!(known.declared_height, None);
    assert!(!known.stock_conflict);
    assert_eq!(known.imported.template.stock.page_size(), supplied);
    assert!(
        known
            .imported
            .diagnostics
            .iter()
            .all(|d| d.code != "default_stock")
    );

    let partial = import_zpl_with_stock(b"^XA^PW812^LL^XZ", &options, Some(supplied)).unwrap();
    assert!(partial.stock_conflict);
    assert_eq!(partial.declared_width.unwrap().dots(options.dpi), 812);
    assert_eq!(partial.declared_height, None);
    assert_eq!(partial.imported.template.stock.height, supplied.1);

    let same_dots = (Length::new(50.81, Unit::Mm).unwrap(), supplied.1);
    let explicit = import_zpl_with_stock(b"^XA^PW600^LL^XZ", &options, Some(same_dots)).unwrap();
    assert!(!explicit.stock_conflict);
    assert_eq!(explicit.declared_width.unwrap().mm(), 50.8);
    assert_eq!(explicit.imported.template.stock.width.mm(), 50.8);

    let old = import(InputFormat::Zpl, data, &options)
        .unwrap()
        .template
        .stock;
    assert_eq!(old.width.dots(options.dpi), 812);
    assert_eq!(old.height.dots(options.dpi), 1218);
}

#[test]
fn token_overlap_keeps_leftmost_longest_matches_and_literals() {
    let options = ImportOptions {
        tokens: [
            ("A".into(), "short".into()),
            ("AB".into(), "long".into()),
            ("BA".into(), "overlap".into()),
        ]
        .into(),
        ..Default::default()
    };
    let bytes = b"^XA^PW600^LL300^FO20,20^FD-ABA-BAAB!^FS^XZ";
    let reviewed = import_zpl_with_stock(bytes, &options, None)
        .unwrap()
        .imported;
    let old = import(InputFormat::Zpl, bytes, &options).unwrap();
    assert_eq!(reviewed.template, old.template);
    assert_eq!(reviewed.diagnostics, old.diagnostics);
    let ir::Content::Field { value, .. } = &reviewed.template.elements[0].content else {
        unreachable!()
    };
    use ir::Expr::{Concat, Field, Literal};
    assert_eq!(
        value,
        &Concat(vec![
            Literal("-".into()),
            Field("long".into()),
            Field("short".into()),
            Literal("-".into()),
            Field("overlap".into()),
            Field("long".into()),
            Literal("!".into()),
        ])
    );
}

#[test]
fn typed_review_limits_leave_legacy_errors_and_malformed_graphics_distinct() {
    let options = ImportOptions::default();
    let review = |bytes: &[u8]| import_zpl_with_stock(bytes, &options, None);
    let legacy = |bytes: &[u8]| import(InputFormat::Zpl, bytes, &options);
    // The second case exceeds the retained budget by one packed byte. The
    // payload is deliberately short: refusal must precede any expansion.
    for data in [
        b"^XA^GFA,2000001,2000001,1,00^FS^XZ".as_slice(),
        b"^XA^GFA,1,1,1,FF^FS^GFA,2000000,2000000,1,00^FS^XZ".as_slice(),
    ] {
        assert!(matches!(
            review(data),
            Err(FormatError::Invalid(Invalid::RasterBudget))
        ));
        assert!(matches!(legacy(data), Err(FormatError::Parse { .. })));
    }
    assert!(matches!(
        review(b"^XA^GFA,2,2,1,00^FS^XZ"),
        Err(FormatError::Parse { .. })
    ));
    let too_many = format!("^XA{}^XZ", "^LH0,0".repeat(100_000));
    assert!(matches!(
        review(too_many.as_bytes()),
        Err(FormatError::InputTooLarge)
    ));
    assert!(matches!(
        legacy(too_many.as_bytes()),
        Err(FormatError::Parse { .. })
    ));

    // A compact field can expand substantially when each token references a
    // long name. Review must refuse the expansion before binding the result.
    let amplified = ImportOptions {
        tokens: [("X".into(), "n".repeat(256))].into(),
        ..Default::default()
    };
    let repeated = format!("^XA^A0N,10,5^FD{}^FS^XZ", "X".repeat(65_537));
    assert!(matches!(
        import_zpl_with_stock(repeated.as_bytes(), &amplified, None),
        Err(FormatError::InputTooLarge)
    ));

    let overflow = ImportOptions {
        tokens: (0..257)
            .map(|i| (format!("[{i}]"), format!("v{i}")))
            .collect(),
        ..Default::default()
    };
    assert!(matches!(
        import_zpl_with_stock(b"^XA^XZ", &overflow, None),
        Err(FormatError::InputTooLarge)
    ));
    assert!(matches!(
        import(InputFormat::Zpl, b"^XA^XZ", &overflow),
        Err(FormatError::Parse { .. })
    ));
}
