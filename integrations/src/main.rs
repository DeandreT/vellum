use std::{
    env,
    error::Error,
    fs::File,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use clap::{Parser, Subcommand};
use serde::Serialize;
use uuid::Uuid;
use vellum_integrations::{Client, Mapping, submit_csv};

#[derive(Parser)]
#[command(about = "Submit production input through Vellum's jobs API")]
struct Options {
    #[arg(long, env = "VELLUM_URL", hide_env_values = true)]
    url: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Map a complete CSV file and emit one JSON report per source row
    SubmitCsv {
        #[arg(long)]
        mapping: PathBuf,
        input: PathBuf,
    },
    /// Get an admitted job's state from the service
    Status {
        #[arg(long)]
        tenant: Uuid,
        job_id: Uuid,
    },
}

fn write_json_line(output: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *output, value)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn run(options: Options) -> Result<ExitCode, Box<dyn Error>> {
    let token = env::var("VELLUM_TOKEN").map_err(|_| "VELLUM_TOKEN must contain a bearer token")?;
    let client = Client::new(&options.url, &token)?;
    let mut output = io::stdout().lock();
    match options.command {
        Command::SubmitCsv { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            let admitted = submit_csv(&client, &mapping, File::open(input)?, |report| {
                write_json_line(&mut output, &report)
            })?;
            Ok(if admitted {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            })
        }
        Command::Status { tenant, job_id } => {
            write_json_line(&mut output, &client.status(tenant, job_id)?)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn main() -> ExitCode {
    match run(Options::parse()) {
        Ok(exit) => exit,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
