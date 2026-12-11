//! Map production source records to the documented Vellum jobs HTTP API.

mod client;
mod http_csv;
mod jetstream;
mod mapping;
mod snapshot;
mod source;

pub use client::{Client, ClientError, JobState, JobStatus, Submission, SubmitJob};
pub use http_csv::{HttpSourceError, fetch_csv_snapshot};
pub use jetstream::{EventReport, JetStreamInput, submit_jetstream_one};
pub use mapping::{Mapping, MappingError, PreparedJob, RecordError, SourceValue};
pub use snapshot::{SnapshotError, fetch_sftp_snapshot, retain_file_snapshot};
pub use source::{
    BatchError, ItemReport, Outcome, submit_csv, submit_json, submit_json_event, submit_json_lines,
    submit_sqlite, submit_tsv, submit_xlsx, submit_xml,
};
