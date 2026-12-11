use std::{
    collections::BTreeMap,
    fmt,
    io::{self, BufRead, Read},
};

use serde::{Deserialize, Deserializer, de};
use serde_json::value::RawValue;

use crate::{BatchError, Client, ItemReport, Mapping, SourceValue};

use super::{Batch, MAX_ROW_BYTES};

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
        match serde_json::from_slice::<JsonRecord>(&line) {
            Ok(JsonRecord(fields)) => {
                batch.item(
                    ordinal,
                    |name| fields.get(name).map(JsonScalar::as_source_value),
                    None,
                )?;
            }
            Err(_) => {
                batch.item(
                    ordinal,
                    |_| None,
                    Some("expected a flat JSON object with unique fields and scalar values"),
                )?;
            }
        }
    }
    Ok(batch.all_admitted())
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

struct JsonRecord(BTreeMap<String, JsonScalar>);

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
