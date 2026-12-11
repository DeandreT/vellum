//! Map production source records to the documented Vellum jobs HTTP API.

mod client;
mod mapping;
mod source;

pub use client::{Client, ClientError, JobState, JobStatus, Submission, SubmitJob};
pub use mapping::{Mapping, MappingError, PreparedJob, RecordError};
pub use source::{BatchError, ItemReport, Outcome, submit_csv};
