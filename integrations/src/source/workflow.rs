use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use uuid::Uuid;

use crate::{BatchError, Client, Mapping, Outcome, PreparedJob, SourceValue};

use super::{
    MAX_ROW_BYTES,
    json::{JsonRecord, JsonRecords, read_document},
    submit,
};

/// A prepared immutable workflow. Proof and admission use the same typed data and keys.
pub struct Workflow {
    tenant_id: Uuid,
    source_id: Uuid,
    items: Vec<Item>,
}

#[derive(Serialize)]
pub struct WorkflowReport<'a, T> {
    pub row: u64,
    pub tenant_id: Uuid,
    pub source_id: Uuid,
    pub route: Option<&'a str>,
    pub item_id: Option<&'a str>,
    pub idempotency_key: Option<Uuid>,
    pub destination: Option<WorkflowRoute<'a>>,
    #[serde(flatten)]
    pub outcome: T,
}

#[derive(Serialize)]
pub struct WorkflowRoute<'a> {
    pub revision_id: Uuid,
    pub site_id: Uuid,
    pub printer_id: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WorkflowProof<'a> {
    Prepared { data: &'a ir::Record },
    InvalidRecord { error: &'a str },
}

struct Item {
    route: Option<String>,
    item_id: Option<String>,
    job: Result<PreparedJob, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest<'a> {
    #[serde(borrow)]
    routes: Vec<RouteInput<'a>>,
    #[serde(borrow)]
    items: &'a RawValue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteInput<'a> {
    name: String,
    #[serde(borrow)]
    mapping: &'a RawValue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemInput {
    route: String,
    record: JsonRecord,
}

impl Workflow {
    /// Parse a complete UTF-8 workflow with configured routes and ordered raw items.
    pub fn from_reader(input: impl Read) -> Result<Self, BatchError> {
        let document = read_document(input)?;
        let manifest: Manifest<'_> = serde_json::from_str(&document)?;
        let JsonRecords(raw_items) = serde_json::from_str(manifest.items.get())?;
        if !(1..=32).contains(&manifest.routes.len()) {
            return Err(BatchError::Workflow("expected 1 to 32 routes"));
        }
        if raw_items.len() > 10_000 {
            return Err(BatchError::Workflow("workflow exceeds 10,000 items"));
        }
        let mut routes = BTreeMap::new();
        for route in manifest.routes {
            if !route_name(&route.name) {
                return Err(BatchError::Workflow("invalid route name"));
            }
            let mapping = Mapping::from_reader(route.mapping.get().as_bytes())?;
            if routes.insert(route.name, mapping).is_some() {
                return Err(BatchError::Workflow("duplicate route name"));
            }
        }
        let first = routes
            .values()
            .next()
            .ok_or(BatchError::Workflow("expected a route"))?;
        let tenant_id = first.tenant();
        let source_id = first.source();
        let key_column = first.item_key_column();
        if routes.values().any(|mapping| {
            mapping.tenant() != tenant_id
                || mapping.source() != source_id
                || mapping.item_key_column() != key_column
        }) {
            return Err(BatchError::Workflow(
                "routes must share the tenant, source identity and item key column",
            ));
        }
        let items = raw_items
            .into_iter()
            .map(|item| Item::prepare(item, &routes))
            .collect();
        Ok(Self {
            tenant_id,
            source_id,
            items,
        })
    }

    /// Emit exact typed records for local proof/export, without opening a service connection.
    pub fn proof(
        &self,
        mut report: impl FnMut(WorkflowReport<'_, WorkflowProof<'_>>) -> io::Result<()>,
    ) -> Result<bool, BatchError> {
        let mut valid = true;
        for (index, item) in self.items.iter().enumerate() {
            let outcome = match &item.job {
                Ok(job) => WorkflowProof::Prepared {
                    data: &job.request.data,
                },
                Err(error) => {
                    valid = false;
                    WorkflowProof::InvalidRecord { error }
                }
            };
            report(self.report(index, item, outcome)).map_err(BatchError::Report)?;
        }
        Ok(valid)
    }

    /// Submit through the normal jobs client and call the callback once per item in input order.
    pub fn submit(
        &self,
        client: &Client,
        mut report: impl FnMut(WorkflowReport<'_, Outcome>) -> io::Result<()>,
    ) -> Result<bool, BatchError> {
        let mut admitted = true;
        for (index, item) in self.items.iter().enumerate() {
            let outcome = match &item.job {
                Ok(job) => submit(client, self.tenant_id, job),
                Err(error) => Outcome::InvalidRecord {
                    error: error.clone(),
                },
            };
            admitted &= matches!(outcome, Outcome::Submitted { .. });
            report(self.report(index, item, outcome)).map_err(BatchError::Report)?;
        }
        Ok(admitted)
    }

    /// Sync ordered outcomes to a new file before returning it for forwarding.
    /// The returned file is positioned at the start. A failed downstream reader
    /// cannot interrupt admission or remove already recorded outcomes.
    pub fn submit_to_receipts(
        &self,
        client: &Client,
        path: &Path,
    ) -> Result<(bool, File), BatchError> {
        let mut receipts = create_receipts(path).map_err(BatchError::Report)?;
        let admitted = self.submit(client, |item| {
            serde_json::to_writer(&mut receipts, &item)?;
            receipts.write_all(b"\n")?;
            receipts.sync_data()
        })?;
        receipts.rewind().map_err(BatchError::Report)?;
        Ok((admitted, receipts))
    }

    fn report<'a, T>(&self, index: usize, item: &'a Item, outcome: T) -> WorkflowReport<'a, T> {
        let job = item.job.as_ref().ok();
        WorkflowReport {
            row: index as u64 + 1,
            tenant_id: self.tenant_id,
            source_id: self.source_id,
            route: item.route.as_deref(),
            item_id: item.item_id.as_deref(),
            idempotency_key: job.map(|job| job.key),
            destination: job.map(|job| WorkflowRoute {
                revision_id: job.request.revision_id,
                site_id: job.request.site_id,
                printer_id: &job.request.printer_id,
            }),
            outcome,
        }
    }
}

impl Item {
    fn prepare(item: &RawValue, routes: &BTreeMap<String, Mapping>) -> Self {
        let invalid = |message: &str| Self {
            route: None,
            item_id: None,
            job: Err(message.into()),
        };
        if item.get().len() > MAX_ROW_BYTES {
            return invalid("workflow item exceeds 64 KiB");
        }
        let Ok(input) = serde_json::from_str::<ItemInput>(item.get()) else {
            return invalid("expected a route and flat record with unique scalar fields");
        };
        if !route_name(&input.route) {
            return invalid("invalid route name");
        }
        let Some(mapping) = routes.get(&input.route) else {
            return Self {
                route: Some(input.route),
                ..invalid("route is not configured")
            };
        };
        let item_id = input
            .record
            .get(mapping.item_key_column())
            .and_then(SourceValue::text)
            .filter(|id| mapping.key(id).is_ok())
            .map(str::to_owned);
        let job = mapping
            .prepare_typed(|name| input.record.get(name))
            .map_err(|error| error.to_string());
        Self {
            route: Some(input.route),
            item_id,
            job,
        }
    }
}

fn route_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn create_receipts(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(parent)?.sync_all()?;
    }
    Ok(file)
}
