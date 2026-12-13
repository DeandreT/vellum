use editor::studio::{Output, Sample, Studio};
use ir::{FormField, OperatorForm, RevisionPackage, Template};

#[test]
fn studio_preserves_the_form_and_keeps_the_draft_on_failed_import() {
    let mut label =
        Template::from_json(include_bytes!("../../../examples/carton-4x6.vellum")).unwrap();
    label.operator_form = Some(OperatorForm {
        title: "Confirm carton".into(),
        fields: vec![FormField {
            variable: "order".into(),
            label: "Order number".into(),
        }],
    });
    let package = serde_json::to_vec(&RevisionPackage::new(&label).unwrap()).unwrap();
    let mut studio = Studio::new(Sample::Bin).unwrap();
    studio.import("carton.vpack", &package, "", None).unwrap();
    studio.output = Output::Template;
    let editable = studio.artifact().unwrap().bytes;
    assert_eq!(editable, label.canonical_json().unwrap());
    studio
        .import("editable.vellum", &editable, "", None)
        .unwrap();
    studio.output = Output::Package;
    assert_eq!(studio.artifact().unwrap().bytes, package);
    let mut invalid: serde_json::Value = serde_json::from_slice(&package).unwrap();
    invalid["manifest"]["package_version"] = 1.into();
    assert!(
        studio
            .import(
                "invalid.vpack",
                &serde_json::to_vec(&invalid).unwrap(),
                "",
                None
            )
            .is_err()
    );
    assert_eq!(studio.imported_source(), Some("editable.vellum"));
    assert_eq!(studio.artifact().unwrap().bytes, package);
}
