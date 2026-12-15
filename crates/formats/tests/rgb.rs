use std::io::Cursor;

use formats::{
    CompileOptions, ImportOptions, InputFormat, OutputFormat, ThermalOutput, ThermalProfile,
    compile, import,
};
use ir::{Content, Dpi, Invalid, Length, Record, RevisionPackage, Template, Unit};

// Both samples round to 54 in the legacy luminance conversion.
const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 76, 0];

fn design() -> Template {
    let mut label = Template::from_json(
        br#"{
        "schema_version":1, "name":"Bands", "stock":{"width":8,"height":4},
        "elements":[{"id":"back","name":"Artwork","bounds":{"x":0,"y":0,"width":4,"height":4},
          "content":{"kind":"raster","width":1,"height":1,"grayscale":[54]}}]
    }"#,
    )
    .unwrap();
    label.elements[0].content = Content::rgb_raster(1, 2, [RED, GREEN].concat()).unwrap();
    let mut front = label.elements[0].clone();
    front.id = "front".into();
    front.content = Content::rgb_raster(1, 2, [GREEN, RED].concat()).unwrap();
    label.elements.push(front);
    label
}

fn options() -> CompileOptions {
    CompileOptions {
        dpi: Dpi::try_from(254).unwrap(),
    }
}

fn png(label: &Template) -> (png::ColorType, Vec<u8>) {
    let image = compile(label, &Record::new(), OutputFormat::Png, options()).unwrap();
    let mut reader = png::Decoder::new(Cursor::new(image.bytes))
        .read_info()
        .unwrap();
    let mut samples = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut samples).unwrap();
    assert_eq!((frame.width, frame.height), (80, 40));
    (frame.color_type, samples)
}

#[test]
fn stacked_artwork_remains_editable_after_reopen() {
    let original = design();
    let saved = original.canonical_json().unwrap();
    assert!(
        std::str::from_utf8(&saved)
            .unwrap()
            .contains("\"kind\":\"rgb_raster\"")
    );
    let package = RevisionPackage::new(&Template::from_json(&saved).unwrap()).unwrap();
    let wire = serde_json::to_vec(&package).unwrap();
    let mut opened = serde_json::from_slice::<RevisionPackage>(&wire)
        .unwrap()
        .verify()
        .unwrap();
    assert_eq!(opened, original);
    for moved in [false, true] {
        if moved {
            opened.elements[1].bounds.x = Length::new(4., Unit::Mm).unwrap();
        }
        let (color, pixels) = png(&opened);
        assert_eq!(color, png::ColorType::Rgb);
        for (y, row) in pixels.chunks_exact(80 * 3).enumerate() {
            let (back, front) = if y < 20 { (RED, GREEN) } else { (GREEN, RED) };
            assert_eq!(row[..40 * 3], if moved { back } else { front }.repeat(40));
            assert_eq!(
                row[40 * 3..],
                if moved { front } else { [255; 3] }.repeat(40)
            );
        }
    }
}

#[test]
fn svg_and_pdf_keep_both_sources_in_paint_order() {
    let label = design();
    for (target, source) in [
        (OutputFormat::Svg, InputFormat::Svg),
        (OutputFormat::Pdf, InputFormat::Pdf),
    ] {
        let bytes = compile(&label, &Record::new(), target, options())
            .unwrap()
            .bytes;
        if target == OutputFormat::Pdf {
            assert!(String::from_utf8_lossy(&bytes).contains("/DeviceRGB"));
        } else {
            let html = compile(&label, &Record::new(), OutputFormat::Html, options()).unwrap();
            assert!(
                String::from_utf8(html.bytes)
                    .unwrap()
                    .contains(std::str::from_utf8(&bytes).unwrap())
            );
        }
        let recovered = import(source, &bytes, &ImportOptions::default()).unwrap();
        let images: Vec<_> = recovered
            .template
            .elements
            .iter()
            .filter_map(|e| match &e.content {
                Content::RgbRaster { .. } => Some(&e.content),
                _ => None,
            })
            .collect();
        assert_eq!(
            images,
            [&label.elements[0].content, &label.elements[1].content]
        );
    }
}

#[test]
fn large_pair_reopens_within_the_document_limit() {
    let mut label = design();
    for (el, color) in label.elements.iter_mut().zip([RED, GREEN]) {
        el.content = Content::rgb_raster(1100, 2000, color.repeat(2_200_000)).unwrap();
    }
    let bytes = serde_json::to_vec_pretty(&label).unwrap();
    assert!(bytes.len() < 17_610_000 && bytes.len() < formats::MAX_INPUT_BYTES);
    let reopened = Template::from_json(&bytes).unwrap();
    assert_eq!(
        RevisionPackage::new(&reopened).unwrap().verify().unwrap(),
        label
    );
}

#[test]
fn rejects_invalid_rgb_and_combined_budget_overflow() {
    let bad = br#"{"kind":"rgb_raster","width":1,"height":1,"rgb":"!xyz"}"#;
    assert!(serde_json::from_slice::<Content>(bad).is_err());
    for (w, h, n) in [
        (0, 1, 0),
        (1, 1, 2),
        (1, 1, 4),
        (8193, 1, 8193 * 3),
        (u32::MAX, u32::MAX, 0),
    ] {
        assert!(Content::rgb_raster(w, h, vec![0; n]).is_none());
    }
    let mut label = design();
    label.elements[0].content = Content::RgbRaster {
        width: 1,
        height: 2,
        rgb: vec![0; 5],
    };
    assert!(RevisionPackage::new(&label).is_err());
    label.elements[0].content = Content::Raster {
        width: 4000,
        height: 4000,
        grayscale: vec![0; ir::MAX_PIXELS],
    };
    assert!(matches!(label.validate(), Err(Invalid::RasterBudget)));
}

#[test]
fn monochrome_refuses_color_but_preserves_gray() {
    let mut label = design();
    for format in [
        OutputFormat::Zpl,
        OutputFormat::Epl,
        OutputFormat::Cpcl,
        OutputFormat::Tspl,
    ] {
        let error = compile(&label, &Record::new(), format, options()).unwrap_err();
        assert!(error.to_string().contains("cannot preserve RGB"));
        for output in [ThermalOutput::Native, ThermalOutput::Raster] {
            let profile = ThermalProfile {
                format,
                dpi: options().dpi,
                output,
                media: None,
            };
            let error = profile
                .compile(&label, &Record::new(), format, options(), None)
                .unwrap_err();
            assert!(error.to_string().contains("cannot preserve RGB"));
        }
    }
    label.elements.truncate(1);
    label.elements[0].content = Content::Raster {
        width: 1,
        height: 1,
        grayscale: vec![54],
    };
    let (color, pixels) = png(&label);
    assert_eq!(color, png::ColorType::Grayscale);
    assert_eq!(pixels, [vec![54; 40], vec![255; 40]].concat().repeat(40));
    assert!(compile(&label, &Record::new(), OutputFormat::Zpl, options()).is_ok());
}
