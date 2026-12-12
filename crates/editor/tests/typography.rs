use editor::studio::{Output, Property, Sample, Studio};
use formats::OutputFormat;
use ir::{Content, Dpi, EmbeddedFont, Sha256Digest, TextDirection, TextOverflow, TypographyStyle};

const SEED: &[u8] = include_bytes!("../../../qualification/f03/typography-seed.vellum");
const LATIN: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf");
const HAN: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Han.otf");
const ARABIC: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Arabic.ttf");
const MISSING: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[test]
fn studio_selects_retained_faces_reports_substitution_and_reopens_print_geometry() {
    let mut template = ir::Template::from_json(SEED).unwrap();
    template.schema_version = ir::TYPOGRAPHY_SCHEMA_VERSION;
    for (name, bytes) in [("Latin", LATIN), ("Han", HAN), ("Arabic", ARABIC)] {
        let font = EmbeddedFont::new(name.into(), bytes.to_vec()).unwrap();
        template.fonts.insert(font.digest().clone(), font);
    }
    let latin = Sha256Digest::of(LATIN);
    let han = Sha256Digest::of(HAN);
    let arabic = Sha256Digest::of(ARABIC);
    let missing = Sha256Digest::try_from(MISSING.to_owned()).unwrap();
    shape(
        &mut template.elements[0],
        latin.clone(),
        Vec::new(),
        TextOverflow::Error,
    );
    shape(
        &mut template.elements[1],
        latin.clone(),
        vec![han],
        TextOverflow::Error,
    );
    shape(
        &mut template.elements[2],
        missing,
        vec![latin, arabic],
        TextOverflow::Shrink,
    );

    let mut studio = Studio::new(Sample::Carton).unwrap();
    studio
        .import("f03.vellum", &template.canonical_json().unwrap(), "", None)
        .unwrap();
    studio.editor.select(["rtl"]).unwrap();
    let initial = studio.preview(OutputFormat::Svg, Dpi::CSS).unwrap();
    assert!(
        initial
            .issues
            .iter()
            .any(|issue| issue.contains("is not embedded"))
    );
    assert!(
        initial
            .issues
            .iter()
            .any(|issue| issue.contains("was reduced"))
    );

    studio.set_property(Property::ShapedFont, "Arabic").unwrap();
    let props = studio.properties();
    assert!(props.contains(&(Property::ShapedFont, "Arabic".into())));
    assert!(props.contains(&(Property::ShapedFallback, "Latin".into())));
    assert!(
        !studio
            .preview(OutputFormat::Svg, Dpi::CSS)
            .unwrap()
            .issues
            .iter()
            .any(|issue| issue.contains("is not embedded"))
    );
    studio.history(false).unwrap();
    assert_eq!(
        studio.preview(OutputFormat::Svg, Dpi::CSS).unwrap().bytes,
        initial.bytes
    );
    studio.history(true).unwrap();

    studio
        .set_property(Property::ShapedOverflow, "error")
        .unwrap();
    assert!(
        studio
            .render(OutputFormat::Pdf)
            .unwrap_err()
            .to_string()
            .contains("overflows")
    );
    assert!(
        studio
            .preview(OutputFormat::Svg, Dpi::CSS)
            .unwrap()
            .issues
            .iter()
            .any(|issue| issue.contains("overflows"))
    );
    studio.history(false).unwrap();

    studio.output = Output::Package;
    let saved = studio.artifact().unwrap();
    let before = studio.render(OutputFormat::Pdf).unwrap();
    let preview = studio.preview(OutputFormat::Svg, Dpi::CSS).unwrap();
    let mut reopened = Studio::new(Sample::Bin).unwrap();
    reopened
        .import("relocated/f03.vpack", &saved.bytes, "", None)
        .unwrap();
    assert_eq!(
        reopened.editor.template().fonts,
        studio.editor.template().fonts
    );
    assert_eq!(
        reopened.render(OutputFormat::Pdf).unwrap().bytes,
        before.bytes
    );
    assert_eq!(
        reopened.preview(OutputFormat::Svg, Dpi::CSS).unwrap().bytes,
        preview.bytes
    );
    assert_eq!(
        reopened.render(OutputFormat::Svg).unwrap().bytes,
        preview.bytes
    );
}

fn shape(
    el: &mut ir::Element,
    font: Sha256Digest,
    fallback: Vec<Sha256Digest>,
    overflow: TextOverflow,
) {
    let Content::Field { value, style } = &el.content else {
        panic!("expected an F03 field");
    };
    el.content = Content::ShapedText {
        value: value.clone(),
        style: TypographyStyle {
            size: style.size,
            align: style.align,
            direction: TextDirection::Auto,
            overflow,
            font,
            fallback,
        },
    };
}
