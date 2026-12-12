//! Map production source records to the documented Vellum jobs HTTP API.

mod client;
mod http_csv;
mod mapping;
mod production;
mod snapshot;
mod source;

pub use client::{Client, ClientError, JobState, JobStatus, Submission, SubmitJob};
pub use http_csv::{HttpSourceError, fetch_csv_snapshot};
pub use mapping::{Mapping, MappingError, PreparedJob, RecordError, SourceValue};
pub use production::{
    InstanceReceipt, Production, ProductionError, ProductionInput, ProductionJob, ProductionRecord,
    Publication,
};
pub use snapshot::{SnapshotError, fetch_sftp_snapshot, retain_file_snapshot};
pub use source::{
    BatchError, ItemReport, Outcome, ReadCommand, submit_csv, submit_json, submit_json_lines,
    submit_odbc, submit_oledb, submit_sqlite, submit_tsv, submit_xlsx, submit_xml,
};
