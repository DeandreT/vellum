use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
};

use ir::{Record, Value, ValueType};
use serde::Deserialize;
use thiserror::Error;
use uuid::Uuid;

use crate::SubmitJob;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    schema_version: u16,
    mapping_version: u32,
    source_id: Uuid,
    tenant_id: Uuid,
    site_id: Uuid,
    printer_id: String,
    revision_id: Uuid,
    item_key_column: String,
    copies_column: String,
    fields: BTreeMap<String, Field>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    column: String,
    kind: ValueType,
}

#[derive(Debug, Error)]
pub enum MappingError {
    #[error("invalid mapping JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("expected mapping schema_version 1 and a positive mapping_version")]
    Version,
    #[error("mapping must specify a non-nil source, tenant, site and revision, and a printer")]
    Route,
    #[error("mapping has an empty field or column name")]
    Field,
    #[error("CSV has no column named {0}")]
    MissingColumn(String),
    #[error("CSV column {0} occurs more than once")]
    DuplicateColumn(String),
}

#[derive(Debug, Error)]
pub enum RecordError {
    #[error(
        "item identifier must be nonempty text of at most 256 bytes, with no surrounding whitespace or control characters"
    )]
    ItemKey,
    #[error("column {0} needs a positive integer label count")]
    Copies(String),
    #[error("this jobs API accepts exactly one label per item; requested {0}")]
    UnsupportedCopies(u32),
    #[error("column {0} needs a value of type {1:?}")]
    Field(String, ValueType),
}

#[derive(Clone, Debug)]
pub struct PreparedJob {
    pub key: Uuid,
    pub request: SubmitJob,
}

impl Mapping {
    pub fn from_reader(reader: impl Read) -> Result<Self, MappingError> {
        let mapping: Self = serde_json::from_reader(reader)?;
        mapping.validate()?;
        Ok(mapping)
    }

    pub fn version(&self) -> u32 {
        self.mapping_version
    }

    pub fn source(&self) -> Uuid {
        self.source_id
    }

    pub fn tenant(&self) -> Uuid {
        self.tenant_id
    }

    pub fn item_key_column(&self) -> &str {
        &self.item_key_column
    }

    pub fn copies_column(&self) -> &str {
        &self.copies_column
    }

    pub fn key(&self, item: &str) -> Result<Uuid, RecordError> {
        if item.is_empty()
            || item.len() > 256
            || item.trim() != item
            || item.chars().any(char::is_control)
        {
            return Err(RecordError::ItemKey);
        }
        // The same source event keeps its key through retries and mapping rollback.
        // A changed mapped payload must conflict at the service, not create another job.
        Ok(Uuid::new_v5(&self.source_id, item.as_bytes()))
    }

    pub fn copies(&self, raw: &str) -> Result<u32, RecordError> {
        raw.parse::<u32>()
            .ok()
            .filter(|copies| *copies > 0)
            .ok_or_else(|| RecordError::Copies(self.copies_column.clone()))
    }

    pub fn prepare<'a>(
        &self,
        value: impl Fn(&str) -> Option<&'a str>,
    ) -> Result<PreparedJob, RecordError> {
        let key = self.key(value(self.item_key_column()).unwrap_or_default())?;
        let copies = self.copies(value(self.copies_column()).unwrap_or_default())?;
        if copies != 1 {
            return Err(RecordError::UnsupportedCopies(copies));
        }
        let data = self
            .fields
            .iter()
            .map(|(name, field)| {
                value(&field.column)
                    .and_then(|raw| typed_value(raw, field.kind))
                    .map(|typed| (name.clone(), typed))
                    .ok_or_else(|| RecordError::Field(field.column.clone(), field.kind))
            })
            .collect::<Result<Record, _>>()?;
        Ok(PreparedJob {
            key,
            request: SubmitJob {
                revision_id: self.revision_id,
                site_id: self.site_id,
                printer_id: self.printer_id.clone(),
                data,
            },
        })
    }

    pub(crate) fn check_columns<'a>(
        &self,
        columns: impl Iterator<Item = &'a str>,
    ) -> Result<(), MappingError> {
        let mut seen = BTreeSet::new();
        for name in columns {
            if !seen.insert(name) {
                return Err(MappingError::DuplicateColumn(name.to_owned()));
            }
        }
        for column in self.columns() {
            if !seen.contains(column) {
                return Err(MappingError::MissingColumn(column.to_owned()));
            }
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), MappingError> {
        if self.schema_version != 1 || self.mapping_version == 0 {
            return Err(MappingError::Version);
        }
        if [
            self.source_id,
            self.tenant_id,
            self.site_id,
            self.revision_id,
        ]
        .iter()
        .any(Uuid::is_nil)
            || self.printer_id.trim().is_empty()
        {
            return Err(MappingError::Route);
        }
        if self.fields.keys().any(|name| name.trim().is_empty())
            || self.columns().any(|name| name.trim().is_empty())
        {
            return Err(MappingError::Field);
        }
        Ok(())
    }

    fn columns(&self) -> impl Iterator<Item = &str> {
        [self.item_key_column(), self.copies_column()]
            .into_iter()
            .chain(self.fields.values().map(|field| field.column.as_str()))
    }
}

fn typed_value(raw: &str, kind: ValueType) -> Option<Value> {
    if raw.is_empty() {
        return None;
    }
    let value = match kind {
        ValueType::Text => Value::Text(raw.to_owned()),
        ValueType::Integer => Value::Integer(raw.parse().ok()?),
        ValueType::Decimal => Value::Decimal(raw.parse().ok()?),
        ValueType::Boolean => Value::Boolean(raw.parse().ok()?),
        ValueType::Date => Value::Date(raw.to_owned()),
    };
    value.valid().then_some(value)
}
