use editor::studio::{InsertKind, Output, Property, Sample, Studio};
use formats::{CompileOptions, OutputFormat, ThermalOutput, ThermalProfile};
use ir::{Content, Dpi, Record, Sha256Digest, Unit};

const LATIN: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf");
const ARABIC: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Arabic.ttf");
const BOLD: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03LatinBold.ttf");

#[test]
fn first_face_requires_one_unlocked_layer_and_preserves_redo() {
    let mut studio = Studio::new(Sample::Bin).unwrap();
    studio
        .create_blank("Protected", "90", "55", Unit::Mm)
        .unwrap();
    studio.insert(InsertKind::Text).unwrap();
    studio.insert(InsertKind::Text).unwrap();
    let other = studio.selected().unwrap().id.clone();
    studio.editor.select(["text", &other]).unwrap();
    assert!(!studio.can_embed_text_font());
    assert!(studio.embed_text_font("Latin", LATIN.to_vec()).is_err());
    studio.editor.select(["text"]).unwrap();
    studio.editor.set_selection_locked(true).unwrap();
    let locked = studio.revision().unwrap();
    studio.editor.set_selection_locked(false).unwrap();
    studio.history(false).unwrap();
    assert!(!studio.can_embed_text_font());
    assert!(matches!(
        studio.embed_text_font("Latin", LATIN.to_vec()),
        Err(editor::studio::StudioError::Editor(
            editor::EditError::LockedLayer(_)
        ))
    ));
    assert_eq!(studio.revision().unwrap(), locked);
    studio.history(true).unwrap();
    assert!(studio.can_embed_text_font());
    studio.embed_text_font("Latin", LATIN.to_vec()).unwrap();
    assert_eq!(studio.editor.template().schema_version, 4);
}

#[test]
fn schema_four_survives_heading_rows_and_form_with_unused_fallback() {
    let mut studio = Studio::new(Sample::Bin).unwrap();
    studio
        .import(
            "lines.vellum",
            include_bytes!("../../../qualification/f03/order-lines.vellum"),
            "",
            None,
        )
        .unwrap();
    studio.insert(InsertKind::Text).unwrap();
    studio.set_property(Property::Text, "0042").unwrap();
    studio.embed_text_font("Latin", LATIN.to_vec()).unwrap();
    studio.embed_text_font("Bold", BOLD.to_vec()).unwrap();
    studio.editor.select(["heading"]).unwrap();
    studio.set_property(Property::ShapedSize, "2.75").unwrap();
    studio.editor.select(["detail"]).unwrap();
    studio.set_property(Property::RepeatCondition, "").unwrap();
    let plain = studio.revision().unwrap();
    assert_eq!(
        serde_json::to_value(plain.manifest()).unwrap()["package_version"],
        1
    );
    let mut missing = plain.verify().unwrap();
    assert_eq!(missing.schema_version, 4);
    missing.fonts.remove(&Sha256Digest::of(BOLD)).unwrap();
    ir::RevisionPackage::new(&missing)
        .unwrap()
        .verify()
        .unwrap();
    studio
        .editor
        .edit_presentation(editor::PresentationEdit::Save {
            title: "Order".into(),
            index: None,
            field: ir::FormField {
                variable: "order_lines".into(),
                label: "Lines".into(),
            },
        })
        .unwrap();
    let portable = studio.revision().unwrap();
    assert_eq!(
        serde_json::to_value(portable.manifest()).unwrap()["package_version"],
        2
    );
    let intact = portable.verify().unwrap();
    assert_eq!(intact.schema_version, 4);
    missing.operator_form = intact.operator_form.clone();
    missing.validate().unwrap();
    assert!(matches!(
        ir::RevisionPackage::new(&missing),
        Err(ir::Invalid::Font(_))
    ));
    studio.history(false).unwrap();
    assert_eq!(studio.revision().unwrap(), plain);
    studio.history(true).unwrap();
    assert_eq!(studio.revision().unwrap(), portable);
}

#[test]
fn registered_thermal_underline_moves_with_glyphs() {
    let mut studio = line();
    studio.dpi = Dpi::THERMAL;
    studio.set_property(Property::RunText(0), "0042").unwrap();
    studio
        .set_property(Property::RunUnderline(0), "yes")
        .unwrap();
    let mut registered = studio.editor.template().clone();
    registered.stock_profile = Some(ir::StockProfile {
        offset: ir::Point {
            x: ir::Length::new(2., Unit::Mm).unwrap(),
            y: ir::Length::new(1., Unit::Mm).unwrap(),
        },
        ..Default::default()
    });
    studio.set_property(Property::X, "10").unwrap();
    studio.set_property(Property::Y, "6").unwrap();
    let expected = packed_zpl(&studio);
    studio
        .import(
            "offset.vellum",
            &registered.canonical_json().unwrap(),
            "",
            None,
        )
        .unwrap();
    assert_eq!(packed_zpl(&studio), expected);
}

#[test]
fn overlapping_phrases_leave_both_history_stacks_intact() {
    let mut studio = line();
    let before = studio.revision().unwrap();
    studio
        .set_property(Property::RunText(0), "LOT LOT LOT")
        .unwrap();
    let ambiguous = studio.revision().unwrap();
    studio
        .set_property(Property::RunText(0), "LOTTO LOT LOT")
        .unwrap();
    let unique = studio.revision().unwrap();
    studio.history(false).unwrap();
    assert!(studio.set_property(Property::Emphasize, "LOT LOT").is_err());
    assert_eq!(studio.revision().unwrap(), ambiguous);
    studio.history(true).unwrap();
    assert_eq!(studio.revision().unwrap(), unique);
    studio.history(false).unwrap();
    studio.history(false).unwrap();
    assert_eq!(studio.revision().unwrap(), before);
    studio.history(true).unwrap();
    studio.history(true).unwrap();
    studio.set_property(Property::Emphasize, "LOT LOT").unwrap();
    assert!(
        studio
            .properties()
            .contains(&(Property::RunUnderline(1), "yes".into()))
    );
}

fn packed_zpl(studio: &Studio) -> (usize, Vec<u8>) {
    let zpl = String::from_utf8(studio.render(OutputFormat::Zpl).unwrap().bytes).unwrap();
    let graphic = zpl
        .split_once("^GFA,")
        .unwrap()
        .1
        .split_once("^FS")
        .unwrap()
        .0;
    let mut fields = graphic.split(',');
    let count = fields.next().unwrap().parse::<usize>().unwrap();
    assert_eq!(fields.next().unwrap(), count.to_string());
    let stride = fields.next().unwrap().parse::<usize>().unwrap();
    let hex = fields.next().unwrap();
    assert_eq!(hex.len(), 2 * count);
    let bytes = (0..count)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
        .collect();
    (stride, bytes)
}

#[test]
fn thermal_underline_survives_subdot_placement_and_shrink_in_packed_bytes() {
    let mut studio = line();
    studio.dpi = Dpi::THERMAL;
    studio.set_property(Property::RunText(0), "0042").unwrap();
    studio
        .set_property(Property::ShapedOverflow, "shrink")
        .unwrap();
    // F03 Latin ascender 1069, descender -293, units/em 1000.
    // At 1.5 mm the 0.72-dot stroke straddles a dot boundary at both offsets.
    for (size, height, effective) in [("1.5", "8", 1.5), ("4", "2.043", 1.5), ("3", "8", 3.)] {
        studio.set_property(Property::Height, height).unwrap();
        studio.set_property(Property::ShapedSize, size).unwrap();
        for y in [5.205_f64, 5.212] {
            studio.set_property(Property::Y, &y.to_string()).unwrap();
            let (stride, plain) = packed_zpl(&studio);
            studio
                .set_property(Property::RunUnderline(0), "yes")
                .unwrap();
            let (_, marked) = packed_zpl(&studio);
            let scale = 203. / 25.4;
            let row = ((y + 1.199 * effective) * scale).floor() as usize;
            let bit = |bytes: &[u8], x: usize| bytes[row * stride + x / 8] & (0x80 >> (x % 8));
            for x in 65..85 {
                assert_eq!(bit(&plain, x), 0);
                assert_ne!(bit(&marked, x), 0, "{size} mm at y={y}, x={x}, row={row}");
            }
            assert_eq!(
                studio
                    .render(OutputFormat::Zpl)
                    .unwrap()
                    .diagnostics
                    .iter()
                    .any(|d| d.code == "text_shrunk"),
                size == "4"
            );
            studio.history(false).unwrap();
        }
    }
    studio
        .set_property(Property::RunUnderline(0), "yes")
        .unwrap();
    studio.set_property(Property::Height, "1").unwrap();
    assert!(
        studio
            .render(OutputFormat::Zpl)
            .unwrap_err()
            .to_string()
            .contains("underline")
    );
    for format in [OutputFormat::Pdf, OutputFormat::Svg] {
        studio.render(format).unwrap();
    }
}

fn line() -> Studio {
    let mut studio = Studio::new(Sample::Bin).unwrap();
    studio
        .create_blank("F03 emphasis", "54", "43", Unit::Mm)
        .unwrap();
    studio.dpi = Dpi::try_from(300).unwrap();
    studio.insert(InsertKind::Text).unwrap();
    for (property, value) in [
        (Property::Text, "رقم 0042 — Cafe\u{301}"),
        (Property::X, "8"),
        (Property::Y, "5"),
        (Property::Width, "35"),
        (Property::Height, "8"),
        (Property::TextSize, "3"),
    ] {
        studio.set_property(property, value).unwrap();
    }
    let original = studio.revision().unwrap();
    studio.embed_text_font("Latin", LATIN.to_vec()).unwrap();
    assert_eq!(studio.editor.template().schema_version, 4);
    studio.history(false).unwrap();
    assert_eq!(studio.revision().unwrap(), original);
    studio.history(true).unwrap();
    studio.embed_text_font("Arabic", ARABIC.to_vec()).unwrap();
    studio.embed_text_font("Latin Bold", BOLD.to_vec()).unwrap();
    studio
}

#[test]
fn edits_emphasis_from_blank_and_reopens_one_physical_line() {
    let mut studio = line();
    let bounds = studio.selected().unwrap().bounds;
    let plain = studio.render(OutputFormat::Svg).unwrap();
    assert!(
        plain
            .diagnostics
            .iter()
            .any(|d| d.code == "font_substitution")
    );
    studio.set_property(Property::Emphasize, "0042").unwrap();
    let underlined = studio.render(OutputFormat::Svg).unwrap();
    assert_ne!(underlined.bytes, plain.bytes);
    studio
        .set_property(Property::RunFont(1), "Latin Bold")
        .unwrap();
    let bold = studio.render(OutputFormat::Svg).unwrap();
    assert_ne!(bold.bytes, underlined.bytes);
    assert!(
        bold.diagnostics
            .iter()
            .any(|d| d.code == "font_used" && d.message.contains(Sha256Digest::of(BOLD).as_str()))
    );
    studio.set_property(Property::RunText(1), "0107").unwrap();
    assert_eq!(
        studio.editor.preview_value("text").unwrap().as_deref(),
        Some("رقم 0107 — Cafe\u{301}")
    );
    studio.history(false).unwrap();
    assert_eq!(studio.render(OutputFormat::Svg).unwrap().bytes, bold.bytes);
    studio.history(true).unwrap();
    let template = studio.editor.template().clone();
    let Content::RichText { spans, style } = &template.elements[0].content else {
        panic!("expected one editable line")
    };
    assert_eq!(spans.len(), 3);
    assert_eq!(spans[1].font, Some(Sha256Digest::of(BOLD)));
    assert!(spans[1].underline);
    assert_eq!(
        style.fallback,
        [Sha256Digest::of(ARABIC), Sha256Digest::of(BOLD)]
    );
    assert_eq!(template.fonts[&Sha256Digest::of(BOLD)].bytes(), BOLD);
    let mut reopened = Studio::new(Sample::Carton).unwrap();
    reopened.dpi = studio.dpi;
    for (output, path) in [
        (Output::Template, "moved/rich.vellum"),
        (Output::Package, "moved/rich.vpack"),
    ] {
        studio.output = output;
        let saved = studio.artifact().unwrap();
        reopened.import(path, &saved.bytes, "", None).unwrap();
        assert_eq!(reopened.editor.template(), &template);
        reopened.output = output;
        assert_eq!(reopened.artifact().unwrap(), saved);
        assert_eq!(reopened.editor.template().elements.len(), 1);
        reopened.editor.select(["text"]).unwrap();
        assert_eq!(reopened.selected().unwrap().bounds, bounds);
        for kind in Output::ALL {
            let Output::Render(format) = kind else {
                continue;
            };
            let result = reopened.render(format).unwrap();
            assert_eq!(result.bytes, studio.render(format).unwrap().bytes);
            if format.is_thermal() {
                assert!(
                    result
                        .diagnostics
                        .iter()
                        .any(|d| d.code == "thermal_raster")
                );
            }
        }
        reopened.set_property(Property::RunText(1), "0042").unwrap();
        assert_eq!(
            reopened.render(OutputFormat::Svg).unwrap().bytes,
            bold.bytes
        );
        assert_eq!(reopened.selected().unwrap().bounds, bounds);
    }
}

#[test]
fn rejects_broken_clusters_unavailable_faces_overflow_and_native_loss() {
    let mut studio = line();
    let original = studio.revision().unwrap();
    for part in ["Cafe", "قم"] {
        assert!(studio.set_property(Property::Emphasize, part).is_err());
        assert_eq!(studio.revision().unwrap(), original);
    }
    studio.set_property(Property::Emphasize, "رقم").unwrap();
    assert!(
        studio
            .set_property(Property::RunFont(0), "missing")
            .is_err()
    );
    studio
        .set_property(Property::RunFont(0), "Latin Bold")
        .unwrap();
    assert!(
        studio
            .render(OutputFormat::Pdf)
            .unwrap_err()
            .to_string()
            .contains("selected run font")
    );
    studio.history(false).unwrap();
    let mut older = studio.editor.template().clone();
    older.schema_version = 3;
    assert!(older.validate().is_err());
    studio.set_property(Property::ShapedSize, "30").unwrap();
    assert!(
        studio
            .render(OutputFormat::Pdf)
            .unwrap_err()
            .to_string()
            .contains("overflows")
    );
    studio
        .set_property(Property::ShapedOverflow, "shrink")
        .unwrap();
    let reduced = studio.render(OutputFormat::Pdf).unwrap();
    assert!(reduced.diagnostics.iter().any(|d| d.code == "text_shrunk"));
    let profile = ThermalProfile {
        format: OutputFormat::Zpl,
        dpi: studio.dpi,
        output: ThermalOutput::Native,
        media: None,
    };
    let error = profile
        .compile(
            studio.editor.template(),
            &Record::new(),
            OutputFormat::Zpl,
            CompileOptions { dpi: studio.dpi },
            None,
        )
        .unwrap_err();
    assert!(error.to_string().contains("native-only"), "{error}");
}
