//! Decode detached list inputs. Only the label mapping decides how to parse text.
use std::{collections::BTreeSet, fmt, io::Cursor, sync::Arc};

use calamine::{Reader, SheetType, SheetVisible, Xlsx};
use ir::Value;
use record_input::{
    plain_element, record_fields, whitespace_or_comment,
    xlsx::{self, CellValue},
};
use serde::{
    Deserializer,
    de::{Error, MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;

use super::{Cell, ListError, MAX_BYTES, MAX_ROWS, RecordList, Row, StudioError};

const MAX_CELLS: usize = 100_000;
const HEADERS: ListError = ListError::Input("Use 1–256 unique, non-empty column names.");

fn size(bytes: &[u8]) -> Result<(), ListError> {
    if bytes.len() > MAX_BYTES {
        return Err(ListError::Input(
            "Split the list into files of at most 4 MiB.",
        ));
    }
    Ok(())
}

pub(super) fn text(bytes: &[u8]) -> Result<&str, ListError> {
    size(bytes)?;
    let s = std::str::from_utf8(bytes).map_err(|_| ListError::Input("Save the list as UTF-8."))?;
    Ok(s.strip_prefix('\u{feff}').unwrap_or(s))
}

pub(super) fn check_count(count: usize) -> Result<(), ListError> {
    if count > MAX_CELLS {
        return Err(ListError::Input(
            "Split the list into batches of at most 100,000 cells.",
        ));
    }
    Ok(())
}

pub(super) fn header(columns: &mut Vec<Arc<str>>, name: &str) -> Result<(), ListError> {
    let name = name.trim();
    if columns.len() >= 256 || name.is_empty() || columns.iter().any(|c| c.as_ref() == name) {
        return Err(HEADERS);
    }
    columns.push(name.into());
    Ok(())
}

fn problem(row: usize, field: &str, message: impl ToString) -> ListError {
    ListError::Cell {
        row,
        field: field.into(),
        message: message.to_string(),
    }
}

impl RecordList {
    /// Read an in-memory file without changing the current preview or template.
    pub fn from_file(name: &str, bytes: &[u8]) -> Result<Self, ListError> {
        let extension = name.rsplit_once('.').map_or("", |(_, ext)| ext);
        match extension.to_ascii_lowercase().as_str() {
            "csv" => Self::from_csv(bytes),
            "tsv" => Self::delimited(bytes, b'\t', "TSV"),
            "json" => Self::from_json(bytes),
            "xml" => Self::xml(text(bytes)?),
            "xlsx" => Self::xlsx(bytes),
            _ => Err(ListError::Input(
                "Choose a CSV, TSV, JSON, XLSX or XML file.",
            )),
        }
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, ListError> {
        let mut input = serde_json::Deserializer::from_str(text(bytes)?);
        let rows = input.deserialize_seq(JsonRows).map_err(StudioError::from)?;
        input.end().map_err(StudioError::from)?;
        Self::named(rows)
    }

    fn named(rows: Vec<Row>) -> Result<Self, ListError> {
        let columns: BTreeSet<_> = rows.iter().flat_map(|r| r.keys().cloned()).collect();
        if !(1..=256).contains(&columns.len()) {
            return Err(HEADERS);
        }
        Self::new(columns.into_iter().collect(), rows)
    }

    fn xml(input: &str) -> Result<Self, ListError> {
        let doc = roxmltree::Document::parse_with_options(
            input,
            roxmltree::ParsingOptions {
                allow_dtd: false,
                nodes_limit: 250_000,
                ..Default::default()
            },
        )
        .map_err(|e| ListError::InputXml(e.to_string()))?;
        let root = doc.root_element();
        if !plain_element(root) || !root.has_tag_name("records") {
            return Err(ListError::Input(
                "Use a <records> root containing flat <record> elements.",
            ));
        }
        let mut rows = Vec::new();
        let mut count = 0;
        for record in root.children().filter(|n| !whitespace_or_comment(*n)) {
            if rows.len() >= MAX_ROWS {
                return Err(ListError::Input("Use at most 4096 data rows."));
            }
            let fields = record_fields(record).map_err(|e| problem(rows.len() + 1, "XML", e))?;
            count += fields.len();
            check_count(count)?;
            rows.push(
                fields
                    .into_iter()
                    .map(|(k, v)| (Arc::from(k), Cell::Input(v)))
                    .collect(),
            );
        }
        Self::named(rows)
    }

    fn xlsx(bytes: &[u8]) -> Result<Self, ListError> {
        size(bytes)?;
        xlsx::check_archive(bytes, true).map_err(|e| ListError::Workbook(e.to_string()))?;
        let mut book =
            Xlsx::new(Cursor::new(bytes)).map_err(|e| ListError::Workbook(e.to_string()))?;
        let [sheet] = book.sheets_metadata() else {
            return Err(ListError::Input("Save one visible worksheet per list."));
        };
        if sheet.typ != SheetType::WorkSheet || sheet.visible != SheetVisible::Visible {
            return Err(ListError::Input("Choose a visible worksheet."));
        }
        let name = sheet.name.clone();
        let mut cells = book
            .worksheet_cells_reader(&name)
            .map_err(|e| ListError::Workbook(e.to_string()))?;
        let mut columns: Vec<Arc<str>> = Vec::new();
        let mut rows: Vec<Row> = Vec::new();
        let mut remaining = MAX_BYTES;
        let mut previous = None;
        let mut count = 0;
        while let Some(cell) = cells
            .next_cell_with_formula_metadata()
            .map_err(|e| ListError::Workbook(e.to_string()))?
        {
            count += 1;
            check_count(count)?;
            let (row, col) = (cell.pos.0 as usize, cell.pos.1 as usize);
            if row > MAX_ROWS || col >= 256 {
                return Err(ListError::Input(
                    "Use at most 4096 data rows and 256 columns.",
                ));
            }
            if previous.is_some_and(|p| p >= cell.pos) {
                return Err(ListError::Input(
                    "Use unique worksheet cells in row and column order.",
                ));
            }
            previous = Some(cell.pos);
            let field = columns.get(col).map_or("XLSX", AsRef::as_ref);
            if cell.formula.is_some() {
                return Err(problem(row, field, "Replace formulas with literal values."));
            }
            let value = xlsx::cell_value(cell.value).map_err(|e| problem(row, field, e))?;
            let len = match &value {
                Some(CellValue::Text(s) | CellValue::Date(s)) => s.len(),
                Some(CellValue::Shared(s)) => s.len(),
                _ => 0,
            };
            remaining = remaining
                .checked_sub(len)
                .ok_or(ListError::Input("Use at most 4 MiB of worksheet text."))?;
            if row == 0 {
                if col != columns.len() {
                    return Err(HEADERS);
                }
                match value {
                    Some(CellValue::Text(s)) => header(&mut columns, &s)?,
                    Some(CellValue::Shared(s)) => header(&mut columns, s)?,
                    _ => return Err(HEADERS),
                }
                continue;
            }
            let key = columns
                .get(col)
                .ok_or_else(|| problem(row, "XLSX", "Add a header for every column."))?;
            rows.resize_with(row, Row::new);
            let input = match value {
                None => continue,
                Some(CellValue::Shared(s)) => Cell::Input(s.into()),
                Some(CellValue::Text(s)) => Cell::Input(s),
                Some(CellValue::Date(s)) => Cell::Typed(Value::Date(s)),
                Some(CellValue::Boolean(v)) => Cell::Typed(Value::Boolean(v)),
                Some(CellValue::Integer(v)) => Cell::Typed(Value::Integer(v)),
                Some(CellValue::Number(n))
                    if n.fract() == 0. && n.abs() <= 9_007_199_254_740_991. =>
                {
                    Cell::Typed(Value::Integer(n as i64))
                }
                Some(CellValue::Number(n)) => Cell::Typed(Value::Decimal(n)),
            };
            rows[row - 1].insert(key.clone(), input);
        }
        Self::new(columns, rows)
    }
}

// Read each member before inserting it so duplicate keys cannot be overwritten.
struct JsonRows;
impl<'de> Visitor<'de> for JsonRows {
    type Value = Vec<Row>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of record objects")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<Row>, A::Error> {
        let mut rows = Vec::new();
        let mut count = 0;
        while let Some(raw) = seq.next_element::<&RawValue>()? {
            let number = rows.len() + 1;
            if number > MAX_ROWS {
                return Err(A::Error::custom("Use at most 4096 rows."));
            }
            let row = serde_json::Deserializer::from_str(raw.get())
                .deserialize_map(JsonRow)
                .map_err(|e| A::Error::custom(format_args!("Row {number}: {e}")))?;
            count += row.len();
            check_count(count).map_err(A::Error::custom)?;
            rows.push(row);
        }
        Ok(rows)
    }
}

struct JsonRow;
impl<'de> Visitor<'de> for JsonRow {
    type Value = Row;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a record object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Row, A::Error> {
        let mut row = Row::new();
        while let Some(name) = fields.next_key::<String>()? {
            if name.trim() != name
                || name.is_empty()
                || row.len() >= 256
                || row.contains_key(name.as_str())
            {
                return Err(A::Error::custom(
                    "Use unique JSON field names without surrounding spaces (maximum 256).",
                ));
            }
            let raw = fields.next_value::<&RawValue>()?.get();
            let input = match raw.as_bytes()[0] {
                b'{' => serde_json::from_str::<Value>(raw).map(Cell::Typed),
                b'"' => serde_json::from_str(raw).map(Cell::Input),
                b't' | b'f' => serde_json::from_str(raw).map(|v| Cell::Typed(Value::Boolean(v))),
                b'-' | b'0'..=b'9' if raw.contains(['.', 'e', 'E']) => {
                    serde_json::from_str(raw).map(|v| Cell::Typed(Value::Decimal(v)))
                }
                b'-' | b'0'..=b'9' => {
                    serde_json::from_str(raw).map(|v| Cell::Typed(Value::Integer(v)))
                }
                _ => {
                    return Err(A::Error::custom(format_args!(
                        "{name}: use a scalar or a typed value."
                    )));
                }
            }
            .map_err(|e| A::Error::custom(format_args!("{name}: {e}")))?;
            row.insert(name.into(), input);
        }
        Ok(row)
    }
}
