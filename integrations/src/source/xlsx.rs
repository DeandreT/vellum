use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, BufRead, BufReader, Cursor, Read},
};

use calamine::{DataRef, Reader, Xlsx};
use ir::Value;
use quick_xml::{
    Reader as XmlReader,
    events::{BytesStart, Event, attributes::Attribute},
};
use roxmltree::{Document, ParsingOptions};
use zip::ZipArchive;

use crate::{BatchError, Client, ItemReport, Mapping, SourceValue};

use super::Batch;

const MAX_COMPRESSED: usize = 16 * 1024 * 1024;
const MAX_DECOMPRESSED: u64 = 64 * 1024 * 1024;
const MAX_CELLS: usize = 500_000;
const MAX_WORKSHEET_ROW: u32 = 1_048_576;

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
    Date(String),
    Scalar(SourceValue<'a>),
}

impl CellValue<'_> {
    fn as_source(&self) -> SourceValue<'_> {
        match self {
            Self::Text(text) => SourceValue::Text(text),
            Self::Date(day) => SourceValue::Date(day),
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
    Ok(CellValue::Date(value))
}

fn check_archive(bytes: &[u8]) -> Result<(), BatchError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    if archive.len() > 2_048 {
        return Err(BatchError::WorkbookShape("archive exceeds 2,048 entries"));
    }
    let mut remaining = MAX_DECOMPRESSED;
    let mut entries = BTreeSet::new();
    for index in 0..archive.len() {
        let file = archive.by_index(index)?;
        if file.size() > remaining {
            return Err(BatchError::WorkbookShape("expanded archive exceeds 64 MiB"));
        }
        if file.name().contains('\\') || !entries.insert(file.name().to_ascii_lowercase()) {
            return Err(BatchError::WorkbookShape(
                "workbook archive has noncanonical or ambiguous entry names",
            ));
        }
        let shared_strings = file
            .name()
            .rsplit('/')
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("sharedStrings.xml"));
        let limit = remaining + 1;
        let mut bounded = file.take(limit);
        let size = if shared_strings {
            let mut xml = String::new();
            let size = bounded.read_to_string(&mut xml)? as u64;
            if size > remaining {
                return Err(BatchError::WorkbookShape("expanded archive exceeds 64 MiB"));
            }
            check_shared_strings(&xml)?;
            check_sheet_rows(&mut xml.as_bytes())?;
            size
        } else {
            let mut input = BufReader::new(&mut bounded);
            check_sheet_rows(&mut input)?;
            io::copy(&mut input, &mut io::sink())?;
            limit - bounded.limit()
        };
        remaining = remaining
            .checked_sub(size)
            .ok_or(BatchError::WorkbookShape("expanded archive exceeds 64 MiB"))?;
    }
    Ok(())
}

/// The cell reader reports coordinates but discards physical row boundaries.
/// Inspect the XML stream before grouping cells; relationship targets need not
/// use a conventional worksheet filename.
fn check_sheet_rows(input: &mut impl BufRead) -> Result<(), BatchError> {
    let mut xml = XmlReader::from_reader(input);
    xml.config_mut().expand_empty_elements = true;
    xml.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    let mut in_sheet = false;
    let mut in_row = false;
    let mut next_row = 1;
    loop {
        buffer.clear();
        match xml.read_event_into(&mut buffer) {
            Ok(Event::Start(node)) if node.local_name().as_ref() == b"sheetData" => {
                in_sheet = true;
            }
            Ok(Event::Start(node)) if in_sheet && node.local_name().as_ref() == b"row" => {
                let row = row_reference(&node)?
                    .map(|attr| worksheet_row(&attr.value))
                    .transpose()?
                    .unwrap_or(next_row);
                if in_row || row < next_row || row > MAX_WORKSHEET_ROW {
                    return Err(BatchError::WorkbookShape(
                        "worksheet row elements must be unique and ordered",
                    ));
                }
                next_row = row;
                in_row = true;
            }
            Ok(Event::Start(node)) if in_sheet && node.local_name().as_ref() == b"c" => {
                if !in_row {
                    return Err(BatchError::WorkbookShape("worksheet cell is outside a row"));
                }
                if let Some(address) = row_reference(&node)? {
                    let column = address
                        .value
                        .iter()
                        .take_while(|b| b.is_ascii_alphabetic())
                        .count();
                    if !(1..=3).contains(&column)
                        || worksheet_row(&address.value[column..])? != next_row
                    {
                        return Err(BatchError::WorkbookShape(
                            "worksheet cell coordinate does not match its physical row",
                        ));
                    }
                }
            }
            Ok(Event::End(node)) if in_sheet && node.local_name().as_ref() == b"row" => {
                if !in_row {
                    return Err(BatchError::WorkbookShape("unexpected worksheet row end"));
                }
                in_row = false;
                next_row += 1;
            }
            Ok(Event::End(node)) if in_sheet && node.local_name().as_ref() == b"sheetData" => {
                if in_row {
                    return Err(BatchError::WorkbookShape("unclosed worksheet row"));
                }
                return Ok(());
            }
            Err(error) if in_sheet || matches!(error, quick_xml::Error::Io(_)) => {
                return Err(error.into());
            }
            Ok(Event::Eof) if in_sheet => {
                return Err(BatchError::WorkbookShape("unclosed worksheet data"));
            }
            // Other ZIP parts, including binary resources, are not worksheets.
            Ok(Event::Eof) | Err(_) => return Ok(()),
            _ => {}
        }
    }
}

fn row_reference<'a>(node: &'a BytesStart<'_>) -> Result<Option<Attribute<'a>>, BatchError> {
    let mut reference = None;
    // Read every attribute: a duplicate coordinate must never reach the
    // cell reader with a different row from the one checked here.
    for attribute in node.attributes() {
        let attribute = attribute.map_err(quick_xml::Error::from)?;
        if attribute.key.as_ref() == b"r" {
            reference = Some(attribute);
        }
    }
    Ok(reference)
}

fn worksheet_row(address: &[u8]) -> Result<u32, BatchError> {
    std::str::from_utf8(address)
        .ok()
        .filter(|text| text.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|text| text.parse().ok())
        .filter(|row| (1..=MAX_WORKSHEET_ROW).contains(row))
        .ok_or(BatchError::WorkbookShape("invalid worksheet row number"))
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
