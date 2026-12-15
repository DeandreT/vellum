//! A file-local working copy. Row numbers are one-based, excluding the header.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use expr::Bindings;
pub use formats::serial_job::SerialRoles;
use formats::serial_job::{SerialJob, SerialRow};
use ir::{Record, Template, Value, Variable};
use thiserror::Error;

use super::{Studio, StudioError, parse_value};

mod files;

// Match the Studio batch input and PDF record limits.
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_ROWS: usize = 4096;

#[derive(Debug, Error)]
pub enum ListError {
    #[error("Invalid XML list: {0}")]
    InputXml(String),
    #[error("Invalid XLSX workbook: {0}")]
    Workbook(String),
    #[error("{0}")]
    Serial(String),
    #[error("{0}")]
    Input(&'static str),
    #[error("Row {row} · {field}: {message}")]
    Cell {
        row: usize,
        field: String,
        message: String,
    },
    #[error(transparent)]
    Studio(#[from] StudioError),
}

#[derive(Clone, Debug)]
pub enum Cell {
    Typed(Value),
    Input(String),
}

impl Cell {
    fn value(&self, field: &str, variable: &Variable) -> Result<Value, String> {
        match self {
            Self::Input(text) | Self::Typed(Value::Text(text)) if text.trim().is_empty() => {
                Err("Missing value.".into())
            }
            Self::Input(text) => parse_value(field, variable.kind, text)
                .map_err(|error| error.to_string())?
                .ok_or_else(|| "Missing value.".into()),
            Self::Typed(value) => Ok(value.clone()),
        }
    }
}

/// Direct and compound bindings for highlighting text, barcodes and conditional layers.
pub fn affected_layers<'a>(template: &'a Template, field: &str) -> Vec<&'a str> {
    template
        .elements
        .iter()
        .filter_map(|layer| {
            let mut found = false;
            for expr in layer
                .content
                .expression()
                .into_iter()
                .chain(&layer.show_when)
            {
                expr.visit_fields(&mut |name| found |= name == field);
            }
            found.then_some(layer.id.as_str())
        })
        .collect()
}

type Row = BTreeMap<Arc<str>, Cell>;

/// A local card before typing. Parts belong to this row, never to a global queue.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SerialInput {
    pub record: BTreeMap<String, String>,
    pub count: String,
    pub parts: Vec<String>,
}

impl Studio {
    /// Only the native parser establishes the frequency and the prompt order.
    /// The mapped form already contains the operator's local variable names.
    pub fn serial_roles(&self) -> Option<SerialRoles> {
        let template = self.editor.template();
        let fields = &template.operator_form.as_ref()?.fields;
        let has = |code| {
            self.editor
                .import_diagnostics()
                .iter()
                .any(|d| d.code == code)
        };
        let (ordinal, total, parts) = match fields.as_slice() {
            [index, count] if has("btw_job_series") => (index, count, None),
            [part, index, count] if has("btw_box_series") => (index, count, Some(part)),
            _ => return None,
        };
        let kind = |field: &ir::FormField| template.variables.get(&field.variable).map(|v| v.kind);
        if kind(ordinal) != Some(ir::ValueType::Integer)
            || kind(total) != Some(ir::ValueType::Integer)
            || parts.is_some_and(|p| kind(p) != Some(ir::ValueType::Text))
        {
            return None;
        }
        Some(SerialRoles {
            ordinal: ordinal.variable.clone(),
            total: total.variable.clone(),
            parts: parts.map(|p| p.variable.clone()),
        })
    }

    /// Generate a detached list. Keep the working draft, history and preview untouched.
    pub fn serial_list(
        &self,
        roles: &SerialRoles,
        rows: &[SerialInput],
    ) -> Result<RecordList, ListError> {
        if self.serial_roles().is_some_and(|hint| hint != *roles) {
            return Err(ListError::Input(
                "Use the mapped roles for this serial layout.",
            ));
        }
        if !(1..=MAX_ROWS).contains(&rows.len()) {
            return Err(ListError::Input("Supply 1 to 4096 source rows."));
        }
        let template = self.editor.template();
        let mut job = SerialJob {
            roles: roles.clone(),
            rows: Vec::with_capacity(rows.len()),
        };
        let mut remaining = MAX_BYTES;
        for (i, input) in rows.iter().enumerate() {
            let row = i + 1;
            let invalid_count = || ListError::Cell {
                row,
                field: "Count".into(),
                message: "Enter a whole number from 1 to 4096.".into(),
            };
            let count = input
                .count
                .parse::<usize>()
                .ok()
                .filter(|n| {
                    (1..=MAX_ROWS).contains(n) && input.count.bytes().all(|b| b.is_ascii_digit())
                })
                .ok_or_else(invalid_count)?;
            if input.parts.len() != if roles.parts.is_some() { count } else { 0 } {
                return Err(ListError::Cell {
                    row,
                    field: "Parts".into(),
                    message: "Supply exactly one value per box, or none for a count-only job."
                        .into(),
                });
            }
            for value in input
                .record
                .keys()
                .chain(input.record.values())
                .chain(&input.parts)
                .chain([&input.count])
            {
                remaining = remaining.checked_sub(value.len()).ok_or(ListError::Input(
                    "Split the inputs into jobs of at most 4 MiB.",
                ))?;
            }
            let mut record = Record::new();
            for (field, text) in &input.record {
                let variable = template
                    .variables
                    .get(field)
                    .ok_or(ListError::Input("Use only mapped label fields."))?;
                let value =
                    Cell::Input(text.clone())
                        .value(field, variable)
                        .map_err(|message| ListError::Cell {
                            row,
                            field: field.clone(),
                            message,
                        })?;
                record.insert(field.clone(), value);
            }
            job.rows.push(SerialRow {
                count,
                record,
                parts: input.parts.clone(),
            });
        }
        RecordList::from_records(job.expand(template).map_err(ListError::Serial)?)
    }
}

fn csv_error(row: usize, format: &'static str) -> ListError {
    if row == 0 {
        ListError::Input("Check the quotes and line breaks in the header.")
    } else {
        ListError::Cell {
            row,
            field: format.into(),
            message: "Check the quotes and line breaks in this row.".into(),
        }
    }
}

// Like integrations/src/source.rs, guard record boundaries because csv deliberately
// tolerates malformed quotes. Leave all field decoding to csv. It skips blank lines,
// so give each empty record an explicit empty first cell, never inside quoted text.
fn csv_input(text: &str, delimiter: u8, format: &'static str) -> Result<String, ListError> {
    enum Position {
        Start,
        Bare,
        Quoted,
        Closed,
    }
    use Position::*;
    let mut position = Start;
    let mut row = 0;
    let mut input = String::with_capacity(text.len());
    let mut width = 1;
    for line in text.split_inclusive('\n') {
        let body = line
            .strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line);
        if body.is_empty() && !matches!(position, Quoted) {
            input.push_str("\"\"");
        }
        input.push_str(line);
        for byte in body.bytes() {
            position = match (position, byte) {
                (Start | Closed, b'"') => Quoted,
                (Quoted, b'"') => Closed,
                (Quoted, _) => Quoted,
                (_, b) if b == delimiter => {
                    width += 1;
                    if width > 256 {
                        return Err(ListError::Input("Use at most 256 columns."));
                    }
                    Start
                }
                (Closed, _) | (Bare, b'"') | (_, b'\r') => return Err(csv_error(row, format)),
                _ => Bare,
            };
        }
        if !matches!(position, Quoted) {
            row += 1;
            if row > MAX_ROWS + 1 {
                return Err(ListError::Input("Use at most 4096 data rows."));
            }
            width = 1;
            position = Start;
        }
    }
    if matches!(position, Quoted) {
        return Err(csv_error(row, format));
    }
    Ok(input)
}

#[derive(Clone, Debug)]
pub struct RecordList {
    columns: Vec<Arc<str>>,
    rows: Vec<Row>,
    matches: BTreeMap<String, String>,
}

impl RecordList {
    fn from_records(records: Vec<Record>) -> Result<Self, ListError> {
        let mut columns = BTreeSet::new();
        let mut rows = Vec::new();
        for record in records {
            let mut row = Row::new();
            for (key, value) in record {
                let key = Arc::<str>::from(key);
                columns.insert(key.clone());
                row.insert(key, Cell::Typed(value));
            }
            rows.push(row);
        }
        Self::new(columns.into_iter().collect(), rows)
    }

    /// UTF-8 CSV with a header. Count logical data records, including empty ones.
    pub fn from_csv(bytes: &[u8]) -> Result<Self, ListError> {
        Self::delimited(bytes, b',', "CSV")
    }

    fn delimited(bytes: &[u8], delimiter: u8, format: &'static str) -> Result<Self, ListError> {
        let text = files::text(bytes)?;
        let input = csv_input(text, delimiter, format)?;
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .flexible(true)
            .from_reader(input.as_bytes());
        let headers = reader.headers().map_err(|_| csv_error(0, format))?;
        let mut columns = Vec::new();
        for name in headers {
            files::header(&mut columns, name)?;
        }
        let mut count = 0;
        let mut rows = Vec::new();
        for result in reader.records() {
            if rows.len() == MAX_ROWS {
                return Err(ListError::Input(
                    "Split the list into batches of at most 4096 rows.",
                ));
            }
            let cells = result.map_err(|_| csv_error(rows.len() + 1, format))?;
            if cells.len() > columns.len() {
                return Err(ListError::Cell {
                    row: rows.len() + 1,
                    field: format.into(),
                    message: "More values than column names.".into(),
                });
            }
            count += cells.len();
            files::check_count(count)?;
            rows.push(
                columns
                    .iter()
                    .cloned()
                    .zip(cells.iter().map(|s| Cell::Input(s.into())))
                    .collect(),
            );
        }
        Self::new(columns, rows)
    }

    fn new(columns: Vec<Arc<str>>, rows: Vec<Row>) -> Result<Self, ListError> {
        if !(1..=MAX_ROWS).contains(&rows.len()) {
            return Err(ListError::Input("Choose a list with 1–4096 rows."));
        }
        Ok(Self {
            columns,
            rows,
            matches: BTreeMap::new(),
        })
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn columns(&self) -> impl Iterator<Item = &str> {
        self.columns.iter().map(AsRef::as_ref)
    }

    pub fn cell(&self, row: usize, column: &str) -> Option<&Cell> {
        self.rows.get(row.checked_sub(1)?)?.get(column)
    }

    /// Exact names match automatically. Overrides refer to source columns, not layer IDs.
    pub fn column<'a>(&'a self, field: &'a str) -> &'a str {
        self.matches.get(field).map_or(field, String::as_str)
    }

    pub fn map_column(&mut self, field: &str, column: &str) -> Result<(), ListError> {
        if !self.columns().any(|name| name == column) {
            return Err(ListError::Input("Choose an existing column."));
        }
        self.matches.insert(field.into(), column.into());
        Ok(())
    }

    /// Edits travel with the source column even if the operator changes the mapping.
    pub fn correct(&mut self, row: usize, column: &str, text: &str) -> Result<(), ListError> {
        let index = self.index(row)?;
        let key = self
            .columns
            .iter()
            .find(|key| key.as_ref() == column)
            .ok_or(ListError::Input("Choose an existing column."))?;
        self.rows[index].insert(key.clone(), Cell::Input(text.into()));
        Ok(())
    }

    fn index(&self, row: usize) -> Result<usize, ListError> {
        if !(1..=self.row_count()).contains(&row) {
            return Err(ListError::Input("Choose an existing row."));
        }
        Ok(row - 1)
    }

    /// Build a fresh record, never overlay the previous preview or coerce a typed cell.
    pub fn record(&self, template: &Template, row: usize) -> Result<Record, ListError> {
        let (record, errors) = self.resolve(template, row);
        errors.into_iter().next().map_or(Ok(record), Err)
    }

    /// All corrections for one displayed row, without changing the active preview.
    pub fn row_errors(&self, template: &Template, row: usize) -> Vec<ListError> {
        self.resolve(template, row).1
    }

    fn resolve(&self, template: &Template, row: usize) -> (Record, Vec<ListError>) {
        let mut record = Record::new();
        let mut errors = Vec::new();
        let cells = match self.index(row) {
            Ok(index) => &self.rows[index],
            Err(error) => return (record, vec![error]),
        };
        for (field, variable) in &template.variables {
            let column = self.column(field);
            let result = match cells.get(column) {
                None if variable.default.is_some() && !self.columns().any(|c| c == column) => {
                    continue;
                }
                None if !self.columns().any(|c| c == column) => Err("Choose a column.".into()),
                None => Err(format!("Fill in {column}.")),
                Some(cell) => cell.value(field, variable),
            }
            .and_then(|value| {
                let entry = Record::from([(field.clone(), value)]);
                Bindings::new(&template.variables, &entry).map_err(|e| e.to_string())?;
                record.extend(entry);
                Ok(())
            });
            if let Err(message) = result {
                errors.push(ListError::Cell {
                    row,
                    field: field.clone(),
                    message,
                });
            }
        }
        if record.is_empty() && errors.is_empty() {
            errors.push(ListError::Input(
                "Match at least one column to a label field.",
            ));
        }
        (record, errors)
    }

    /// Replace the snapshot even on failure. Discard any cached image on error;
    /// Studio blocks draft rendering and output until a valid preview replaces it.
    pub fn preview(&self, studio: &mut Studio, row: usize) -> Result<(), ListError> {
        let (record, errors) = self.resolve(studio.editor.template(), row);
        studio
            .editor
            .set_preview_record(record)
            .map_err(StudioError::from)?;
        studio.save_defaults = false;
        studio.inputs = Default::default();
        for error in &errors {
            let key = match error {
                ListError::Cell { field, .. } => field.clone(),
                _ => String::new(),
            };
            studio.inputs.list_errors.insert(key, error.to_string());
        }
        errors.into_iter().next().map_or(Ok(()), Err)
    }

    /// Input for batch_artifact or sheet_artifact. No implicit selection or skipped rows.
    pub fn export_json(&self, template: &Template, rows: &[usize]) -> Result<Vec<u8>, ListError> {
        let mut seen = BTreeSet::new();
        let mut bytes = vec![b'['];
        for &row in rows {
            if !seen.insert(row) {
                return Err(ListError::Input("Choose each row only once."));
            }
            if seen.len() > 1 {
                bytes.push(b',');
            }
            serde_json::to_writer(&mut bytes, &self.record(template, row)?)
                .map_err(StudioError::from)?;
            if bytes.len() >= MAX_BYTES {
                return Err(ListError::Input(
                    "Split the records into batches of at most 4 MiB.",
                ));
            }
        }
        if seen.is_empty() {
            return Err(ListError::Input("Choose at least one row."));
        }
        bytes.push(b']');
        Ok(bytes)
    }
}

#[test]
fn serial_cards_validate_before_replacing_any_preview() {
    use ir::ValueType::{Integer, Text};
    let mut studio = Studio::new(super::Sample::Bin).unwrap();
    studio
        .create_blank("Shipment", "80", "40", ir::Unit::Mm)
        .unwrap();
    for (key, kind) in [
        ("i", Integer),
        ("n", Integer),
        ("items", Text),
        ("line", Integer),
    ] {
        studio.add_variable(key, kind).unwrap();
    }
    assert!(studio.serial_roles().is_none());
    let roles = SerialRoles {
        ordinal: "i".into(),
        total: "n".into(),
        parts: Some("items".into()),
    };
    let mut card = SerialInput {
        count: "2".into(),
        record: BTreeMap::from([("line".into(), "42".into())]),
        parts: vec!["first".into(), "second".into()],
    };
    let revision = studio.revision().unwrap();
    let generate = |input| studio.serial_list(&roles, &[input]);
    let list = generate(card.clone()).unwrap();
    let second = list.record(studio.editor.template(), 2).unwrap();
    assert_eq!(second["line"], Value::Integer(42));
    assert_eq!(second["items"], Value::Text("second".into()));
    for count in ["+2", "2.0", " 2", "2 ", "99999999999999999999999"] {
        card.count = count.into();
        assert!(generate(card.clone()).is_err());
    }
    card.count = "2".into();
    card.record.insert("line".into(), "NaN".into());
    assert!(generate(card).is_err());
    assert_eq!(
        studio.revision().unwrap().verify().unwrap(),
        revision.verify().unwrap()
    );
    assert!(studio.editor.preview_record().is_empty());
    assert!(studio.editor.can_undo());
}
