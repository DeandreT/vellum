use std::{
    collections::BTreeMap,
    env,
    error::Error,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Args, Parser, Subcommand};
use serde::Serialize;
use uuid::Uuid;
use vellum_integrations::{
    Client, Mapping, SoapResponse, SoapVersion, fetch_csv_snapshot, fetch_sftp_snapshot,
    fetch_soap_snapshot, retain_file_snapshot, submit_csv, submit_json, submit_json_lines,
    submit_soap_xml, submit_sqlite, submit_tsv, submit_xlsx, submit_xml,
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
    /// Map literal workbook cells from a named XLSX worksheet
    SubmitXlsx {
        #[arg(long)]
        mapping: PathBuf,
        #[arg(long)]
        sheet: String,
        input: PathBuf,
    },
    /// Map a complete JSON array from a file or standard input (-)
    SubmitJson {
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
    /// Retain a scheduler-selected CSV and submit its records
    SubmitFile {
        #[arg(long)]
        mapping: PathBuf,
        #[arg(long)]
        snapshot: PathBuf,
        source: PathBuf,
    },
    /// Download a host-key-pinned SFTP CSV, retain it and submit its records
    SubmitSftp {
        #[arg(long)]
        mapping: PathBuf,
        #[arg(long)]
        snapshot: PathBuf,
        #[arg(long)]
        user: String,
        #[arg(long, env = "VELLUM_SFTP_KEY", hide_env_values = true)]
        key: PathBuf,
        #[arg(long)]
        host_sha256: String,
        #[arg(env = "VELLUM_SOURCE_URL", hide_env_values = true)]
        source: String,
    },
    /// Request a SOAP export, retain the envelope and submit its records
    SubmitSoap {
        #[command(flatten)]
        response: SoapOptions,
        #[arg(long)]
        action: String,
        #[arg(long)]
        request: PathBuf,
        #[arg(long)]
        snapshot: PathBuf,
        #[arg(env = "VELLUM_SOURCE_URL", hide_env_values = true)]
        source: String,
    },
    /// Submit a retained SOAP response without repeating the export request
    SubmitSoapSnapshot {
        #[command(flatten)]
        response: SoapOptions,
        snapshot: PathBuf,
    },
    /// Get an admitted job's state from the service
    Status {
        #[arg(long)]
        tenant: Uuid,
        job_id: Uuid,
    },
}

#[derive(Args)]
struct SoapOptions {
    #[arg(long)]
    mapping: PathBuf,
    #[arg(long, default_value = "1.2", value_parser = parse_soap_version)]
    soap_version: SoapVersion,
    #[arg(long)]
    response_namespace: String,
    #[arg(long)]
    response_element: String,
}

impl SoapOptions {
    fn profile(&self) -> SoapResponse<'_> {
        SoapResponse {
            version: self.soap_version,
            namespace: &self.response_namespace,
            element: &self.response_element,
        }
    }
}

fn parse_soap_version(value: &str) -> Result<SoapVersion, &'static str> {
    match value {
        "1.1" => Ok(SoapVersion::V11),
        "1.2" => Ok(SoapVersion::V12),
        _ => Err("expected SOAP version 1.1 or 1.2"),
    }
}

fn source_token() -> Result<Option<String>, env::VarError> {
    match env::var("VELLUM_SOURCE_TOKEN") {
        Ok(token) => Ok(Some(token)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error),
    }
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
        Command::SubmitXlsx {
            mapping,
            sheet,
            input,
        } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_xlsx(&client, &mapping, open_input(&input)?, &sheet, report)?
        }
        Command::SubmitJson { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_json(&client, &mapping, open_input(&input)?, report)?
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
            let input = fetch_csv_snapshot(&source, source_token()?.as_deref(), &snapshot)?;
            submit_csv(&client, &mapping, input, report)?
        }
        Command::SubmitFile {
            mapping,
            snapshot,
            source,
        } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            let input = retain_file_snapshot(&source, &snapshot)?;
            submit_csv(&client, &mapping, input, report)?
        }
        Command::SubmitSftp {
            mapping,
            snapshot,
            user,
            key,
            host_sha256,
            source,
        } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            let input = fetch_sftp_snapshot(&source, &user, &key, &host_sha256, &snapshot)?;
            submit_csv(&client, &mapping, input, report)?
        }
        Command::SubmitSoap {
            response,
            action,
            request,
            snapshot,
            source,
        } => {
            let mapping = Mapping::from_reader(File::open(&response.mapping)?)?;
            let input = fetch_soap_snapshot(
                &source,
                source_token()?.as_deref(),
                response.soap_version,
                &action,
                File::open(request)?,
                &snapshot,
            )?;
            submit_soap_xml(&client, &mapping, input, response.profile(), report)?
        }
        Command::SubmitSoapSnapshot { response, snapshot } => {
            let mapping = Mapping::from_reader(File::open(&response.mapping)?)?;
            submit_soap_xml(
                &client,
                &mapping,
                File::open(snapshot)?,
                response.profile(),
                report,
            )?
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
