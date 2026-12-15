use super::*;
use expr::{BindingError, Bindings};
use ir::{Record, Value};

const SCHEMA: &str = r#"<DatabaseSetup>
<DatabaseConnections><DatabaseConnection Type="TextFile" Name="local"/></DatabaseConnections>
<RecordSets><RecordSet Name="items" Connection="local" Primary="true">
<SelectCommand Custom="false">SELECT * FROM [items]</SelectCommand>
<LastKnownSchema><Field Name="[items].[items].[units]" Type="Int32"/></LastKnownSchema>
</RecordSet></RecordSets></DatabaseSetup>"#;

const ACTION: &str = r#"<ProcessFile><ActionGroup><Actions><ActionGroup><Actions>
<PrintAction><RecordSets><FileTarget Path="%catalog%"/></RecordSets></PrintAction>
<ShowFormAction><FormName><Value>Pick</Value></FormName></ShowFormAction>
</Actions></ActionGroup></Actions></ActionGroup></ProcessFile>"#;

#[derive(Default)]
struct Archive(Vec<u8>);

impl Archive {
    fn bytes(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn zeros(&mut self, n: usize) {
        self.0.resize(self.0.len() + n, 0);
    }

    fn word(&mut self, n: u16) {
        self.bytes(&n.to_le_bytes());
    }

    fn number(&mut self, n: i32) {
        self.bytes(&n.to_le_bytes());
    }

    fn text(&mut self, text: &str) {
        self.bytes(&[255, 254, 255]);
        let len = text.encode_utf16().count();
        if len >= 255 {
            self.bytes(&[255]);
            self.word(len as u16);
        } else {
            self.bytes(&[len as u8]);
        }
        for unit in text.encode_utf16() {
            self.word(unit);
        }
    }

    fn class(&mut self, class: &str) {
        self.word(u16::MAX);
        self.word(1);
        self.word(class.len() as u16);
        self.bytes(class.as_bytes());
    }

    fn event(&mut self, name: &str) {
        self.text(name);
        self.word(0x8005);
        self.text("");
        self.word(u16::MAX);
    }

    fn options(&mut self, name: &str) {
        self.text(name);
        self.number(0);
        self.text("");
        self.number(1);
        for value in ["1", "999999", "1"] {
            self.text(value);
        }
        self.number(0);
        self.number(1);
        self.zeros(24);
        self.number(1);
        self.zeros(446);
        self.word(u16::MAX);
        self.word(3);
        for event in ["OnProcessData", "OnPostSerialize", "Functions and Subs"] {
            self.event(event);
        }
        self.zeros(521);
        self.text("(???) ???-????");
        self.text("");
        self.bytes(&[255; 4]);
    }

    fn object(&mut self, class: &str, name: &str) {
        self.class(class);
        self.number(250);
        self.number(500);
        self.zeros(12);
        self.text("");
        self.text("");
        self.bytes(&[1]);
        self.text("");
        self.number(0);
        self.text("");
        self.bytes(&[0, 1, 0]);
        self.zeros(21);
        self.text(name);
        self.zeros(16);
        self.bytes(&[0, 255, 255]);
    }

    fn control(&mut self, class: &str, name: &str) {
        self.object(class, name);
        self.zeros(113);
        self.text("10");
        self.word(u16::MAX);
        self.zeros(20);
        self.word(u16::MAX);
    }

    fn design(&mut self) {
        self.word(1);
        self.object("TextData", "Quantity");
        self.bytes(&[1]);
        self.text("Source");
        self.number(1);
        self.word(2);
        self.class("InputFileDs");
        self.options("");
        for name in ["items", "items", "units", "", "", "", ""] {
            self.text(name);
        }
        self.bytes(&[0, 1, 255, 255, 1]);
        self.text("never default");
        self.bytes(&[1, 255, 255]);
        self.text("");
        self.bytes(&[0, 0, 255, 255]);
        self.word(0x8003);
        self.options("");
        self.text(" pcs");
        self.bytes(&[1]);
        self.text(" pcs");
        self.word(u16::MAX);
        self.text("");
        self.word(0);
        self.bytes(&[255; 8]);
        self.zeros(90);
        self.number(-200);
        self.zeros(12);
        self.number(700);
        self.zeros(8);
        self.bytes(b"F\0");
        self.zeros(420);
        self.text("<ErrorHandling></ErrorHandling>\n");
        self.word(u16::MAX);
        self.word(1);
        self.word(19);
        self.bytes(&[255; 6]);
        self.zeros(26);
        self.class("BackgroundData");
    }

    fn controls(&mut self, action: &str, linked: &str) {
        self.word(u16::MAX);
        self.number(1);
        self.word(4);
        self.control("DialogData", "Pick");
        self.text("Choose a catalog");
        self.zeros(47);
        self.word(u16::MAX);
        self.control("ButtonControlData", "Submit");
        self.zeros(25);
        self.text("");
        self.word(0);
        self.text("None");
        self.bytes(&[1, 0, 0, 1, 0, 0, 0]);
        self.zeros(32);
        self.text(action);
        self.word(u16::MAX);
        self.text("Confirm");
        self.zeros(5);
        self.control("DropdownControlData", "List");
        self.number(1);
        self.text("List");
        self.zeros(37);
        self.text("");
        self.word(0);
        self.text("None");
        self.bytes(&[1, 0, 0, 0, 0, 0, 0, 255, 255]);
        self.zeros(5);
        self.text("");
        self.zeros(19);
        for count in [8, 7] {
            for _ in 0..count {
                self.text("");
            }
            self.bytes(&[0, 1, 255, 255]);
        }
        self.text("ignored-directory");
        self.text("*.*");
        self.bytes(&[1, 1]);
        self.text("");
        self.number(0);
        self.word(u16::MAX);
        self.zeros(43);
        self.word(u16::MAX);
        self.control("TextControlData", "Prompt");
        self.text("Catalog:");
        self.number(0);
        self.bytes(&[1]);
        self.text(linked);
        self.number(0);
        self.word(u16::MAX);
        self.word(4);
        for id in 10..14 {
            self.word(id);
        }
        self.bytes(&[255; 4]);
    }
}

fn generated() -> Vec<u8> {
    let mut a = Archive::default();
    a.text("Generated");
    a.text("idbtlf");
    a.word(u16::MAX);
    a.number(2);
    a.number(1);
    a.text(SCHEMA);
    a.number(0);
    a.bytes(&[255, 255, 0, 0, 255, 255]);
    a.number(1);
    a.number(4000);
    a.number(6000);
    a.zeros(20);
    a.number(4000);
    a.number(6000);
    a.number(1);
    a.number(1);
    a.event("Procedures for All Events");
    a.event("Functions and Subs");
    a.word(u16::MAX);
    a.text("");
    a.number(0);
    a.bytes(&[255; 4]);
    a.word(0);
    a.word(u16::MAX);
    a.word(1);
    a.text("catalog");
    a.word(0x8003);
    a.options("catalog");
    a.text("unused");
    a.bytes(&[0]);
    a.text("");
    a.bytes(&[255; 4]);
    a.bytes(&[5, 0, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 0]);
    a.number(1);
    a.text("Inventory");
    a.number(1);
    a.text("");
    a.number(0);
    a.bytes(&[1, 2, 0, 0, 0]);
    a.design();
    a.controls(ACTION, "List");
    a.word(10);
    for name in [
        "OnPrintJobStart",
        "OnOpen",
        "OnPrintJobCancel",
        "OnSerialize",
        "OnPrintJobEnd",
        "OnClose",
        "OnSave",
        "OnNewRecord",
        "Functions and Subs",
        "OnIdenticalCopies",
    ] {
        a.event(name);
    }
    a.text("");
    a.word(0);
    a.bytes(&[255; 10]);
    a.number(0);
    a.bytes(&[255, 255, 1]);
    a.0
}

#[test]
fn mapped_rows_keep_the_prompt_and_evaluate_only_local_values() {
    let fonts = FontMap::from([("F".into(), crate::FontTarget::Monospace)]);
    let imported = import(&generated(), &fonts).unwrap();
    assert!(imported.require_resolved().is_err());
    let mapped = imported
        .map_fields(&BTreeMap::from([
            ("units".into(), "quantity".into()),
            ("catalog".into(), "source".into()),
        ]))
        .unwrap();
    mapped.require_resolved().unwrap();
    let template = &mapped.template;
    let form = template.operator_form.as_ref().unwrap();
    assert_eq!(form.title, "Choose a catalog");
    assert_eq!(form.fields[0].variable, "source");
    assert_eq!(form.fields[0].label, "Catalog:");
    assert!(template.variables.values().all(|v| v.default.is_none()));
    let Content::Field { value, style } = &template.elements[0].content else {
        panic!()
    };
    assert!(style.bold);
    let mut row = Record::from([("quantity".into(), Value::Integer(7))]);
    let selector = Expr::Field(form.fields[0].variable.clone());
    assert!(
        matches!(Bindings::new(&template.variables, &row).unwrap().evaluate(&selector),
        Err(BindingError::Missing(name)) if name == "source")
    );
    for (tag, count) in [("north", 3), ("south", 4)] {
        row.insert("source".into(), Value::Text(tag.into()));
        for i in 1..=count {
            row.insert("quantity".into(), Value::Integer(i));
            let bindings = Bindings::new(&template.variables, &row).unwrap();
            assert_eq!(bindings.evaluate(&selector).unwrap(), tag);
            assert_eq!(bindings.evaluate(value).unwrap(), format!("{i} pcs"));
        }
    }
    let json = serde_json::to_string(template).unwrap();
    for excluded in [
        "ignored-directory",
        "PrintAction",
        "never default",
        "unused",
    ] {
        assert!(!json.contains(excluded));
    }
}

#[test]
fn rejects_broken_links_extra_actions_and_incomplete_archives() {
    for xml in [
        ACTION.replace("%catalog%", "%other%"),
        ACTION.replace("Pick", "Other"),
        ACTION.replace("<PrintAction>", "<PrintAction><RunAction/>"),
    ] {
        assert!(button(&xml, "catalog", "Pick").is_err());
    }
    let mut a = Archive::default();
    a.controls(ACTION, "Wrong list");
    let mut b = Builder::new(InputFormat::Btw, "Inventory", 100., 150.).unwrap();
    b.template.variables.insert(
        "units".into(),
        Variable {
            kind: ValueType::Integer,
            default: None,
        },
    );
    assert!(form(&mut Reader(&a.0), "catalog".into(), &mut b).is_err());
    let mut bytes = generated();
    bytes.pop();
    assert!(import(&bytes, &FontMap::new()).is_err());
    assert!(schema(&SCHEMA.replace("Custom=\"false\"", "Custom=\"true\"")).is_err());
}

fn mapped_template() -> Template {
    let fonts = FontMap::from([("F".into(), crate::FontTarget::Monospace)]);
    let mapped = import(&generated(), &fonts)
        .unwrap()
        .map_fields(&BTreeMap::from([
            ("units".into(), "amount".into()),
            ("catalog".into(), "region".into()),
        ]))
        .unwrap();
    mapped.require_resolved().unwrap();
    mapped.template
}

fn amounts(label: &str, values: &[i64]) -> (String, Vec<Record>) {
    (
        label.to_owned(),
        values
            .iter()
            .map(|&n| Record::from([("amount".into(), Value::Integer(n))]))
            .collect(),
    )
}

#[test]
fn selector_switches_whole_batches_without_mutating_the_template_or_raw_rows() {
    let template = mapped_template();
    let package = ir::RevisionPackage::new(&template).unwrap();
    let raw = vec![
        amounts("East", &[15, 10, 17]),
        amounts("West", &[29, 21, 22, 28]),
    ];
    let sources = BtwFormSources::new(&template, raw.clone()).unwrap();
    assert_eq!(&sources.template, package.manifest().template_sha256());
    assert_eq!(sources.choices().collect::<Vec<_>>(), ["East", "West"]);
    let Content::Field { value, .. } = &template.elements[0].content else {
        panic!()
    };
    for (label, expected) in [("West", vec![29, 21, 22, 28]), ("East", vec![15, 10, 17])] {
        let rows = sources
            .select(&template, sources.revision(), label)
            .unwrap();
        assert_eq!(rows.len(), expected.len());
        for (row, amount) in rows.iter().zip(expected) {
            assert_eq!(row["region"], Value::Text(label.to_owned()));
            let bound = Bindings::new(&template.variables, row).unwrap();
            assert_eq!(bound.evaluate(value).unwrap(), format!("{amount} pcs"));
        }
    }
    for invalid in ["", " ", "East ", "west", "missing"] {
        assert!(
            sources
                .select(&template, sources.revision(), invalid)
                .is_err()
        );
    }
    assert_eq!(sources.into_choices(), raw);
    assert_eq!(ir::RevisionPackage::new(&template).unwrap(), package);
}

#[test]
fn stale_source_revision_and_cross_template_selection_fail_closed() {
    let template = mapped_template();
    let snapshot =
        |values: &[i64]| BtwFormSources::new(&template, vec![amounts("Group", values)]).unwrap();
    let prior = snapshot(&[1, 2]);
    for next in [snapshot(&[2, 1]), snapshot(&[1, 3])] {
        assert_ne!(next.revision(), prior.revision());
        assert!(next.select(&template, prior.revision(), "Group").is_err());
    }
    let mut other = template.clone();
    other.operator_form.as_mut().unwrap().fields[0].label = "Different".into();
    assert!(prior.select(&other, prior.revision(), "Group").is_err());
    let remapped = BtwFormSources::new(&other, prior.clone().into_choices()).unwrap();
    assert_ne!(remapped.revision(), prior.revision());
    assert!(remapped.select(&other, prior.revision(), "Group").is_err());
}

#[test]
fn dataset_validation_rejects_conflicts_shape_errors_and_unbounded_choices() {
    let template = mapped_template();
    let rejects = |choices| assert!(BtwFormSources::new(&template, choices).is_err());
    rejects(vec![]);
    rejects(vec![amounts("Empty", &[])]);
    rejects(vec![amounts(" ", &[1])]);
    rejects(vec![amounts("A", &[1]), amounts("a", &[2])]);
    rejects(vec![amounts("A", &[1]), amounts("A", &[2])]);
    rejects((0..65).map(|i| amounts(&i.to_string(), &[1])).collect());
    rejects(vec![amounts("First", &[1; 4096]), amounts("Second", &[1])]);
    for row in [
        Record::new(),
        Record::from([("amount".into(), Value::Text("1".into()))]),
        Record::from([("units".into(), Value::Integer(1))]),
        Record::from([
            ("amount".into(), Value::Integer(1)),
            ("region".into(), Value::Text("A".into())),
        ]),
    ] {
        rejects(vec![("A".into(), vec![row])]);
    }
}
