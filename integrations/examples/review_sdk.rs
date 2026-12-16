//! Send exactly one portable JSON request on stdin through the authenticated API.
//! Keep delegated credentials at the gateway, outside the document and any logs.

use std::{
    env,
    error::Error,
    io::{self, Read, Write},
    process::ExitCode,
};

use clap::{Parser, ValueEnum};
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;
use vellum_integrations::{
    Client,
    review::{InspectStatus, MAX_REQUEST_BYTES, PreviewResponse, Verdict},
};

#[derive(Parser)]
struct Args {
    #[arg(long)]
    tenant: Uuid,
    #[arg(value_enum)]
    operation: Operation,
}

#[derive(Clone, Copy, ValueEnum)]
enum Operation {
    Inspect,
    Preview,
    Verify,
}

fn request<T: DeserializeOwned>() -> Result<T, Box<dyn Error>> {
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err("request exceeds 2 MiB".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid review JSON".into())
}

fn report(value: &impl Serialize, success: bool) -> Result<ExitCode, Box<dyn Error>> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, value)?;
    writeln!(out)?;
    Ok(if success {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

fn main() -> Result<ExitCode, Box<dyn Error>> {
    let Args { tenant, operation } = Args::parse();
    let client = Client::new(
        &env::var("VELLUM_URL").map_err(|_| "expected VELLUM_URL")?,
        &env::var("VELLUM_TOKEN").map_err(|_| "expected VELLUM_TOKEN")?,
    )?;
    match operation {
        Operation::Inspect => {
            let response = client.inspect_label(tenant, &request()?)?;
            report(&response, response.status == InspectStatus::Ready)
        }
        Operation::Preview => {
            let response = client.preview_label(tenant, &request()?)?;
            report(
                &response,
                matches!(response, PreviewResponse::Rendered { .. }),
            )
        }
        Operation::Verify => {
            let response = client.verify_label(tenant, &request()?)?;
            report(&response, response.verdict == Verdict::Pass)
        }
    }
}
