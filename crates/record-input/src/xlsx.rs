use std::{
    collections::BTreeSet,
    io::{self, BufRead, BufReader, Cursor, Read},
};

use calamine::DataRef;
use ir::Value;
use quick_xml::{
    Reader as XmlReader,
    events::{BytesStart, Event, attributes::Attribute},
};
use roxmltree::{Document, ParsingOptions};
use zip::ZipArchive;

const MAX_DECOMPRESSED: u64 = 64 * 1024 * 1024;
const MAX_CELLS: usize = 500_000;
const MAX_WORKSHEET_ROW: u32 = 1_048_576;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),
    #[error(transparent)]
    Xml(#[from] quick_xml::Error),
    #[error(transparent)]
    Document(#[from] roxmltree::Error),
    #[error("{0}")]
    WorkbookShape(&'static str),
}
pub enum CellValue<'a> {
    Text(String),
    Date(String),
    Shared(&'a str),
    Boolean(bool),
    Integer(i64),
    Number(f64),
}

pub fn cell_value(value: DataRef<'_>) -> Result<Option<CellValue<'_>>, &'static str> {
    let value = match value {
        DataRef::Empty => return Ok(None),
        DataRef::String(text) => CellValue::Text(text),
        DataRef::SharedString(text) => CellValue::Shared(text),
        DataRef::Bool(value) => CellValue::Boolean(value),
        DataRef::Int(value) => CellValue::Integer(value),
        DataRef::Float(value) if value.is_finite() => CellValue::Number(value),
        DataRef::DateTime(value)
            if value.is_datetime()
                && value.as_f64().fract() == 0.0
                && (0.0..=2_958_465.0).contains(&value.as_f64()) =>
        {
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

/// Check physical XML rows before the cell reader drops their boundaries.
/// An interactive list additionally requires one unambiguous values-only sheet.
pub fn check_archive(bytes: &[u8], studio: bool) -> Result<(), Error> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    if archive.len() > 2_048 {
        return Err(Error::WorkbookShape("archive exceeds 2,048 entries"));
    }
    let (mut remaining, too_large) = if studio {
        (16 * 1024 * 1024, "expanded workbook exceeds 16 MiB")
    } else {
        (MAX_DECOMPRESSED, "expanded archive exceeds 64 MiB")
    };
    let mut entries = BTreeSet::new();
    for index in 0..archive.len() {
        let file = archive.by_index(index)?;
        if file.size() > remaining {
            return Err(Error::WorkbookShape(too_large));
        }
        if file.name().contains('\\') || !entries.insert(file.name().to_ascii_lowercase()) {
            return Err(Error::WorkbookShape(
                "workbook archive has noncanonical or ambiguous entry names",
            ));
        }
        let shared_strings = file
            .name()
            .rsplit('/')
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("sharedStrings.xml"));
        let inspect = studio && (file.name().ends_with(".xml") || file.name().ends_with(".rels"));
        let limit = remaining + 1;
        let mut bounded = file.take(limit);
        let size = if shared_strings || inspect {
            let mut xml = String::new();
            let size = bounded.read_to_string(&mut xml)? as u64;
            if size > remaining {
                return Err(Error::WorkbookShape(too_large));
            }
            if shared_strings {
                check_shared_strings(&xml)?;
            }
            if inspect {
                check_list_xml(&xml)?;
            }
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
            .ok_or(Error::WorkbookShape(too_large))?;
    }
    Ok(())
}

// Spreadsheet readers accept duplicate values, fall back to string index zero
// on malformed indices and interpret arbitrary nonzero boolean text as true.
// Reject these before decoding, rather than silently changing a source cell.
fn check_list_xml(xml: &str) -> Result<(), Error> {
    let doc = Document::parse_with_options(
        xml,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 350_000,
            ..Default::default()
        },
    )?;
    let root = doc.root_element();
    if root.tag_name().name() != "worksheet" {
        return Ok(());
    }
    let mut sheets = root
        .children()
        .filter(|n| n.tag_name().name() == "sheetData");
    let data = sheets
        .next()
        .ok_or(Error::WorkbookShape("missing worksheet data"))?;
    if sheets.next().is_some()
        || root
            .descendants()
            .any(|n| matches!(n.tag_name().name(), "mergeCell" | "f"))
    {
        return Err(Error::WorkbookShape(
            "use one values-only table without formulas or merged cells",
        ));
    }
    for row in data
        .children()
        .filter(|n| !crate::whitespace_or_comment(*n))
    {
        if row.tag_name().name() != "row" || !row.children().any(|n| n.is_element()) {
            return Err(Error::WorkbookShape(
                "expected worksheet rows with explicit cells",
            ));
        }
        for cell in row.children().filter(|n| !crate::whitespace_or_comment(*n)) {
            let kind = cell.attribute("t").unwrap_or("n");
            let mut values = cell
                .children()
                .filter(|n| !crate::whitespace_or_comment(*n));
            if cell.tag_name().name() != "c"
                || cell
                    .attribute("s")
                    .is_some_and(|s| s.parse::<usize>().is_err())
            {
                return Err(Error::WorkbookShape("invalid worksheet cell or style"));
            }
            let Some(value) = values.next() else { continue };
            if values.next().is_some()
                || value.tag_name().name() != if kind == "inlineStr" { "is" } else { "v" }
            {
                return Err(Error::WorkbookShape(
                    "expected a single literal value per worksheet cell",
                ));
            }
            if kind == "inlineStr" {
                continue;
            }
            let text = value.text().unwrap_or_default();
            let valid = match kind {
                "b" => matches!(text, "0" | "1"),
                "s" => text.parse::<usize>().is_ok(),
                "n" => {
                    text.is_empty()
                        || text
                            .parse::<f64>()
                            .is_ok_and(|n| n.is_finite() && n.abs() <= 9_007_199_254_740_991.)
                }
                "d" | "str" => true,
                _ => false,
            };
            if !valid || value.children().any(|n| !n.is_text()) {
                return Err(Error::WorkbookShape(
                    "invalid worksheet value; store identifiers as text and use ISO dates",
                ));
            }
        }
    }
    Ok(())
}

/// The cell reader reports coordinates but discards physical row boundaries.
/// Inspect the XML stream before grouping cells; relationship targets need not
/// use a conventional worksheet filename.
fn check_sheet_rows(input: &mut impl BufRead) -> Result<(), Error> {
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
                    return Err(Error::WorkbookShape(
                        "worksheet row elements must be unique and ordered",
                    ));
                }
                next_row = row;
                in_row = true;
            }
            Ok(Event::Start(node)) if in_sheet && node.local_name().as_ref() == b"c" => {
                if !in_row {
                    return Err(Error::WorkbookShape("worksheet cell is outside a row"));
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
                        return Err(Error::WorkbookShape(
                            "worksheet cell coordinate does not match its physical row",
                        ));
                    }
                }
            }
            Ok(Event::End(node)) if in_sheet && node.local_name().as_ref() == b"row" => {
                if !in_row {
                    return Err(Error::WorkbookShape("unexpected worksheet row end"));
                }
                in_row = false;
                next_row += 1;
            }
            Ok(Event::End(node)) if in_sheet && node.local_name().as_ref() == b"sheetData" => {
                if in_row {
                    return Err(Error::WorkbookShape("unclosed worksheet row"));
                }
                return Ok(());
            }
            Err(error) if in_sheet || matches!(error, quick_xml::Error::Io(_)) => {
                return Err(error.into());
            }
            Ok(Event::Eof) if in_sheet => {
                return Err(Error::WorkbookShape("unclosed worksheet data"));
            }
            // Other ZIP parts, including binary resources, are not worksheets.
            Ok(Event::Eof) | Err(_) => return Ok(()),
            _ => {}
        }
    }
}

fn row_reference<'a>(node: &'a BytesStart<'_>) -> Result<Option<Attribute<'a>>, Error> {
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

fn worksheet_row(address: &[u8]) -> Result<u32, Error> {
    std::str::from_utf8(address)
        .ok()
        .filter(|text| text.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|text| text.parse().ok())
        .filter(|row| (1..=MAX_WORKSHEET_ROW).contains(row))
        .ok_or(Error::WorkbookShape("invalid worksheet row number"))
}

fn check_shared_strings(xml: &str) -> Result<(), Error> {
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
        return Err(Error::WorkbookShape("invalid shared strings root"));
    }
    // The workbook reader reserves this advertised count before reading strings.
    if root.attribute("uniqueCount").is_some_and(|count| {
        count
            .parse::<usize>()
            .map_or(true, |count| count > MAX_CELLS)
    }) {
        return Err(Error::WorkbookShape("shared string count exceeds 500,000"));
    }
    Ok(())
}
