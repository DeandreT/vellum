use editor::studio::{InsertKind, Property, Sample, Studio, batch::batch_artifact};
use formats::OutputFormat;
use ir::Unit;

#[test]
fn studio_exports_a_relocated_back_revision_without_replacing_the_front_draft() {
    let mut front = Studio::new(Sample::Bin).unwrap();
    front
        .create_blank("Front label", "90", "55", Unit::Mm)
        .unwrap();
    front.insert(InsertKind::Text).unwrap();
    front.set_property(Property::Text, "FRONT").unwrap();
    let before = front.revision().unwrap();

    let mut back = Studio::new(Sample::Bin).unwrap();
    back.create_blank("Back label", "90", "55", Unit::Mm)
        .unwrap();
    back.insert(InsertKind::Text).unwrap();
    back.set_property(Property::Text, "BACK").unwrap();
    let back = serde_json::to_vec(&back.revision().unwrap()).unwrap();

    let artifact = batch_artifact(
        front.editor.template(),
        b"[{},{}]",
        Some(("relocated/back.vpack", &back)),
        None,
    )
    .unwrap();
    let pdf = String::from_utf8_lossy(&artifact.bytes);
    assert!(pdf.starts_with("%PDF-"));
    assert_eq!(pdf.matches("(FRONT) Tj").count(), 2);
    assert_eq!(pdf.matches("(BACK) Tj").count(), 2);
    assert_eq!(front.revision().unwrap().manifest(), before.manifest());
    assert_ne!(
        front.render(OutputFormat::Pdf).unwrap().bytes,
        artifact.bytes
    );
    assert!(
        batch_artifact(
            front.editor.template(),
            b"[{}]",
            Some(("relocated/back.vpack", b"invalid package")),
            None,
        )
        .is_err()
    );
    assert_eq!(front.revision().unwrap().manifest(), before.manifest());
}
