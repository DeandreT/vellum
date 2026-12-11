use std::{
    collections::BTreeMap,
    env,
    error::Error,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Parser, Subcommand};
use serde::Serialize;
use uuid::Uuid;
use vellum_integrations::{
    Client, Mapping, Workflow, fetch_csv_snapshot, fetch_sftp_snapshot, retain_file_snapshot,
    submit_csv, submit_json, submit_json_lines, submit_sqlite, submit_tsv, submit_xlsx, submit_xml,
};

#[derive(Parser)]
#[command(about = "Submit production input through Vellum's jobs API")]
struct Options {
    #[arg(long, env = "VELLUM_URL", hide_env_values = true)]
    url: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Emit typed data and the configured route for local proof and export
    PrepareWorkflow { input: PathBuf },
    #[command(flatten)]
    Jobs(JobsCommand),
}

#[derive(Subcommand)]
enum JobsCommand {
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
    /// Admit a routed workflow and durably report each outcome in order
    SubmitWorkflow {
        #[arg(long, required_unless_present = "retained")]
        snapshot: Option<PathBuf>,
        #[arg(long, conflicts_with = "snapshot")]
        retained: bool,
        #[arg(long)]
        reports: PathBuf,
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
    match options.command {
        Command::PrepareWorkflow { input } => {
            let workflow = Workflow::from_reader(open_input(&input)?)?;
            let mut output = io::stdout().lock();
            Ok(item_exit(
                workflow.proof(|item| write_json_line(&mut output, &item))?,
            ))
        }
        Command::Jobs(command) => run_jobs(options.url.as_deref(), command),
    }
}

fn run_jobs(url: Option<&str>, command: JobsCommand) -> Result<ExitCode, Box<dyn Error>> {
    let url = url.ok_or("set --url or VELLUM_URL for a jobs operation")?;
    let token = env::var("VELLUM_TOKEN").map_err(|_| "VELLUM_TOKEN must contain a bearer token")?;
    let client = Client::new(url, &token)?;
    let mut output = io::stdout().lock();
    let report = |report| write_json_line(&mut output, &report);
    let admitted = match command {
        JobsCommand::SubmitCsv { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_csv(&client, &mapping, open_input(&input)?, report)?
        }
        JobsCommand::SubmitTsv { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_tsv(&client, &mapping, open_input(&input)?, report)?
        }
        JobsCommand::SubmitXml { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_xml(&client, &mapping, open_input(&input)?, report)?
        }
        JobsCommand::SubmitXlsx {
            mapping,
            sheet,
            input,
        } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_xlsx(&client, &mapping, open_input(&input)?, &sheet, report)?
        }
        JobsCommand::SubmitJson { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_json(&client, &mapping, open_input(&input)?, report)?
        }
        JobsCommand::SubmitJsonLines { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_json_lines(&client, &mapping, open_input(&input)?, report)?
        }
        JobsCommand::SubmitSqlite {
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
        JobsCommand::SubmitHttp {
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
        JobsCommand::SubmitFile {
            mapping,
            snapshot,
            source,
        } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            let input = retain_file_snapshot(&source, &snapshot)?;
            submit_csv(&client, &mapping, input, report)?
        }
        JobsCommand::SubmitSftp {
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
        JobsCommand::SubmitWorkflow {
            snapshot,
            reports,
            input,
            ..
        } => {
            let retained = match snapshot {
                Some(path) => retain_file_snapshot(&input, &path)?,
                None => File::open(input)?,
            };
            let workflow = Workflow::from_reader(retained)?;
            let mut receipts = create_receipts(&reports)?;
            let admitted = workflow.submit(&client, |item| {
                write_json_line(&mut receipts, &item)?;
                receipts.sync_data()
            })?;
            receipts.rewind()?;
            io::copy(&mut receipts, &mut output)?;
            output.flush()?;
            admitted
        }
        JobsCommand::Status { tenant, job_id } => {
            write_json_line(&mut output, &client.status(tenant, job_id)?)?;
            return Ok(ExitCode::SUCCESS);
        }
    };
    Ok(item_exit(admitted))
}

fn item_exit(all_succeeded: bool) -> ExitCode {
    if all_succeeded {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    }
}

fn create_receipts(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(parent)?.sync_all()?;
    }
    Ok(file)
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
