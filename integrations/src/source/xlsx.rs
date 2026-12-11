use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Cursor, Read},
};

use calamine::{DataRef, Reader, Xlsx};
use ir::Value;
use roxmltree::{Document, ParsingOptions};
use zip::ZipArchive;

use crate::{BatchError, Client, ItemReport, Mapping, SourceValue};

use super::Batch;

const MAX_COMPRESSED: usize = 16 * 1024 * 1024;
const MAX_DECOMPRESSED: u64 = 64 * 1024 * 1024;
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
    check_archive(&bytes)?;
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
        let name = value
            .as_source()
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
        let get = |name: &str| row.values.get(columns.get(name)?).map(CellValue::as_source);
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

enum CellValue<'a> {
    Text(String),
    Scalar(SourceValue<'a>),
}

impl CellValue<'_> {
    fn as_source(&self) -> SourceValue<'_> {
        match self {
            Self::Text(text) => SourceValue::Text(text),
            Self::Scalar(value) => *value,
        }
    }
}

fn cell_value(value: DataRef<'_>) -> Result<Option<CellValue<'_>>, &'static str> {
    let value = match value {
        DataRef::Empty => return Ok(None),
        DataRef::String(text) => CellValue::Text(text),
        DataRef::SharedString(text) => CellValue::Scalar(SourceValue::Text(text)),
        DataRef::Bool(value) => CellValue::Scalar(SourceValue::Boolean(value)),
        DataRef::Int(value) => CellValue::Scalar(SourceValue::Integer(value)),
        DataRef::Float(value) if value.is_finite() => {
            CellValue::Scalar(SourceValue::WorkbookNumber(value))
        }
        DataRef::DateTime(value) if value.is_datetime() && value.as_f64().fract() == 0.0 => {
            let (year, month, day, ..) = value.to_ymd_hms_milli();
            date(format!("{year:04}-{month:02}-{day:02}"))?
        }
        DataRef::DateTimeIso(value) => {
            let day = value.strip_suffix("T00:00:00").unwrap_or(&value);
            date(day.to_owned())?
        }
        _ => return Err("unsupported worksheet cell value"),
    };
    Ok(Some(value))
}

fn date(value: String) -> Result<CellValue<'static>, &'static str> {
    if !Value::Date(value.clone()).valid() {
        return Err("worksheet date must be an ISO calendar day");
    }
    Ok(CellValue::Text(value))
}

fn check_archive(bytes: &[u8]) -> Result<(), BatchError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    if archive.len() > 2_048 {
        return Err(BatchError::WorkbookShape("archive exceeds 2,048 entries"));
    }
    let mut remaining = MAX_DECOMPRESSED;
    for index in 0..archive.len() {
        let file = archive.by_index(index)?;
        if file.size() > remaining {
            return Err(BatchError::WorkbookShape("expanded archive exceeds 64 MiB"));
        }
        let shared_strings = file
            .name()
            .rsplit('/')
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("sharedStrings.xml"));
        let mut bounded = file.take(remaining + 1);
        let size = if shared_strings {
            let mut xml = String::new();
            let size = bounded.read_to_string(&mut xml)? as u64;
            if size > remaining {
                return Err(BatchError::WorkbookShape("expanded archive exceeds 64 MiB"));
            }
            check_shared_strings(&xml)?;
            size
        } else {
            io::copy(&mut bounded, &mut io::sink())?
        };
        remaining = remaining
            .checked_sub(size)
            .ok_or(BatchError::WorkbookShape("expanded archive exceeds 64 MiB"))?;
    }
    Ok(())
}

fn check_shared_strings(xml: &str) -> Result<(), BatchError> {
    let doc = Document::parse_with_options(
        xml,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_CELLS as u32,
            ..ParsingOptions::default()
        },
    )?;
    let root = doc.root_element();
    if root.tag_name().name() != "sst" {
        return Err(BatchError::WorkbookShape("invalid shared strings root"));
    }
    // The workbook reader reserves this advertised count before reading strings.
    if root.attribute("uniqueCount").is_some_and(|count| {
        count
            .parse::<usize>()
            .map_or(true, |count| count > MAX_CELLS)
    }) {
        return Err(BatchError::WorkbookShape(
            "shared string count exceeds 500,000",
        ));
    }
    Ok(())
}
