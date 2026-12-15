//! The working copy never borrows the live editor after opening.
use std::collections::{BTreeMap, BTreeSet};

use editor::{
    Editor,
    studio::{
        Artifact, Sample, Studio, StudioError,
        batch::batch_artifact,
        list::{Cell, ListError, RecordList, SerialInput, SerialRoles, affected_layers},
    },
};
use formats::{FormatError, OutputFormat};
use ir::Value;

use super::{caption, fields};

pub struct List {
    pub studio: Studio,
    pub records: RecordList,
    pub keys: Vec<String>,
    pub row: usize,
    pub errors: BTreeMap<String, String>,
    pub issue: Option<String>,
    pub svg: String,
    defaults: BTreeSet<String>,
}

pub fn source_row(location: &str, rows: &[usize]) -> Option<usize> {
    let index: usize = location
        .strip_prefix("record ")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    rows.get(index.checked_sub(1)?).copied()
}

pub fn value_text(value: &Value) -> String {
    match value {
        Value::Text(v) | Value::Date(v) => v.clone(),
        Value::Integer(v) => v.to_string(),
        Value::Decimal(v) => v.to_string(),
        Value::Boolean(v) => v.to_string(),
        Value::LookupTable(t) => format!("{} rows", t.rows.len()),
    }
}

impl List {
    pub fn open(original: &Studio, name: &str, bytes: &[u8]) -> Result<Self, String> {
        let records = match name
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .as_deref()
        {
            Some("csv") => RecordList::from_csv(bytes),
            Some("json") => RecordList::from_json(bytes),
            _ => return Err("Choose a CSV or typed JSON file.".into()),
        }
        .map_err(|e| e.to_string())?;
        Self::from_records(original, records)
    }

    /// Finish validation for the whole sequence before exposing any preview or PDF.
    pub fn numbered(
        original: &Studio,
        roles: &SerialRoles,
        rows: &[SerialInput],
    ) -> Result<(Self, Vec<usize>, Artifact), String> {
        let records = original
            .serial_list(roles, rows)
            .map_err(|e| e.to_string())?;
        let mut list = Self::from_records(original, records)?;
        let pages = (1..=list.records.row_count()).collect::<Vec<_>>();
        let pdf = list.review(&pages)?;
        Ok((list, pages, pdf))
    }

    fn from_records(original: &Studio, records: RecordList) -> Result<Self, String> {
        let mut studio = Studio::new(Sample::Carton).map_err(|e| e.to_string())?;
        studio.editor =
            Editor::new(original.editor.template().clone()).map_err(|e| e.to_string())?;
        studio.dpi = original.dpi;
        let mut keys = fields(&studio);
        for name in studio.editor.template().variables.keys() {
            if !keys.contains(name) {
                keys.push(name.clone());
            }
        }
        if keys.is_empty() || records.columns().next().is_none() {
            return Err("Choose a label with fields and a list with named columns.".into());
        }
        let mut list = Self {
            studio,
            records,
            keys,
            row: 1,
            errors: BTreeMap::new(),
            issue: None,
            svg: String::new(),
            defaults: BTreeSet::new(),
        };
        list.show(1);
        Ok(list)
    }

    pub fn mapped(&self, key: &str) -> bool {
        self.records
            .columns()
            .any(|c| c == self.records.column(key))
    }

    pub fn needs_match(&self, key: &str) -> bool {
        !self.defaults.contains(key) && !self.mapped(key)
    }

    pub fn value(&self, column: &str) -> String {
        match self.records.cell(self.row, column) {
            Some(Cell::Input(v)) => v.clone(),
            Some(Cell::Typed(v)) => value_text(v),
            None => String::new(),
        }
    }

    pub fn choose(&mut self, key: &str, column: Option<&str>) {
        if let Some(column) = column {
            if let Err(e) = self.records.map_column(key, column) {
                self.issue = Some(e.to_string());
                return;
            }
            self.defaults.remove(key);
        } else if !self.mapped(key)
            && self.studio.editor.template().variables[key]
                .default
                .is_some()
        {
            self.defaults.insert(key.into());
        }
        self.show(self.row);
    }

    pub fn correct(&mut self, key: &str, text: &str) {
        let column = self.records.column(key).to_owned();
        if let Err(e) = self.records.correct(self.row, &column, text) {
            self.issue = Some(e.to_string());
            return;
        }
        self.show(self.row);
    }

    pub fn show(&mut self, row: usize) {
        self.row = row;
        self.svg.clear();
        self.errors.clear();
        self.issue = None;
        let result = self.records.preview(&mut self.studio, row);
        let template = self.studio.editor.template();
        for error in self.records.row_errors(template, row) {
            if let ListError::Cell { field, message, .. } = error {
                self.errors.insert(field, message);
            }
        }
        for key in &self.keys {
            if self.needs_match(key) {
                self.errors
                    .insert(key.clone(), "Match a column first.".into());
            }
        }
        if let Some(key) = self.first_error() {
            self.issue = Some(format!(
                "Row {row} · {}: {}",
                caption(&self.studio, key),
                self.errors[key]
            ));
            return;
        }
        if let Err(e) = result {
            self.issue = Some(format!("Row {row} · {e}"));
            return;
        }
        // Draft rendering can omit failed elements. A list needs the complete label.
        match self.studio.render(OutputFormat::Svg) {
            Ok(image) => self.svg = String::from_utf8_lossy(&image.bytes).into_owned(),
            Err(e) => {
                if let StudioError::Editor(editor::EditError::Format(
                    FormatError::Barcode { element, .. } | FormatError::Binding { element, .. },
                )) = &e
                {
                    for key in &self.keys {
                        if affected_layers(template, key).contains(&element.as_str()) {
                            self.errors.insert(key.clone(), e.to_string());
                        }
                    }
                }
                self.issue = Some(format!("Row {row} · {e}"));
            }
        }
    }

    pub fn first_error(&self) -> Option<&String> {
        self.keys.iter().find(|key| self.errors.contains_key(*key))
    }

    pub fn review(&mut self, rows: &[usize]) -> Result<Artifact, String> {
        if let Some(key) = self.keys.iter().find(|k| self.needs_match(k)) {
            return Err(format!("Match {} to a column.", caption(&self.studio, key)));
        }
        let template = self.studio.editor.template();
        let bytes = match self.records.export_json(template, rows) {
            Ok(bytes) => bytes,
            Err(e) => {
                if let ListError::Cell { row, .. } = &e {
                    self.show(*row);
                }
                return Err(e.to_string());
            }
        };
        batch_artifact(template, &bytes, None, None).map_err(|e| {
            if let StudioError::Format(FormatError::Render { location, message }) = &e
                && let Some(row) = source_row(location, rows)
            {
                self.show(row);
                self.svg.clear();
                self.issue = Some(format!("Row {row} · {message}"));
                return format!("Row {row} · {message}");
            }
            e.to_string()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_review_uses_expanded_rows_without_replacing_manual_data() {
        let mut original = Studio::new(Sample::Carton).unwrap();
        original.import("boxes.vellum",br#"{
            "schema_version":1,"name":"Boxes","stock":{"width":80,"height":40,"gap":2},
            "variables":{"number":{"kind":"integer"},"total":{"kind":"integer"},"part":{"kind":"text"},"sku":{"kind":"text"}},
            "elements":[{"id":"caption","bounds":{"x":5,"y":5,"width":70,"height":12},
            "content":{"kind":"field","value":{"kind":"field","value":"part"},"style":{"size":4}}}]
        }"#,"",None).unwrap();
        original.set_variable("part", "Manual").unwrap();
        let roles = SerialRoles {
            ordinal: "number".into(),
            total: "total".into(),
            parts: Some("part".into()),
        };
        let row = |sku: &str, parts: &[&str]| SerialInput {
            record: BTreeMap::from([("sku".into(), sku.to_owned())]),
            count: parts.len().to_string(),
            parts: parts.iter().map(|s| s.to_string()).collect(),
        };
        let mut cards = [row("A", &["First", "Second"]), row("B", &["Third"])];
        let (mut list, pages, pdf) = List::numbered(&original, &roles, &cards).unwrap();
        assert_eq!(pages, [1, 2, 3]);
        assert!(pdf.bytes.starts_with(b"%PDF"));
        list.show(2);
        assert_eq!(list.studio.variable_text("number"), "2");
        assert!(list.svg.contains("Second"));
        list.show(3);
        assert_eq!(list.studio.variable_text("number"), "1");
        assert_eq!(list.studio.variable_text("sku"), "B");
        assert!(list.svg.contains("Third"));
        cards[1].parts.clear();
        assert!(List::numbered(&original, &roles, &cards).is_err());
        assert_eq!(original.variable_text("part"), "Manual");
    }

    #[test]
    fn subset_failure_returns_to_original_row_without_leaking_the_previous_label() {
        let mut original = Studio::new(Sample::Carton).unwrap();
        original.set_variable("order", "000042").unwrap();
        original.editor.select(["heading"]).unwrap();
        let before = original.render(OutputFormat::Pdf).unwrap().bytes;
        let csv = b"Dock,order,route,units,sscc\n\
            A,000042,A,1,000123456789012343\n\
            B,000107,B,2,000123456789012343\n\
            C,000108,C,3,000123456789012344";
        let mut list = List::open(&original, "orders.CSV", csv).unwrap();
        assert!(list.needs_match("destination"));
        assert!(list.svg.is_empty());
        list.choose("destination", Some("Dock"));
        assert!(list.mapped("destination"));
        assert_eq!(list.value("order"), "000042");
        assert!(!list.svg.is_empty());
        assert!(list.review(&[1, 3]).unwrap_err().starts_with("Row 3"));
        assert_eq!(list.row, 3);
        assert!(list.svg.is_empty());
        list.correct("sscc", "000123456789012343");
        list.correct("destination", "");
        list.correct("units", "oops");
        assert_eq!(list.errors.len(), 2);
        assert!(list.first_error().is_some());
        assert!(list.svg.is_empty());
        list.correct("destination", "RNO 09");
        list.correct("units", "4");
        assert!(list.review(&[1, 3]).unwrap().bytes.starts_with(b"%PDF"));
        assert_eq!(original.render(OutputFormat::Pdf).unwrap().bytes, before);
        assert_eq!(original.selected().unwrap().id, "heading");
        original.history(false).unwrap();
        assert_ne!(original.variable_text("order"), "000042");
    }
}
