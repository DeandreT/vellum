use std::{
    collections::BTreeMap,
    fmt,
    io::{self, BufRead, Read},
};

use serde::{Deserialize, Deserializer, de};
use serde_json::Value;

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
                    |name| fields.get(name).and_then(source_value),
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

fn source_value(value: &Value) -> Option<SourceValue<'_>> {
    match value {
        Value::String(value) => Some(SourceValue::Text(value)),
        Value::Number(value) if value.is_i64() => value.as_i64().map(SourceValue::Integer),
        Value::Number(value) if value.is_f64() => value.as_f64().map(SourceValue::Decimal),
        Value::Bool(value) => Some(SourceValue::Boolean(*value)),
        _ => None,
    }
}

struct JsonRecord(BTreeMap<String, Value>);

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
                while let Some((key, value)) = map.next_entry::<String, Value>()? {
                    if source_value(&value).is_none() {
                        return Err(de::Error::custom("unsupported source field value"));
                    }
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
