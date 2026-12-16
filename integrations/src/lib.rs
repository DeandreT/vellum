//! Inspect, preview and verify label designs, or submit mapped production records.
//! The review client shares the API's typed JSON contract without the render engine.

pub use label_review::contract as review;

mod client;
mod http_csv;
mod jetstream;
mod mapping;
mod production;
mod snapshot;
mod soap;
mod source;

pub use client::{
    Client, ClientError, JobState, JobStatus, ReviewClientError, Submission, SubmitJob,
};
pub use http_csv::{HttpSourceError, fetch_csv_snapshot};
pub use jetstream::{EventReport, JetStreamInput, submit_jetstream_one};
pub use mapping::{Mapping, MappingError, PreparedJob, RecordError, SourceValue};
pub use production::{
    InstanceReceipt, Production, ProductionError, ProductionInput, ProductionJob, ProductionRecord,
    Publication,
};
pub use snapshot::{SnapshotError, fetch_sftp_snapshot, retain_file_snapshot};
pub use soap::{SoapSourceError, fetch_soap_snapshot};
pub use source::{
    BatchError, ItemReport, Outcome, ReadCommand, SoapResponse, SoapVersion, Workflow,
    WorkflowProof, WorkflowReport, WorkflowRoute, submit_csv, submit_json, submit_json_event,
    submit_json_lines, submit_odbc, submit_oledb, submit_soap_xml, submit_sqlite, submit_tsv,
    submit_xlsx, submit_xml,
};
pub use source::{MesError, MesMqtt, MesReceipt, replay_mes_event, submit_mes_mqtt};
