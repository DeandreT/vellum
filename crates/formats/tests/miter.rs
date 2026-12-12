use formats::{
    CompileOptions, FormatError, ImportOptions, InputFormat, OutputFormat, compile, import,
};
use ir::{Content, PathOp, Record};
use lopdf::{Document, Object, content::Content as Operations};

#[test]
fn strict_pdf_path_round_trip_accepts_only_the_supported_miter_limit() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="50mm" viewBox="0 0 100 50">
        <path d="M10 10.5 L12 0.5 L14 10.5" stroke="black" stroke-width="0.5" fill="none"/>
    </svg>"#;
    let options = ImportOptions::default();
    let source = import(InputFormat::Svg, svg, &options).unwrap();
    let pdf = compile(
        &source.template,
        &Record::new(),
        OutputFormat::Pdf,
        CompileOptions::default(),
    )
    .unwrap();
    let recovered = import(InputFormat::Pdf, &pdf.bytes, &options).unwrap();
    recovered.require_conversion(true).unwrap();
    assert!(recovered.template.elements.iter().any(|el| matches!(
        &el.content, Content::Vector { path, style }
        if matches!(path.as_slice(), [PathOp::Move { .. }, PathOp::Line { .. }, PathOp::Line { .. }])
            && (style.stroke.mm() - 0.5).abs() < 0.0001
    )));

    let mut doc = Document::load_mem(&pdf.bytes).unwrap();
    let page = doc.get_pages()[&1];
    let mut stream = Operations::decode(&doc.get_page_content(page).unwrap()).unwrap();
    for operands in [
        vec![Object::Integer(8)],
        vec![],
        vec![Object::Name(b"four".to_vec())],
        vec![Object::Integer(4), Object::Integer(4)],
    ] {
        stream
            .operations
            .iter_mut()
            .find(|op| op.operator == "M")
            .unwrap()
            .operands = operands;
        doc.change_page_content(page, stream.encode().unwrap())
            .unwrap();
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let unsupported = import(InputFormat::Pdf, &bytes, &options).unwrap();
        assert!(matches!(
            unsupported.require_conversion(true),
            Err(FormatError::StrictImport)
        ));
    }
}
