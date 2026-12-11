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
    Client, Mapping, ReadCommand, fetch_csv_snapshot, submit_csv, submit_json_lines, submit_odbc,
    submit_oledb, submit_sqlite, submit_tsv, submit_xlsx, submit_xml,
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
    /// Submit a fixed lookup against an approved view through a Linux ODBC DSN
    SubmitOdbc {
        #[command(flatten)]
        lookup: Lookup,
        #[arg(long, env = "VELLUM_ODBC_DSN", hide_env_values = true)]
        dsn: String,
    },
    /// Submit a fixed lookup through the native Windows SQL Server OLE DB bridge
    SubmitOledb {
        #[command(flatten)]
        lookup: Lookup,
        #[arg(long)]
        server: String,
        #[arg(long)]
        catalog: String,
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
    /// Get an admitted job's state from the service
    Status {
        #[arg(long)]
        tenant: Uuid,
        job_id: Uuid,
    },
}

#[derive(clap::Args)]
struct Lookup {
    #[arg(long)]
    mapping: PathBuf,
    #[arg(long)]
    view: String,
    #[arg(long)]
    key_column: String,
    #[arg(long)]
    key: String,
}

impl Lookup {
    fn read(self) -> Result<(Mapping, ReadCommand), Box<dyn Error>> {
        let command = ReadCommand::new(&self.view, &self.key_column, &self.key)?;
        let mapping = Mapping::from_reader(File::open(self.mapping)?)?;
        Ok((mapping, command))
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
        Command::SubmitOdbc { lookup, dsn } => {
            let (mapping, command) = lookup.read()?;
            submit_odbc(&client, &mapping, &dsn, &command, report)?
        }
        Command::SubmitOledb {
            lookup,
            server,
            catalog,
        } => {
            let (mapping, command) = lookup.read()?;
            submit_oledb(&client, &mapping, &server, &catalog, &command, report)?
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
