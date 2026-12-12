use std::{fs, io, path::PathBuf};

use clap::Args;
use ir::Sha256Digest;
use serde_json::json;

use crate::{Result, read, stdout};

#[derive(Args)]
pub(super) struct CounterHandoff {
    /// Local evidence file for the authorized observation of the live counter.
    evidence: PathBuf,
    /// Exact source counter key, not a path to the evidence file.
    #[arg(long)]
    source_name: String,
    /// Verified next unissued value, including all leading zeroes.
    #[arg(long)]
    verified_next: String,
}

impl CounterHandoff {
    pub(super) fn run(self) -> Result<()> {
        if self.source_name.trim().is_empty()
            || self.source_name.chars().count() > 200
            || self.source_name.chars().any(char::is_control)
        {
            return Err(io::Error::other(
                "source name must contain 1–200 characters, not all whitespace, with no control characters",
            ).into());
        }
        if !(1..=12).contains(&self.verified_next.len())
            || !self.verified_next.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(io::Error::other(
                "verified next value must contain 1–12 ASCII decimal digits",
            )
            .into());
        }
        if !fs::metadata(&self.evidence)?.is_file() {
            return Err(io::Error::other("counter evidence must be a regular file").into());
        }
        let evidence = read(&self.evidence)?;
        if evidence.is_empty() {
            return Err(io::Error::other("counter evidence must not be empty").into());
        }
        stdout(&json!({
            "source_name": self.source_name,
            "source_sha256": Sha256Digest::of(&evidence),
            "verified_next": self.verified_next,
        }))
    }
}
