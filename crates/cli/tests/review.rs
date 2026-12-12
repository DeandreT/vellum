use std::{fs, path::Path, process::Command};

use ir::{Content, Expr, RevisionPackage, Sha256Digest, Template};
use release_policy::{Action, Actor, Candidate, Denial, Release, Revision, Role, Stage};
use serde_json::{Value, json};
use uuid::Uuid;

const CARTON: &[u8] = include_bytes!("../../../examples/carton-4x6.vellum");
const LATIN: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf");

fn run(dir: &Path, args: &[&str], success: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        output.status.success(),
        success,
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    if success {
        serde_json::from_slice(&output.stdout).unwrap()
    } else {
        assert!(output.stdout.is_empty());
        Value::String(String::from_utf8(output.stderr).unwrap())
    }
}

fn form(label: &str) -> Value {
    json!({"title":"Confirm carton", "fields":[{"variable":"order","label":label}]})
}

fn write(dir: &Path, name: &str, data: &Value) {
    fs::write(dir.join(name), serde_json::to_vec(data).unwrap()).unwrap();
}

fn transition(release: &Release, id: u128, role: Role, action: Action) -> Release {
    release
        .decide(
            &release.expected(),
            Actor {
                id: Uuid::from_u128(id),
                roles: &[role],
            },
            action,
            "Synthetic carton review",
        )
        .unwrap()
        .next
}

#[test]
fn retained_package_follows_each_approved_revision_after_replacement_and_withdrawal() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut label: Value = serde_json::from_slice(CARTON).unwrap();
    write(dir, "label.vellum", &label);
    run(
        dir,
        &["package", "label.vellum", "-o", "legacy.vpack"],
        true,
    );
    let legacy = fs::read(dir.join("legacy.vpack")).unwrap();
    assert_eq!(
        serde_json::to_vec(&serde_json::from_slice::<RevisionPackage>(&legacy).unwrap()).unwrap(),
        legacy
    );
    let mut revisions = Vec::new();
    for (number, caption, pixel) in [(1, "Order", 0), (2, "Check order", 255)] {
        label["elements"][1]["content"] =
            json!({"kind":"raster","width":1,"height":1,"grayscale":[pixel]});
        write(dir, "label.vellum", &label);
        write(dir, "form.json", &form(caption));
        let name = format!("carton-{number}.vpack");
        let manifest = run(
            dir,
            &[
                "package",
                "label.vellum",
                "--operator-form",
                "form.json",
                "-o",
                &name,
            ],
            true,
        );
        assert_eq!(manifest["package_version"], 2);
        let bytes = fs::read(dir.join(&name)).unwrap();
        let revision = Revision {
            id: Uuid::from_u128(number),
            number: number as u64,
            package_sha256: Sha256Digest::of(&bytes),
        };
        revisions.push((revision, bytes));
    }
    let [(first, old), (second, new)] = revisions.as_slice() else {
        unreachable!()
    };
    let draft = Release {
        generation: 1,
        candidate: Candidate {
            revision: first.clone(),
            author: Uuid::from_u128(10),
            stage: Stage::Draft,
        },
        published: None,
    };
    let publish = |draft: &Release| {
        let submitted = transition(draft, 10, Role::Author, Action::SubmitForReview);
        let approved = transition(&submitted, 11, Role::Reviewer, Action::Approve);
        transition(&approved, 12, Role::Publisher, Action::Publish)
    };
    let released = publish(&draft);
    let original = released.published.as_ref().unwrap();
    let edited = transition(&released, 10, Role::Author, Action::Revise(second.clone()));
    assert_eq!(edited.candidate.stage, Stage::Draft);
    let diff = run(
        dir,
        &[
            "review",
            "carton-2.vpack",
            "--against",
            "carton-1.vpack",
            "--expected-sha256",
            second.package_sha256.as_str(),
            "--against-sha256",
            first.package_sha256.as_str(),
        ],
        true,
    );
    assert_eq!(
        diff["previous"]["package_sha256"],
        first.package_sha256.as_str()
    );
    assert_eq!(diff["changes"]["operator_form"], true);
    run(
        dir,
        &[
            "review",
            "carton-2.vpack",
            "--against",
            "carton-1.vpack",
            "--against-sha256",
            second.package_sha256.as_str(),
        ],
        false,
    );
    assert_eq!(
        diff["changes"]["assets"],
        json!([{"updated":"artwork:rule-top"}])
    );
    assert_eq!(diff["inventory"]["operator_form"], form("Check order"));
    assert_eq!(
        diff["previous"]["inventory"]["operator_form"],
        form("Order")
    );
    let next = publish(&edited);
    let withdrawn = transition(&next, 12, Role::Publisher, Action::Withdraw);
    assert_eq!(withdrawn.check_print(original), Err(Denial::Unpublished));
    fs::remove_file(dir.join("label.vellum")).unwrap();
    fs::remove_file(dir.join("form.json")).unwrap();
    fs::rename(dir.join("carton-1.vpack"), dir.join("retained.vpack")).unwrap();
    let pin = &original.revision.package_sha256;
    assert!(RevisionPackage::reopen(new, pin).is_err());
    assert_eq!(
        RevisionPackage::reopen(old, pin)
            .unwrap()
            .operator_form
            .unwrap()
            .fields[0]
            .label,
        "Order"
    );
    run(
        dir,
        &[
            "review",
            "carton-2.vpack",
            "--expected-sha256",
            pin.as_str(),
        ],
        false,
    );
    let reopened = run(
        dir,
        &[
            "review",
            "retained.vpack",
            "--expected-sha256",
            pin.as_str(),
            "--against",
            "legacy.vpack",
        ],
        true,
    );
    assert_eq!(reopened["inventory"], diff["previous"]["inventory"]);
    assert_eq!(
        reopened["previous"]["inventory"]["operator_form"],
        Value::Null
    );
    run(
        dir,
        &["package", "retained.vpack", "-o", "copy.vpack"],
        true,
    );
    assert_eq!(&fs::read(dir.join("copy.vpack")).unwrap(), old);
    write(dir, "swap.json", &json!({"order":"route","route":"order"}));
    run(
        dir,
        &[
            "import",
            "retained.vpack",
            "--field-map",
            "swap.json",
            "-o",
            "mapped.vellum",
        ],
        true,
    );
    let mapped = Template::from_json(&fs::read(dir.join("mapped.vellum")).unwrap()).unwrap();
    assert_eq!(mapped.operator_form.unwrap().fields[0].variable, "route");
    write(dir, "replacement.json", &form("Check order"));
    run(
        dir,
        &[
            "package",
            "retained.vpack",
            "--operator-form",
            "replacement.json",
            "-o",
            "form-only.vpack",
        ],
        true,
    );
    let changed = run(
        dir,
        &["review", "form-only.vpack", "--against", "retained.vpack"],
        true,
    );
    assert_ne!(changed["package_sha256"], pin.as_str());
    assert_eq!(changed["changes"]["assets"], json!([]));
    assert_eq!(changed["changes"]["operator_form"], true);
    assert_ne!(
        changed["inventory"]["operator_form_sha256"],
        reopened["inventory"]["operator_form_sha256"]
    );
}

fn check_shaped_swap(dir: &Path) {
    // Both names remain valid after this swap, even if a reader misses a binding.
    let original = fs::read(dir.join("valid.vpack")).unwrap();
    let source = RevisionPackage::reopen(&original, &Sha256Digest::of(&original)).unwrap();
    write(dir, "swap.json", &json!({"order":"route","route":"order"}));
    run(
        dir,
        &[
            "import",
            "valid.vpack",
            "--field-map",
            "swap.json",
            "-o",
            "mapped.vellum",
        ],
        true,
    );
    run(
        dir,
        &["package", "mapped.vellum", "-o", "mapped.vpack"],
        true,
    );
    let bytes = fs::read(dir.join("mapped.vpack")).unwrap();
    let mapped = RevisionPackage::reopen(&bytes, &Sha256Digest::of(&bytes)).unwrap();
    assert_eq!(mapped.operator_form.unwrap().fields[0].variable, "route");
    let order = mapped.elements.iter().find(|el| el.id == "order").unwrap();
    let Content::ShapedText { value, style } = &order.content else {
        panic!("mapped order lost its typography");
    };
    let source_order = source.elements.iter().find(|el| el.id == "order").unwrap();
    assert!(
        matches!(&source_order.content, Content::ShapedText { style: prior, .. } if prior == style)
    );
    assert_eq!(
        value,
        &Expr::Concat(vec![
            Expr::Literal("ORDER ".into()),
            Expr::Field("route".into())
        ])
    );
    assert_eq!(style.font, Sha256Digest::of(LATIN));
    assert_eq!(mapped.fonts[&style.font].bytes(), LATIN);
    let mut data: Value =
        serde_json::from_str(include_str!("../../../examples/carton-data.json")).unwrap();
    write(dir, "original.json", &data);
    let order_value = data["order"].take();
    data["order"] = data["route"].take();
    data["route"] = order_value;
    write(dir, "mapped.json", &data);
    let record = serde_json::from_value(data).unwrap();
    let bindings = expr::Bindings::new(&mapped.variables, &record).unwrap();
    assert_eq!(bindings.evaluate(value).unwrap(), "ORDER SO-482613");
    let route = mapped.elements.iter().find(|el| el.id == "route").unwrap();
    assert_eq!(
        bindings
            .evaluate(route.content.expression().unwrap())
            .unwrap(),
        "ROUTE NV12"
    );
    for (package, data, output) in [
        ("valid.vpack", "original.json", "original.svg"),
        ("mapped.vpack", "mapped.json", "mapped.svg"),
    ] {
        run(
            dir,
            &[
                "compile", package, "--data", data, "--format", "svg", "-o", output,
            ],
            true,
        );
    }
    assert_eq!(
        fs::read(dir.join("original.svg")).unwrap(),
        fs::read(dir.join("mapped.svg")).unwrap()
    );
    assert_eq!(fs::read(dir.join("valid.vpack")).unwrap(), original);
}

#[test]
fn shaped_form_survives_mapping_and_rejects_invalid_or_incomplete_bundles() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("label.vellum"), CARTON).unwrap();
    for key in ["site_id", "printer_ids", "max_copies", "data"] {
        let mut invalid = form("Order");
        invalid[key] = json!(1);
        write(dir, "form.json", &invalid);
        run(
            dir,
            &[
                "package",
                "label.vellum",
                "--operator-form",
                "form.json",
                "-o",
                "bad.vpack",
            ],
            false,
        );
    }
    for fields in [
        json!([{"variable":"missing","label":"Unknown"}]),
        json!([{"variable":"order","label":"Order"},{"variable":"order","label":"Again"}]),
    ] {
        let mut invalid = form("Order");
        invalid["fields"] = fields;
        write(dir, "form.json", &invalid);
        run(
            dir,
            &[
                "package",
                "label.vellum",
                "--operator-form",
                "form.json",
                "-o",
                "bad.vpack",
            ],
            false,
        );
    }
    write(dir, "form.json", &form("Order"));
    fs::write(dir.join("latin.ttf"), LATIN).unwrap();
    run(
        dir,
        &[
            "typography",
            "label.vellum",
            "--element",
            "order",
            "--font",
            "latin.ttf",
            "--overflow",
            "shrink",
            "-o",
            "shaped.vellum",
        ],
        true,
    );
    run(
        dir,
        &[
            "package",
            "shaped.vellum",
            "--operator-form",
            "form.json",
            "-o",
            "valid.vpack",
        ],
        true,
    );
    fs::remove_file(dir.join("latin.ttf")).unwrap();
    check_shaped_swap(dir);
    let review = run(
        dir,
        &["review", "valid.vpack", "--against", "valid.vpack"],
        true,
    );
    assert!(
        review["inventory"]["assets"]
            .as_object()
            .unwrap()
            .values()
            .any(|v| v == Sha256Digest::of(LATIN).as_str())
    );
    let mut label = Template::from_json(&fs::read(dir.join("shaped.vellum")).unwrap()).unwrap();
    label.fonts.clear();
    fs::write(dir.join("missing.vellum"), label.canonical_json().unwrap()).unwrap();
    let error = run(
        dir,
        &[
            "package",
            "missing.vellum",
            "--operator-form",
            "form.json",
            "-o",
            "bad.vpack",
        ],
        false,
    );
    assert!(error.as_str().unwrap().contains("missing a declared font"));
    assert!(!dir.join("bad.vpack").exists());
    let bytes = fs::read(dir.join("valid.vpack")).unwrap();
    let mut package: Value = serde_json::from_slice(&bytes).unwrap();
    package["manifest"]["package_version"] = json!(1);
    write(dir, "downgraded.vpack", &package);
    run(dir, &["inspect", "downgraded.vpack"], false);
    let changed = String::from_utf8(bytes)
        .unwrap()
        .replace("Confirm carton", "Confirm orders");
    fs::write(dir.join("tampered.vpack"), changed).unwrap();
    run(dir, &["review", "tampered.vpack"], false);
}

#[test]
fn service_bound_is_applied_to_the_serialized_bundle_not_just_the_label() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut label: Value = serde_json::from_slice(CARTON).unwrap();
    // The outer package escapes every quote in this otherwise valid name.
    label["name"] = json!("\"".repeat(600_000));
    write(dir, "large.vellum", &label);
    assert!(fs::metadata(dir.join("large.vellum")).unwrap().len() < 2 * 1024 * 1024);
    write(dir, "form.json", &form("Order"));
    let error = run(
        dir,
        &[
            "package",
            "large.vellum",
            "--operator-form",
            "form.json",
            "-o",
            "large.vpack",
        ],
        false,
    );
    assert!(error.as_str().unwrap().contains("2 MiB"));
    assert!(!dir.join("large.vpack").exists());
}
