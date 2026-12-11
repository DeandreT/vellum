use std::{
    collections::BTreeMap,
    env,
    error::Error,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Parser, Subcommand};
use serde::Serialize;
use uuid::Uuid;
use vellum_integrations::{
    Client, Mapping, ProductionInput, fetch_csv_snapshot, submit_csv, submit_json_lines,
    submit_sqlite, submit_tsv, submit_xml,
};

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
    /// Map a complete tab-delimited file and emit one JSON report per source row
    SubmitTsv {
        #[arg(long)]
        mapping: PathBuf,
        input: PathBuf,
    },
    /// Map the flat record elements of a complete UTF-8 XML document
    SubmitXml {
        #[arg(long)]
        mapping: PathBuf,
        input: PathBuf,
    },
    /// Map one JSON object per line from a file or standard input (-)
    SubmitJsonLines {
        #[arg(long)]
        mapping: PathBuf,
        input: PathBuf,
    },
    /// Submit a read-only SQLite query, binding source keys as text
    SubmitSqlite {
        #[arg(long)]
        mapping: PathBuf,
        #[arg(long)]
        query: PathBuf,
        #[arg(long = "param", value_parser = parse_parameter, value_name = "NAME=VALUE")]
        parameters: Vec<(String, String)>,
        database: PathBuf,
    },
    /// Download an HTTP CSV export, retain it, and submit its records
    SubmitHttp {
        #[arg(long)]
        mapping: PathBuf,
        #[arg(long)]
        snapshot: PathBuf,
        #[arg(env = "VELLUM_SOURCE_URL", hide_env_values = true)]
        source: String,
    },
    /// Admit one complete typed production batch from a JSON manifest
    SubmitProduction { manifest: PathBuf },
    /// Read committed instances in source record, serial and copy order
    Instances {
        #[arg(long)]
        tenant: Uuid,
        job_id: Uuid,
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
    let report = |report| write_json_line(&mut output, &report);
    let admitted = match options.command {
        Command::SubmitCsv { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_csv(&client, &mapping, open_input(&input)?, report)?
        }
        Command::SubmitTsv { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_tsv(&client, &mapping, open_input(&input)?, report)?
        }
        Command::SubmitXml { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_xml(&client, &mapping, open_input(&input)?, report)?
        }
        Command::SubmitJsonLines { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_json_lines(&client, &mapping, open_input(&input)?, report)?
        }
        Command::SubmitSqlite {
            mapping,
            query,
            parameters,
            database,
        } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            let mut sql = String::new();
            File::open(query)?
                .take(64 * 1024 + 1)
                .read_to_string(&mut sql)?;
            if sql.len() > 64 * 1024 {
                return Err("SQLite query file exceeds 64 KiB".into());
            }
            let mut values = BTreeMap::new();
            for (name, value) in parameters {
                if values.insert(name, value).is_some() {
                    return Err("duplicate named SQLite query parameter".into());
                }
            }
            submit_sqlite(&client, &mapping, &database, &sql, &values, report)?
        }
        Command::SubmitHttp {
            mapping,
            snapshot,
            source,
        } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            let source_token = match env::var("VELLUM_SOURCE_TOKEN") {
                Ok(token) => Some(token),
                Err(env::VarError::NotPresent) => None,
                Err(error) => return Err(error.into()),
            };
            let input = fetch_csv_snapshot(&source, source_token.as_deref(), &snapshot)?;
            submit_csv(&client, &mapping, input, report)?
        }
        Command::SubmitProduction { manifest } => {
            let input = ProductionInput::from_reader(open_input(&manifest)?)?;
            let key = input.idempotency_key()?;
            let receipt = client.submit_production(input.tenant_id, key, &input.job)?;
            write_json_line(&mut output, &receipt)?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::Instances { tenant, job_id } => {
            for instance in client.instances(tenant, job_id)? {
                write_json_line(&mut output, &instance)?;
            }
            return Ok(ExitCode::SUCCESS);
        }
        Command::Status { tenant, job_id } => {
            write_json_line(&mut output, &client.status(tenant, job_id)?)?;
            return Ok(ExitCode::SUCCESS);
        }
    };
    Ok(if admitted {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

fn open_input(path: &Path) -> io::Result<Box<dyn Read>> {
    if path.as_os_str() == "-" {
        Ok(Box::new(io::stdin()))
    } else {
        Ok(Box::new(File::open(path)?))
    }
}

fn parse_parameter(arg: &str) -> Result<(String, String), &'static str> {
    let (name, value) = arg.split_once('=').ok_or("expected NAME=VALUE")?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err("parameter names must use ASCII letters, digits or underscores");
    }
    Ok((name.to_owned(), value.to_owned()))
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
