//! Synchronous offline review. Read exactly the API body, not a path-bearing
//! substitute for `source`; a stored version requires the authorized API.

use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Args, Subcommand};
use label_review::{
    InspectStatus, MAX_REQUEST_BYTES, PreviewResponse, ReviewError, Verdict, inspect_label,
    preview_label, verify_label,
};
use serde::{Serialize, de::DeserializeOwned};

use crate::{Result, save};

#[derive(Args)]
pub(crate) struct Label {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Report the design, input bindings, fragments and import diagnostics.
    Inspect {
        /// InspectLabel JSON request file, or - for standard input.
        request: PathBuf,
    },
    /// Render one design PNG and report evidence and the requested target receipt.
    Preview {
        /// PreviewLabel JSON request file, or - for standard input.
        request: PathBuf,
        /// Also write the verified design PNG to a fresh path on success.
        #[arg(long, value_name = "PATH")]
        png: Option<PathBuf>,
    },
    /// Run a verification suite. Only an aggregate pass exits successfully.
    Verify {
        /// VerifyLabel JSON request file, or - for standard input.
        request: PathBuf,
    },
}

impl Label {
    pub(crate) fn run(self) -> Result<ExitCode> {
        match self.command {
            Command::Inspect { request } => {
                let report = inspect_label(&read(&request)?)?;
                emit(&report, report.status == InspectStatus::Ready)
            }
            Command::Preview { request, png } => {
                let report = preview_label(&read(&request)?)?;
                if let (Some(path), PreviewResponse::Rendered { preview, .. }) = (png, &report) {
                    save(&path, &preview.decode()?)?;
                }
                emit(&report, matches!(report, PreviewResponse::Rendered { .. }))
            }
            Command::Verify { request } => {
                let report = verify_label(&read(&request)?)?;
                emit(&report, report.verdict == Verdict::Pass)
            }
        }
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let input: Box<dyn Read> = if path == Path::new("-") {
        Box::new(io::stdin().lock())
    } else {
        Box::new(File::open(path)?)
    };
    let mut bytes = Vec::new();
    input
        .take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(ReviewError::LimitExceeded("request_bytes").into());
    }
    // Never echo parser messages, which can contain a field value or row key.
    serde_json::from_slice(&bytes).map_err(|_| ReviewError::InvalidRequest("/").into())
}

fn emit(report: &impl Serialize, success: bool) -> Result<ExitCode> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, report)?;
    writeln!(out)?;
    Ok(if success {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}
