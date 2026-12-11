use std::io::Cursor;

use formats::{CompileOptions, ImportOptions, InputFormat, OutputFormat, compile, import};
use ir::{Content, Dpi, Record, Sha256Digest, Template};

const CARTON: &[u8] = include_bytes!("../../../examples/carton-4x6.vellum");
const CARTON_DATA: &[u8] = include_bytes!("../../../examples/carton-data.json");

#[test]
fn all_export_formats_are_deterministic_and_print_dimensions_match() {
    let template = Template::from_json(CARTON).unwrap();
    let record: Record = serde_json::from_slice(CARTON_DATA).unwrap();
    for (target, prefix) in [
        (OutputFormat::Zpl, &b"^XA\n^PW812^LL1218"[..]),
        (OutputFormat::Epl, &b"N\r\nq812\r\nQ1218,20"[..]),
        (
            OutputFormat::Tspl,
            &b"SIZE 101.6 mm,152.4 mm\r\nGAP 2.5 mm,0 mm"[..],
        ),
        (OutputFormat::Cpcl, &b"! 0 200 200 1218 1"[..]),
        (OutputFormat::Svg, &b"<svg "[..]),
        (OutputFormat::Html, &b"<!doctype html>"[..]),
        (OutputFormat::Pdf, &b"%PDF-"[..]),
        (OutputFormat::Png, &b"\x89PNG\r\n\x1a\n"[..]),
    ] {
        let a = compile(&template, &record, target, CompileOptions::default()).unwrap();
        let b = compile(&template, &record, target, CompileOptions::default()).unwrap();
        assert!(a.bytes.starts_with(prefix), "{target:?}");
        assert_eq!(a.bytes, b.bytes, "{target:?}");
        assert_eq!(a.sha256, Sha256Digest::of(&a.bytes));
        assert_eq!(a.sha256, b.sha256);
        match target {
            OutputFormat::Svg | OutputFormat::Html => {
                let text = std::str::from_utf8(&a.bytes).unwrap();
                assert!(text.contains("viewBox=\"0 0 101.6 152.4\""));
                assert!(text.contains("<text") && text.contains(">RNO DC-04</text>"));
                assert!(text.contains("<path shape-rendering=\"crispEdges\""));
                if target == OutputFormat::Html {
                    assert!(text.contains("@page{size:101.6mm 152.4mm;margin:0}"));
                    assert!(!text.contains("<script") && !text.contains("<link"));
                }
            }
            OutputFormat::Pdf => {
                let pdf = lopdf::Document::load_mem(&a.bytes).unwrap();
                assert!(pdf.extract_text(&[1]).unwrap().contains("RNO DC-04"));
                let recovered =
                    import(InputFormat::Pdf, &a.bytes, &ImportOptions::default()).unwrap();
                assert!((recovered.template.stock.width.mm() - 101.6).abs() < 0.000_1);
                assert!((recovered.template.stock.height.mm() - 152.4).abs() < 0.000_1);
                assert!(recovered.template.elements.iter().any(
                    |el| matches!(&el.content, Content::Text { text, .. } if text == "RNO DC-04")
                ));
            }
            OutputFormat::Png => {
                let reader = png::Decoder::new(Cursor::new(&a.bytes))
                    .read_info()
                    .unwrap();
                assert_eq!((reader.info().width, reader.info().height), (812, 1218));
                let dpi = Dpi::try_from(300).unwrap();
                let png_300 = compile(&template, &record, target, CompileOptions { dpi }).unwrap();
                let reader = png::Decoder::new(Cursor::new(&png_300.bytes))
                    .read_info()
                    .unwrap();
                assert_eq!((reader.info().width, reader.info().height), (1200, 1800));
            }
            _ => (),
        }
    }
}

#[test]
fn svg_reconstructs_editable_text_vectors_and_inline_raster_without_network() {
    let test = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4in" height="2in" viewBox="0 0 101.6 50.8">
      <title>Dock placard</title>
      <g transform="translate(5,6)" fill="black">
        <text x="2" y="5" font-size="5" font-family="monospace">Bay &amp; 07</text>
        <circle cx="8" cy="13" r="3"/>
        <rect x="20" y="15" width="16" height="9" fill="none" stroke="black" stroke-width="1"/>
        <line x1="0" y1="20" x2="15" y2="21" stroke="black" stroke-width="0.25"/>
        <path d="M30 27q5 -5 10 0l-5 5z"/>
      </g>
      <image href="https://example.invalid/asset.png" width="10" height="10"/>
      <script>throw "never evaluates"</script>
    </svg>"#;
    let options = ImportOptions::default();
    let imported = import(InputFormat::Svg, test, &options).unwrap();
    assert_eq!(imported.template.elements.len(), 5);
    assert_eq!(imported.template.name, "Dock placard");
    assert_eq!(imported.template.elements[0].bounds.x.mm(), 7.0);
    assert!(
        matches!(&imported.template.elements[0].content, Content::Text { text, .. } if text == "Bay & 07")
    );
    assert!(
        matches!(&imported.template.elements[4].content, Content::Vector { path, .. } if path.len() == 4)
    );
    assert!(imported.diagnostics.iter().any(|d| d.location == "script"));
    assert!(imported.diagnostics.iter().any(|d| d.location == "image"));

    let doc = Template::from_json(CARTON).unwrap();
    let mut miniature = doc.clone();
    miniature.elements.truncate(1);
    miniature.elements[0].content = Content::Raster {
        width: 2,
        height: 2,
        grayscale: vec![0, 80, 160, 255],
    };
    for (source, target) in [
        (InputFormat::Svg, OutputFormat::Svg),
        (InputFormat::Pdf, OutputFormat::Pdf),
    ] {
        let rendered = compile(
            &miniature,
            &Record::new(),
            target,
            CompileOptions::default(),
        )
        .unwrap();
        let recovered = import(source, &rendered.bytes, &options).unwrap();
        assert!(
            recovered
                .template
                .elements
                .iter()
                .any(|el| el.content == miniature.elements[0].content)
        );
        if source == InputFormat::Svg {
            let svg = String::from_utf8(rendered.bytes).unwrap();
            let svg = svg.replace(" preserveAspectRatio=\"none\"", "");
            let fit = import(InputFormat::Svg, svg.as_bytes(), &options).unwrap();
            let el = fit
                .template
                .elements
                .iter()
                .find(|el| matches!(el.content, Content::Raster { .. }))
                .unwrap();
            assert_eq!(
                el.bounds.height.mm(),
                miniature.elements[0].bounds.height.mm()
            );
            assert_eq!(el.bounds.width, el.bounds.height);
            assert!(el.bounds.x > miniature.elements[0].bounds.x);
        }
    }
}

#[test]
fn pdf_q_restores_text_parameters_without_restoring_text_position() {
    let mut template = Template::from_json(CARTON).unwrap();
    template.elements.clear();
    let rendered = compile(
        &template,
        &Record::new(),
        OutputFormat::Pdf,
        CompileOptions::default(),
    )
    .unwrap();
    let mut pdf = lopdf::Document::load_mem(&rendered.bytes).unwrap();
    let page = pdf.get_pages()[&1];
    let content = pdf.add_object(lopdf::Stream::new(
        lopdf::Dictionary::new(),
        b"BT /F0 8 Tf 1 0 0 1 30 380 Tm (Small) Tj q /F0 24 Tf (large) Tj Q (small again) Tj ET"
            .to_vec(),
    ));
    pdf.get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Contents", content);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let recovered = import(InputFormat::Pdf, &bytes, &ImportOptions::default()).unwrap();
    let [small, large, after] = recovered.template.elements.as_slice() else {
        panic!("expected three text runs");
    };
    let Content::Text {
        style: small_style, ..
    } = &small.content
    else {
        panic!("expected PDF text");
    };
    let Content::Text {
        style: large_style, ..
    } = &large.content
    else {
        panic!("expected PDF text");
    };
    let Content::Text {
        style: after_style, ..
    } = &after.content
    else {
        panic!("expected PDF text");
    };
    assert_eq!(small_style.size, after_style.size);
    assert!(large_style.size > after_style.size);
    assert!(after.bounds.x > large.bounds.x && large.bounds.x > small.bounds.x);
}

#[test]
fn pdf_recovers_one_bit_artwork_with_row_padding_and_inverted_decode() {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut pdf = Document::with_version("1.4");
    let pages = pdf.new_object_id();
    let photo = pdf.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 1,
            "Width" => 9,
            "Height" => 2,
            "Decode" => vec![Object::Integer(1), Object::Integer(0)],
        },
        vec![0xff, 0x00, 0x00, 0xff],
    ));
    let commands = pdf.add_object(Stream::new(
        dictionary! {},
        b"q 288 0 0 432 0 0 cm /F05 Do Q".to_vec(),
    ));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "Contents" => commands,
        "MediaBox" => vec![0.into(), 0.into(), 288.into(), 432.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "F05" => photo } },
    });
    pdf.objects.insert(
        pages,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page)],
            "Count" => 1,
        }
        .into(),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();

    let doc = import(InputFormat::Pdf, &bytes, &ImportOptions::default()).unwrap();
    doc.require_resolved().unwrap();
    assert!(doc.template.variables.is_empty());
    let [art] = doc.template.elements.as_slice() else {
        panic!("expected one placed image");
    };
    assert!((art.bounds.width.mm() - 101.6).abs() < 0.000_1);
    assert!((art.bounds.height.mm() - 152.4).abs() < 0.000_1);
    assert_eq!(
        art.content,
        Content::Raster {
            width: 9,
            height: 2,
            grayscale: [vec![0; 8], vec![255; 9], vec![0]].concat(),
        }
    );

    pdf.get_object_mut(photo)
        .unwrap()
        .as_stream_mut()
        .unwrap()
        .dict
        .set("Filter", Object::Name(b"DCTDecode".to_vec()));
    bytes.clear();
    pdf.save_to(&mut bytes).unwrap();
    let unsupported = import(InputFormat::Pdf, &bytes, &ImportOptions::default()).unwrap();
    assert!(unsupported.template.elements.is_empty());
    assert!(
        unsupported
            .require_resolved()
            .unwrap_err()
            .to_string()
            .contains("/F05")
    );

    let image_type = pdf.add_object(Object::Name(b"Image".to_vec()));
    pdf.get_object_mut(photo)
        .unwrap()
        .as_stream_mut()
        .unwrap()
        .dict
        .set("Subtype", image_type);
    pdf.objects.insert(
        commands,
        Stream::new(dictionary! {}, b"/F05 Do 30 50 10 10 re f".to_vec()).into(),
    );
    bytes.clear();
    pdf.save_to(&mut bytes).unwrap();
    let indirect = import(InputFormat::Pdf, &bytes, &ImportOptions::default()).unwrap();
    assert_eq!(indirect.template.elements.len(), 1);
    assert!(matches!(
        indirect.require_conversion(false),
        Err(formats::FormatError::Migration { location, .. }) if location == "/F05"
    ));

    let form = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 1.into(), 1.into()],
        },
        b"0 0 1 1 re f".to_vec(),
    );
    pdf.objects.insert(photo, form.into());
    bytes.clear();
    pdf.save_to(&mut bytes).unwrap();
    let with_form = import(InputFormat::Pdf, &bytes, &ImportOptions::default()).unwrap();
    assert_eq!(with_form.template.elements.len(), 1);
    with_form.require_conversion(false).unwrap();
    assert!(matches!(
        with_form.require_conversion(true),
        Err(formats::FormatError::StrictImport)
    ));
}

#[test]
fn rejects_missing_binding_and_invalid_pdf_page() {
    let template = Template::from_json(CARTON).unwrap();
    assert!(matches!(
        compile(
            &template,
            &Record::new(),
            OutputFormat::Pdf,
            CompileOptions::default()
        ),
        Err(formats::FormatError::Binding { .. })
    ));
    let data = serde_json::from_slice(CARTON_DATA).unwrap();
    let pdf = compile(
        &template,
        &data,
        OutputFormat::Pdf,
        CompileOptions::default(),
    )
    .unwrap();
    assert!(
        import(
            InputFormat::Pdf,
            &pdf.bytes,
            &ImportOptions {
                pdf_page: 2,
                ..Default::default()
            }
        )
        .is_err()
    );
}
