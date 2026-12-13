use editor::studio::{InsertKind, Sample, Studio};
use formats::OutputFormat;
use ir::Unit;

#[test]
fn artwork_appends_in_one_edit_and_reopens_without_the_source_file() {
    let svg =
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="10mm" viewBox="0 0 20 10">
        <rect x="1" y="1" width="3" height="6" fill="black"/>
        <rect x="6" y="1" width="10" height="2" fill="black"/>
    </svg>"#;
    let mut studio = Studio::new(Sample::Bin).unwrap();
    studio.create_blank("Logo", "90", "55", Unit::Mm).unwrap();
    studio.insert(InsertKind::Text).unwrap();
    let before = studio.editor.template().clone();
    studio.insert_artwork("logo.svg", svg).unwrap();
    assert!(studio.is_blank());
    let inserted = studio.editor.template().clone();
    assert_eq!(inserted.stock, before.stock);
    assert_eq!(inserted.elements[0], before.elements[0]);
    assert_eq!(inserted.elements.len(), 3);
    assert_eq!(inserted.groups.values().next().unwrap().len(), 2);
    studio.history(false).unwrap();
    assert_eq!(studio.editor.template(), &before);
    studio.history(true).unwrap();
    assert_eq!(studio.editor.template(), &inserted);
    studio.insert_artwork("logo.svg", svg).unwrap();
    assert_eq!(studio.editor.template().groups.len(), 2);
    let saved = serde_json::to_vec(&studio.revision().unwrap()).unwrap();
    assert!(studio.insert_artwork("bad.svg", b"not svg").is_err());
    assert_eq!(
        serde_json::to_vec(&studio.revision().unwrap()).unwrap(),
        saved
    );
    let pdf = studio.render(OutputFormat::Pdf).unwrap();
    studio.import("relocated.vpack", &saved, "", None).unwrap();
    assert_eq!(studio.render(OutputFormat::Pdf).unwrap().bytes, pdf.bytes);
}
