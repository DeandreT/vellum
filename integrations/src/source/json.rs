use std::{
    collections::BTreeMap,
    fmt,
    io::{self, BufRead, Read},
};

use serde::{Deserialize, Deserializer, de};
use serde_json::value::RawValue;

use crate::{BatchError, Client, ItemReport, Mapping, SourceValue};

use super::{Batch, MAX_ROW_BYTES};

const MAX_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;
const MAX_DOCUMENT_RECORDS: usize = 100_000;

/// Submit one JSON object from one event delivery, including pretty-printed objects.
pub fn submit_json_event(
    client: &Client,
    mapping: &Mapping,
    input: impl Read,
    report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
    let mut bytes = Vec::new();
    input
        .take((MAX_ROW_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let mut batch = Batch::new(client, mapping, report);
    if bytes.len() > MAX_ROW_BYTES {
        batch.item(1, |_| None, Some("JSON event exceeds 64 KiB"))?;
    } else {
        submit_item(&mut batch, 1, &bytes)?;
    }
    Ok(batch.all_admitted())
}

/// Submit a complete UTF-8 JSON array, preserving item order. A document
/// syntax or framing error prevents all submissions, including earlier items.
pub fn submit_json(
    client: &Client,
    mapping: &Mapping,
    input: impl Read,
    report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
    let text = read_document(input)?;
    // Keep raw slices so a valid JSON number outside the mapped numeric
    // range is a row error, without rounding it or rejecting the document.
    let JsonRecords(records) = serde_json::from_str(&text)?;
    let mut batch = Batch::new(client, mapping, report);
    for (index, record) in records.into_iter().enumerate() {
        let ordinal = index as u64 + 1;
        if record.get().len() > MAX_ROW_BYTES {
            batch.item(ordinal, |_| None, Some("JSON item exceeds 64 KiB"))?;
        } else {
            submit_item(&mut batch, ordinal, record.get().as_bytes())?;
        }
    }
    Ok(batch.all_admitted())
}

pub(super) fn read_document(input: impl Read) -> Result<String, BatchError> {
    let mut text = String::new();
    input
        .take((MAX_DOCUMENT_BYTES + 1) as u64)
        .read_to_string(&mut text)?;
    if text.len() > MAX_DOCUMENT_BYTES {
        return Err(BatchError::JsonShape("document exceeds 16 MiB"));
    }
    Ok(text)
}

/// Submit a file or stream containing one JSON object per line.
pub fn submit_json_lines(
    client: &Client,
    mapping: &Mapping,
    input: impl Read,
    report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
    let mut input = io::BufReader::new(input);
    let mut batch = Batch::new(client, mapping, report);
    let mut line = Vec::new();
    let mut ordinal = 0;
    loop {
        line.clear();
        input
            .by_ref()
            .take((MAX_ROW_BYTES + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if line.is_empty() {
            break;
        }
        ordinal += 1;
        if line.len() > MAX_ROW_BYTES {
            if !line.ends_with(b"\n") {
                input.skip_until(b'\n')?;
            }
            batch.item(ordinal, |_| None, Some("JSON line exceeds 64 KiB"))?;
            continue;
        }
        submit_item(&mut batch, ordinal, &line)?;
    }
    Ok(batch.all_admitted())
}

fn submit_item(
    batch: &mut Batch<'_, impl FnMut(ItemReport) -> io::Result<()>>,
    ordinal: u64,
    item: &[u8],
) -> Result<(), BatchError> {
    match serde_json::from_slice::<JsonRecord>(item) {
        Ok(record) => batch.item(ordinal, |name| record.get(name), None),
        Err(_) => batch.item(
            ordinal,
            |_| None,
            Some("expected a flat JSON object with unique fields and scalar values"),
        ),
    }
}

pub(super) struct JsonRecords<'a>(pub(super) Vec<&'a RawValue>);

impl<'de> Deserialize<'de> for JsonRecords<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> de::Visitor<'de> for Visitor {
            type Value = JsonRecords<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an array of JSON records")
            }

            fn visit_seq<A: de::SeqAccess<'de>>(
                self,
                mut array: A,
            ) -> Result<Self::Value, A::Error> {
                let mut records = Vec::new();
                while let Some(item) = array.next_element::<&RawValue>()? {
                    if records.len() == MAX_DOCUMENT_RECORDS {
                        return Err(de::Error::custom("JSON array exceeds 100,000 items"));
                    }
                    records.push(item);
                }
                Ok(JsonRecords(records))
            }
        }

        deserializer.deserialize_seq(Visitor)
    }
}

enum JsonScalar {
    Text(String),
    Integer(i64),
    Decimal(f64),
    Boolean(bool),
}

impl JsonScalar {
    fn parse(raw: &RawValue) -> Option<Self> {
        let text = raw.get();
        match text.as_bytes().first().copied()? {
            b'"' => serde_json::from_str(text).ok().map(Self::Text),
            b't' | b'f' => serde_json::from_str(text).ok().map(Self::Boolean),
            b'-' | b'0'..=b'9' if text.contains(['.', 'e', 'E']) => {
                let value = text.parse::<f64>().ok()?;
                value.is_finite().then_some(Self::Decimal(value))
            }
            // Read integer tokens directly: a JSON number deserializer can
            // otherwise fall back to a rounded float outside the i64 range.
            b'-' | b'0'..=b'9' => text.parse().ok().map(Self::Integer),
            _ => None,
        }
    }

    fn as_source_value(&self) -> SourceValue<'_> {
        match self {
            Self::Text(value) => SourceValue::Text(value),
            Self::Integer(value) => SourceValue::Integer(*value),
            Self::Decimal(value) => SourceValue::Decimal(*value),
            Self::Boolean(value) => SourceValue::Boolean(*value),
        }
    }
}

pub(super) struct JsonRecord(BTreeMap<String, JsonScalar>);

impl JsonRecord {
    pub(super) fn get(&self, name: &str) -> Option<SourceValue<'_>> {
        self.0.get(name).map(JsonScalar::as_source_value)
    }
}

impl<'de> Deserialize<'de> for JsonRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> de::Visitor<'de> for Visitor {
            type Value = JsonRecord;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a flat JSON object with unique fields and scalar values")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<JsonRecord, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some((key, raw)) = map.next_entry::<String, &RawValue>()? {
                    let value = JsonScalar::parse(raw)
                        .ok_or_else(|| de::Error::custom("unsupported source field value"))?;
                    if fields.insert(key, value).is_some() {
                        return Err(de::Error::custom("duplicate source field"));
                    }
                }
                Ok(JsonRecord(fields))
            }
        }

        deserializer.deserialize_map(Visitor)
    }
}
