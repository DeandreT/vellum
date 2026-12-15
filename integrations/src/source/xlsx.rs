use crate::{BatchError, Client, ItemReport, Mapping, SourceValue};
use calamine::{Reader, Xlsx};
use record_input::xlsx::{CellValue, Error, cell_value, check_archive};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Cursor, Read},
};

use super::Batch;

const MAX_COMPRESSED: usize = 16 * 1024 * 1024;

const MAX_CELLS: usize = 500_000;

/// Admit mapped rows from a bounded values-only worksheet.
pub fn submit_xlsx(
    client: &Client,
    mapping: &Mapping,
    input: impl Read,
    sheet: &str,
    report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
    let mut bytes = Vec::new();
    input
        .take((MAX_COMPRESSED + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_COMPRESSED {
        return Err(BatchError::WorkbookShape("archive exceeds 16 MiB"));
    }
    check_archive(&bytes, false).map_err(|error| match error {
        Error::Io(e) => BatchError::Input(e),
        Error::Zip(e) => BatchError::WorkbookZip(e),
        Error::Xml(e) => BatchError::WorkbookXml(e),
        Error::Document(e) => BatchError::Xml(e),
        Error::WorkbookShape(e) => BatchError::WorkbookShape(e),
    })?;
    let mut workbook = Xlsx::new(Cursor::new(bytes.as_slice()))?;
    let mut cells = workbook.worksheet_cells_reader(sheet)?;
    let mut rows = BTreeMap::<u32, Row<'_>>::new();
    let mut cell_count = 0;
    while let Some(cell) = cells.next_cell_with_formula_metadata()? {
        cell_count += 1;
        if cell_count > MAX_CELLS {
            return Err(BatchError::WorkbookShape("worksheet exceeds 500,000 cells"));
        }
        let (row, column) = cell.pos;
        let row = rows.entry(row).or_default();
        if !row.occupied.insert(column) {
            row.problem = Some("duplicate worksheet cell");
        } else if cell.formula.is_some() {
            row.problem = Some("worksheet rows must contain literal values");
        } else {
            match cell_value(cell.value) {
                Ok(Some(value)) => {
                    row.values.insert(column, value);
                }
                Ok(None) => (),
                Err(error) => row.problem = Some(error),
            }
        }
    }

    let header = rows.remove(&0).ok_or(BatchError::WorkbookShape(
        "the first worksheet row must contain headers",
    ))?;
    if let Some(error) = header.problem {
        return Err(BatchError::WorkbookShape(error));
    }
    let mut columns = Vec::with_capacity(header.values.len());
    for (column, value) in &header.values {
        let name = as_source(value)
            .text()
            .filter(|text| !text.trim().is_empty())
            .ok_or(BatchError::WorkbookShape(
                "worksheet headers must be nonempty text",
            ))?;
        columns.push((name, *column));
    }
    mapping.check_columns(columns.iter().map(|(name, _)| *name))?;
    let columns: BTreeMap<_, _> = columns.into_iter().collect();
    let mut batch = Batch::new(client, mapping, report);
    for (row_number, row) in rows {
        if row.values.is_empty() && row.problem.is_none() {
            continue;
        }
        let problem = row.problem.or_else(|| {
            row.values
                .keys()
                .any(|column| !header.values.contains_key(column))
                .then_some("worksheet row has a value without a header")
        });
        let get = |name: &str| row.values.get(columns.get(name)?).map(as_source);
        batch.item(u64::from(row_number), get, problem)?;
    }
    Ok(batch.all_admitted())
}

#[derive(Default)]
struct Row<'a> {
    occupied: BTreeSet<u32>,
    values: BTreeMap<u32, CellValue<'a>>,
    problem: Option<&'static str>,
}

fn as_source<'a>(value: &'a CellValue<'_>) -> SourceValue<'a> {
    match value {
        CellValue::Text(text) => SourceValue::Text(text),
        CellValue::Shared(text) => SourceValue::Text(text),
        CellValue::Date(day) => SourceValue::Date(day),
        CellValue::Boolean(v) => SourceValue::Boolean(*v),
        CellValue::Integer(v) => SourceValue::Integer(*v),
        CellValue::Number(v) => SourceValue::WorkbookNumber(*v),
    }
}
