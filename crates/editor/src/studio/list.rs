//! A file-local working copy. Row numbers are one-based, excluding the header.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use expr::Bindings;
use ir::{Record, Template, Value, Variable};
use thiserror::Error;

use super::{Studio, StudioError, parse_value, sheet::parse_records};

// Match the Studio batch input and PDF record limits.
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_ROWS: usize = 4096;

#[derive(Debug, Error)]
pub enum ListError {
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

fn csv_error(row: usize) -> ListError {
    if row == 0 {
        ListError::Input("Check the quotes and line breaks in the CSV header.")
    } else {
        ListError::Cell {
            row,
            field: "CSV".into(),
            message: "Check the quotes and line breaks in this row.".into(),
        }
    }
}

// Like integrations/src/source.rs, guard record boundaries because csv deliberately
// tolerates malformed quotes. Leave all field decoding to csv. It skips blank lines,
// so give each empty record an explicit empty first cell, never inside quoted text.
fn csv_input(text: &str) -> Result<String, ListError> {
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
                (_, b',') => Start,
                (Closed, _) | (Bare, b'"') | (_, b'\r') => return Err(csv_error(row)),
                _ => Bare,
            };
        }
        if !matches!(position, Quoted) {
            row += 1;
            position = Start;
        }
    }
    if matches!(position, Quoted) {
        return Err(csv_error(row));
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
    pub fn from_json(bytes: &[u8]) -> Result<Self, ListError> {
        let records = parse_records("List", bytes)?;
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
        if bytes.len() > MAX_BYTES {
            return Err(ListError::Input(
                "Split the list into files of at most 4 MiB.",
            ));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| ListError::Input("Use UTF-8 CSV."))?;
        let input = csv_input(text.trim_start_matches('\u{feff}'))?;
        let mut reader = csv::ReaderBuilder::new()
            .flexible(true)
            .from_reader(input.as_bytes());
        let headers = reader.headers().map_err(|_| csv_error(0))?;
        let mut columns: Vec<Arc<str>> = Vec::new();
        for name in headers.iter().map(str::trim) {
            if columns.len() == 256 || name.is_empty() || columns.iter().any(|c| c.as_ref() == name)
            {
                return Err(ListError::Input(
                    "Use 1–256 unique, non-empty column names.",
                ));
            }
            columns.push(Arc::<str>::from(name));
        }
        let mut rows = Vec::new();
        for result in reader.records() {
            if rows.len() == MAX_ROWS {
                return Err(ListError::Input(
                    "Split the list into batches of at most 4096 rows.",
                ));
            }
            let cells = result.map_err(|_| csv_error(rows.len() + 1))?;
            if cells.len() > columns.len() {
                return Err(ListError::Cell {
                    row: rows.len() + 1,
                    field: "CSV".into(),
                    message: "More values than column names.".into(),
                });
            }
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
