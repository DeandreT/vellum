use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::{self, Read},
    num::NonZeroU32,
};

use ir::{Record, Sha256Digest};
use serde::{Deserialize, Deserializer, Serialize, de};
use thiserror::Error;
use uuid::Uuid;

const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_REQUEST_BYTES: usize = 2 * 1024 * 1024;
const MAX_RECORDS: usize = 500;
const MAX_INSTANCES: u64 = 2_000;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionJob {
    pub revision_id: Uuid,
    pub site_id: Uuid,
    pub printer_id: String,
    pub production: Production,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Production {
    pub counter_id: Uuid,
    pub publication: Publication,
    #[serde(
        default,
        deserialize_with = "quantity",
        skip_serializing_if = "Option::is_none"
    )]
    pub copies_per_serial: Option<NonZeroU32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_sequence: Option<i64>,
    pub records: Vec<ProductionRecord>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Publication {
    pub label_id: Uuid,
    pub package_sha256: Sha256Digest,
    pub revision_number: i64,
    pub activation: i64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionRecord {
    pub record_id: String,
    #[serde(
        default,
        deserialize_with = "quantity",
        skip_serializing_if = "Option::is_none"
    )]
    pub serial_count: Option<NonZeroU32>,
    #[serde(deserialize_with = "unique_bindings")]
    pub data: Record,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct InstanceReceipt {
    pub instance_id: Uuid,
    pub record_id: String,
    pub serial: String,
    pub copy_number: NonZeroU32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionInput {
    pub source_id: Uuid,
    pub batch_id: String,
    pub tenant_id: Uuid,
    pub job: ProductionJob,
}

#[derive(Debug, Error)]
pub enum ProductionError {
    #[error("could not read production input: {0}")]
    Read(#[from] io::Error),
    #[error("production input exceeds 16 MiB")]
    Size,
    #[error("serialized production request exceeds 2 MiB")]
    RequestSize,
    #[error("printer_id requires 1 to 64 ASCII letters, digits, dots, underscores or hyphens")]
    Printer,
    #[error("invalid production JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("production input needs a source UUID, tenant UUID and nonempty stable batch ID")]
    BatchId,
    #[error("production publication requires a label UUID and positive revision and activation")]
    Publication,
    #[error("production queue_sequence must be positive and below i64::MAX")]
    QueueSequence,
    #[error("production job requires between 1 and 500 records")]
    RecordCount,
    #[error(
        "production row {0} requires a unique nonblank record_id of at most 200 characters without controls"
    )]
    RecordId(usize),
    #[error("production row {0} contains an invalid typed binding")]
    Binding(usize),
    #[error("production row {0} exceeds the limit of 2,000 instances per job")]
    InstanceCount(usize),
}

impl ProductionInput {
    pub fn from_reader(input: impl Read) -> Result<Self, ProductionError> {
        let mut bytes = Vec::new();
        input
            .take((MAX_MANIFEST_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(ProductionError::Size);
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub fn idempotency_key(&self) -> Result<Uuid, ProductionError> {
        if self.source_id.is_nil() || self.tenant_id.is_nil() || self.batch_id.trim().is_empty() {
            return Err(ProductionError::BatchId);
        }
        let namespace = Uuid::new_v5(&self.source_id, b"vellum/production-batch");
        Ok(Uuid::new_v5(&namespace, self.batch_id.as_bytes()))
    }
}

impl ProductionJob {
    pub(crate) fn validate(&self) -> Result<(), ProductionError> {
        let production = &self.production;
        if !(1..=64).contains(&self.printer_id.len())
            || !self
                .printer_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(ProductionError::Printer);
        }
        if production.publication.label_id.is_nil()
            || production.publication.revision_number <= 0
            || production.publication.activation <= 0
        {
            return Err(ProductionError::Publication);
        }
        if production
            .queue_sequence
            .is_some_and(|sequence| !(1..i64::MAX).contains(&sequence))
        {
            return Err(ProductionError::QueueSequence);
        }
        if !(1..=MAX_RECORDS).contains(&production.records.len()) {
            return Err(ProductionError::RecordCount);
        }
        let mut ids = BTreeSet::new();
        let copies = u64::from(production.copies_per_serial.map_or(1, NonZeroU32::get));
        let mut remaining_instances = MAX_INSTANCES;
        for (index, record) in production.records.iter().enumerate() {
            let id = &record.record_id;
            if id.trim().is_empty()
                || id.chars().any(char::is_control)
                || id.chars().count() > 200
                || !ids.insert(id)
            {
                return Err(ProductionError::RecordId(index + 1));
            }
            if record.data.values().any(|value| !value.valid()) {
                return Err(ProductionError::Binding(index + 1));
            }
            let serials = u64::from(record.serial_count.map_or(1, NonZeroU32::get));
            remaining_instances = remaining_instances
                .checked_sub(serials * copies)
                .ok_or(ProductionError::InstanceCount(index + 1))?;
        }
        // Match ureq's send_json encoding, not the input envelope or compact JSON.
        if serde_json::to_vec_pretty(self)?.len() > MAX_REQUEST_BYTES {
            return Err(ProductionError::RequestSize);
        }
        Ok(())
    }
}

// Only absence activates the service default. A present null is not a count.
fn quantity<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<NonZeroU32>, D::Error> {
    NonZeroU32::deserialize(deserializer).map(Some)
}

fn unique_bindings<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Record, D::Error> {
    struct Bindings;

    impl<'de> de::Visitor<'de> for Bindings {
        type Value = Record;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a typed record with unique binding names")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Record, A::Error> {
            let mut data = BTreeMap::new();
            while let Some((name, value)) = map.next_entry()? {
                if data.insert(name, value).is_some() {
                    return Err(de::Error::custom("duplicate production binding"));
                }
            }
            Ok(data)
        }
    }

    deserializer.deserialize_map(Bindings)
}
