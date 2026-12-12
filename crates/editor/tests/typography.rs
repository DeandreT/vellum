use editor::studio::{Output, Property, Sample, Studio};
use formats::OutputFormat;
use ir::{Content, Dpi, EmbeddedFont, Sha256Digest, TextDirection, TextOverflow, TypographyStyle};
use ir::{FormField, OperatorForm, RevisionPackage};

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

#[test]
fn studio_swaps_shaped_form_bindings_and_reopens_the_same_render() {
    let mut source = ir::Template::from_json(SEED).unwrap();
    source.schema_version = ir::TYPOGRAPHY_SCHEMA_VERSION;
    let face = EmbeddedFont::new("Latin".into(), LATIN.to_vec()).unwrap();
    let font = face.digest().clone();
    source.fonts.insert(font.clone(), face);
    source.elements.truncate(2);
    source.variables.remove("rtl");
    for element in &mut source.elements {
        shape(element, font.clone(), vec![], TextOverflow::Error);
    }
    source.operator_form = Some(OperatorForm {
        title: "Confirm records".into(),
        fields: [("latin", "First"), ("han", "Second")]
            .map(|(variable, label)| FormField {
                variable: variable.into(),
                label: label.into(),
            })
            .into(),
    });
    let bytes = serde_json::to_vec(&RevisionPackage::new(&source).unwrap()).unwrap();
    let mut reference = Studio::new(Sample::Carton).unwrap();
    reference
        .import("reference.vpack", &bytes, "", None)
        .unwrap();
    reference.set_variable("latin", "0042").unwrap();
    reference.set_variable("han", "0012").unwrap();
    let expected = reference.render(OutputFormat::Svg).unwrap().bytes;
    // Both keys remain valid even if the form moves but shaped bindings do not.
    reference.set_variable("latin", "0012").unwrap();
    reference.set_variable("han", "0042").unwrap();
    assert_ne!(reference.render(OutputFormat::Svg).unwrap().bytes, expected);

    let mut mapped = Studio::new(Sample::Bin).unwrap();
    mapped
        .import_with_mappings(
            "source.vpack",
            &bytes,
            "",
            None,
            Some(br#"{"fields":{"latin":"han","han":"latin"}}"#),
            None,
        )
        .unwrap();
    mapped.save_defaults = true;
    mapped.set_variable("han", "0042").unwrap();
    mapped.set_variable("latin", "0012").unwrap();
    assert_eq!(mapped.render(OutputFormat::Svg).unwrap().bytes, expected);

    let package = serde_json::to_vec(&mapped.revision().unwrap()).unwrap();
    let mut reopened = Studio::new(Sample::Carton).unwrap();
    reopened
        .import("relocated/swap.vpack", &package, "", None)
        .unwrap();
    let form = reopened.editor.template().operator_form.as_ref().unwrap();
    assert_eq!(form.fields[0].variable, "han");
    assert_eq!(form.fields[1].variable, "latin");
    assert_eq!(reopened.render(OutputFormat::Svg).unwrap().bytes, expected);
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
