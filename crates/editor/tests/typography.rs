use editor::studio::{InsertKind, Output, Property, Sample, Studio};
use formats::OutputFormat;
use ir::{
    Content, Dpi, EmbeddedFont, Sha256Digest, TextDirection, TextOverflow, TypographyStyle,
    ValueType,
};
use ir::{FormField, OperatorForm, RevisionPackage};

const SEED: &[u8] = include_bytes!("../../../qualification/f03/typography-seed.vellum");
const LATIN: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf");
const HAN: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Han.otf");
const ARABIC: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Arabic.ttf");
const TRANSLATIONS: &[u8] = include_bytes!("../../../qualification/f03/translations.json");
const MISSING: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[test]
fn undo_restores_an_editable_form_even_when_its_primary_face_is_missing() {
    let mut template = ir::Template::from_json(SEED).unwrap();
    template.schema_version = ir::TYPOGRAPHY_SCHEMA_VERSION;
    let latin = EmbeddedFont::new("Latin".into(), LATIN.to_vec()).unwrap();
    let digest = latin.digest().clone();
    template.fonts.insert(digest.clone(), latin);
    shape(
        &mut template.elements[0],
        Sha256Digest::try_from(MISSING.to_owned()).unwrap(),
        vec![digest],
        TextOverflow::Shrink,
    );
    template.operator_form = Some(ir::OperatorForm {
        title: "Shipment".into(),
        fields: vec![ir::FormField {
            variable: template.variables.keys().next().unwrap().clone(),
            label: "Identifier".into(),
        }],
    });
    let original = template.canonical_json().unwrap();
    let mut s = Studio::new(Sample::Bin).unwrap();
    s.import("editable.vellum", &original, "", None).unwrap();
    s.editor.select(["latin"]).unwrap();
    s.set_property(Property::Name, "Shipment heading").unwrap();
    s.output = Output::Template;
    let renamed = s.artifact().unwrap().bytes;
    assert_ne!(renamed, original);
    s.editor
        .edit_presentation(editor::PresentationEdit::Remove)
        .unwrap();
    assert!(s.editor.template().operator_form.is_none());
    let removed = s.artifact().unwrap().bytes;
    s.history(false).unwrap();
    assert_eq!(s.artifact().unwrap().bytes, renamed);
    assert!(
        s.editor
            .edit_presentation(editor::PresentationEdit::Rename("New title".into()))
            .is_err()
    );
    assert_eq!(s.artifact().unwrap().bytes, renamed);
    s.output = Output::Package;
    assert!(s.artifact().is_err());
    assert_eq!(s.imported_source(), Some("editable.vellum"));
    s.output = Output::Template;
    s.history(false).unwrap();
    assert_eq!(s.artifact().unwrap().bytes, original);
    s.history(true).unwrap();
    assert_eq!(s.artifact().unwrap().bytes, renamed);
    s.history(true).unwrap();
    assert_eq!(s.artifact().unwrap().bytes, removed);
    assert!(s.editor.template().operator_form.is_none());
    s.output = Output::Package;
    assert!(s.artifact().is_ok());
}

#[test]
fn presentation_requires_a_portable_face_chain_and_preserves_the_shaped_layer() {
    let mut t = ir::Template::from_json(SEED).unwrap();
    t.schema_version = ir::TYPOGRAPHY_SCHEMA_VERSION;
    let font = EmbeddedFont::new("Latin".into(), LATIN.to_vec()).unwrap();
    let latin = font.digest().clone();
    t.fonts.insert(latin.clone(), font);
    let variable = t.variables.keys().next().unwrap().clone();
    let edit = || editor::PresentationEdit::Save {
        title: "Shipment".into(),
        index: None,
        field: ir::FormField {
            variable: variable.clone(),
            label: "Identifier".into(),
        },
    };
    for (primary, portable) in [
        (Sha256Digest::try_from(MISSING.to_owned()).unwrap(), false),
        (Sha256Digest::of(HAN), true),
    ] {
        let mut template = t.clone();
        if portable {
            template.fonts.insert(
                primary.clone(),
                EmbeddedFont::new("Han".into(), HAN.to_vec()).unwrap(),
            );
        }
        shape(
            &mut template.elements[0],
            primary,
            vec![latin.clone()],
            TextOverflow::Shrink,
        );
        let mut editor = editor::Editor::new(template.clone()).unwrap();
        let result = editor.edit_presentation(edit());
        assert_eq!(result.is_ok(), portable);
        if portable {
            let reopened = ir::RevisionPackage::new(editor.template())
                .unwrap()
                .verify()
                .unwrap();
            assert_eq!(reopened.fonts, template.fonts);
            assert_eq!(reopened.elements, template.elements);
            editor.undo().unwrap();
        }
        assert_eq!(editor.template(), &template);
        assert!(!editor.can_undo());
    }
}

fn f03_template() -> ir::Template {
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
    template
}

#[test]
fn studio_selects_retained_faces_reports_substitution_and_reopens_print_geometry() {
    let template = f03_template();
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

const HEADING: &str = r#"{"kind":"concat","value":[{"kind":"lookup","value":{"table":"translations","key":{"kind":"field","value":"language"},"column":"heading","column_type":"text"}},{"kind":"literal","value":" "},{"kind":"field","value":"item_id"},{"kind":"literal","value":" — A12"}]}"#;

fn translation_studio() -> Studio {
    let mut studio = Studio::new(Sample::Carton).unwrap();
    studio
        .import(
            "f03.vellum",
            &f03_template().canonical_json().unwrap(),
            "",
            None,
        )
        .unwrap();
    studio.dpi = Dpi::try_from(300).unwrap();
    studio
        .add_variable("translations", ValueType::LookupTable)
        .unwrap();
    for (name, value) in [("language", "en"), ("item_id", "000042")] {
        studio.add_variable(name, ValueType::Text).unwrap();
        studio.set_variable(name, value).unwrap();
    }
    studio.insert(InsertKind::Barcode).unwrap();
    studio.editor.select(["barcode"]).unwrap();
    for (property, value) in [
        (Property::X, "8"),
        (Property::Y, "38.5"),
        (Property::Width, "35"),
        (Property::Height, "4"),
        (Property::Module, "0.254"),
        (Property::Binding, "item_id"),
    ] {
        studio.set_property(property, value).unwrap();
    }
    studio.editor.select(["rtl"]).unwrap();
    for (property, value) in [
        (Property::ShapedSize, "3.5"),
        (Property::ShapedFallback, "Latin, Han, Arabic"),
        (Property::ShapedOverflow, "error"),
    ] {
        studio.set_property(property, value).unwrap();
    }
    let original = studio.selected().unwrap().clone();
    assert!(
        studio
            .properties()
            .iter()
            .any(|(key, _)| *key == Property::Expression)
    );
    studio.set_property(Property::Expression, HEADING).unwrap();
    let mut expected = original;
    let Content::ShapedText { value, .. } = &mut expected.content else {
        panic!("expected shaped F03 text");
    };
    *value = serde_json::from_str(HEADING).unwrap();
    assert_eq!(studio.selected(), Some(&expected));
    studio
}

#[test]
fn studio_cycles_f03_translations_through_saved_bindings_and_normal_exports() {
    let mut studio = translation_studio();
    studio.load_preview_data(TRANSLATIONS).unwrap();
    let english = svg(&studio);
    let english_pdf = studio.render(OutputFormat::Pdf).unwrap();
    assert_eq!(
        studio.editor.preview_value("rtl").unwrap().as_deref(),
        Some("Café 000042 — A12")
    );
    let mut previous = english.clone();
    for (language, text, font) in [("zh", "箱", HAN), ("ar", "رقم", ARABIC)] {
        studio.set_variable("language", language).unwrap();
        assert_eq!(
            studio.editor.preview_value("rtl").unwrap(),
            Some(format!("{text} 000042 — A12"))
        );
        assert_eq!(
            studio.editor.preview_value("barcode").unwrap().as_deref(),
            Some("000042")
        );
        let rendered = studio.render(OutputFormat::Svg).unwrap();
        assert!(rendered.diagnostics.iter().any(|d| d.location == "rtl"
            && d.code == "font_substitution"
            && d.message.contains(Sha256Digest::of(font).as_str())));
        let rendered = String::from_utf8(rendered.bytes).unwrap();
        assert_ne!(layer(&rendered, "rtl"), layer(&previous, "rtl"));
        for id in ["latin", "han", "left-mark", "right-mark", "barcode"] {
            assert_eq!(layer(&rendered, id), layer(&english, id), "{id}");
        }
        previous = rendered;
    }
    assert_ne!(
        studio.render(OutputFormat::Pdf).unwrap().bytes,
        english_pdf.bytes
    );
    let arabic_zpl = studio.render(OutputFormat::Zpl).unwrap().bytes;

    studio.output = Output::Package;
    let saved = studio.artifact().unwrap();
    studio.output = Output::Template;
    let editable = studio.artifact().unwrap();
    let mut reopened = Studio::new(Sample::Bin).unwrap();
    reopened.dpi = studio.dpi;
    for (path, bytes) in [
        ("relocated/f03.vellum", editable.bytes.as_slice()),
        ("relocated/f03.vpack", saved.bytes.as_slice()),
    ] {
        reopened.import(path, bytes, "", None).unwrap();
        assert!(reopened.editor.preview_record().is_empty());
        assert_eq!(reopened.variable_text("language"), "en");
        assert_eq!(reopened.editor.template(), studio.editor.template());
        reopened.load_preview_data(TRANSLATIONS).unwrap();
        reopened.set_variable("language", "ar").unwrap();
        assert_eq!(
            reopened.render(OutputFormat::Zpl).unwrap().bytes,
            arabic_zpl
        );
        reopened.set_variable("language", "en").unwrap();
        assert_eq!(
            reopened.render(OutputFormat::Pdf).unwrap().bytes,
            english_pdf.bytes
        );
    }

    reopened.output = Output::Render(OutputFormat::Pdf);
    for (language, reason) in [("de", "no row with key \"de\""), ("long", "overflows")] {
        reopened.set_variable("language", language).unwrap();
        let Err(error) = reopened.artifact() else {
            panic!("invalid translation must not export");
        };
        assert!(error.to_string().contains(reason), "{error}");
        let preview = reopened.preview(OutputFormat::Svg, Dpi::CSS).unwrap();
        assert!(preview.issues.iter().any(|issue| issue.contains(reason)));
    }
    reopened.editor.select(["rtl"]).unwrap();
    reopened
        .set_property(Property::ShapedOverflow, "shrink")
        .unwrap();
    let fitted = reopened.artifact().unwrap();
    assert!(
        fitted
            .diagnostics
            .iter()
            .any(|d| d.code == "text_shrunk" && d.location == "rtl")
    );
    reopened.history(false).unwrap();
    reopened.set_variable("language", "en").unwrap();
    assert_eq!(svg(&reopened), english);
    reopened.output = Output::Package;
    assert_eq!(reopened.artifact().unwrap(), saved);
}

fn svg(studio: &Studio) -> String {
    String::from_utf8(studio.render(OutputFormat::Svg).unwrap().bytes).unwrap()
}

fn layer<'a>(svg: &'a str, id: &str) -> &'a str {
    let (_, element) = svg
        .split_once(&format!(r#"<g data-vellum-id="{id}""#))
        .unwrap();
    element.split_once("</g>").unwrap().0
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
