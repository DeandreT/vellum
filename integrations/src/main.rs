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
    Client, JetStreamInput, Mapping, Outcome, ProductionInput, ReadCommand, SoapResponse,
    SoapVersion, Workflow, fetch_csv_snapshot, fetch_sftp_snapshot, fetch_soap_snapshot,
    retain_file_snapshot, submit_csv, submit_jetstream_one, submit_json, submit_json_event,
    submit_json_lines, submit_odbc, submit_oledb, submit_soap_xml, submit_sqlite, submit_tsv,
    submit_xlsx, submit_xml,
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
    /// Retain or reopen the exact input and emit typed proof data without contacting the service
    PrepareWorkflow(RetainedWorkflow),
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
    /// Submit one complete JSON event, including a previously retained delivery
    SubmitEvent {
        #[arg(long)]
        mapping: PathBuf,
        input: PathBuf,
    },
    /// Handle one delivery from an existing durable JetStream consumer
    SubmitJetstream {
        #[arg(long)]
        mapping: PathBuf,
        #[arg(long, env = "VELLUM_EVENT_BROKER", hide_env_values = true)]
        broker: String,
        #[arg(long)]
        stream: String,
        #[arg(long)]
        consumer: String,
        #[arg(long)]
        archive: PathBuf,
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
    /// Admit one complete typed production batch from a JSON manifest
    SubmitProduction { manifest: PathBuf },
    /// Read committed instances in source record, serial and copy order
    Instances {
        #[arg(long)]
        tenant: Uuid,
        job_id: Uuid,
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
    /// Process one work-order release from a dedicated MES MQTT session
    #[command(name = "submit-mes-mqtt")]
    SubmitMesMqtt {
        #[arg(long, env = "VELLUM_MQTT_BROKER", hide_env_values = true)]
        broker: String,
        #[arg(long)]
        client_id: String,
        #[arg(long)]
        topic: String,
        #[arg(long)]
        ca: Option<PathBuf>,
        #[arg(long)]
        user: Option<String>,
        #[arg(long)]
        mapping: PathBuf,
        #[arg(long)]
        archive: PathBuf,
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..=30))]
        wait_seconds: u64,
    },
    /// Replay a retained manufacturing event without contacting its broker
    ReplayMesEvent {
        #[arg(long)]
        report: PathBuf,
        archive: PathBuf,
    },
    /// Admit a routed workflow and durably report each outcome in order
    SubmitWorkflow {
        #[command(flatten)]
        workflow: RetainedWorkflow,
        #[arg(long)]
        reports: PathBuf,
    },
    /// Get an admitted job's state from the service
    Status {
        #[arg(long)]
        tenant: Uuid,
        job_id: Uuid,
    },
}

#[derive(Args)]
struct RetainedWorkflow {
    /// Publish the producer input at this fresh snapshot path
    #[arg(long, required_unless_present = "retained")]
    snapshot: Option<PathBuf>,
    /// Treat the input path as the already-retained workflow
    #[arg(long, conflicts_with = "snapshot")]
    retained: bool,
    input: PathBuf,
}

impl RetainedWorkflow {
    fn read(&self) -> Result<Workflow, Box<dyn Error>> {
        let file = match &self.snapshot {
            Some(path) => retain_file_snapshot(&self.input, path)?,
            None => File::open(&self.input)?,
        };
        Ok(Workflow::from_reader(file)?)
    }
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
    match options.command {
        Command::PrepareWorkflow(input) => {
            let workflow = input.read()?;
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
        JobsCommand::SubmitEvent { mapping, input } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            submit_json_event(&client, &mapping, open_input(&input)?, report)?
        }
        JobsCommand::SubmitJetstream {
            mapping,
            broker,
            stream,
            consumer,
            archive,
        } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            let token = env::var("VELLUM_EVENT_TOKEN")
                .map_err(|_| "VELLUM_EVENT_TOKEN must contain a broker token")?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let result = runtime
                .block_on(submit_jetstream_one(
                    client,
                    mapping,
                    JetStreamInput {
                        broker: &broker,
                        token: &token,
                        stream: &stream,
                        consumer: &consumer,
                        archive: &archive,
                    },
                ))
                .map_err(|error| -> Box<dyn Error> { error })?;
            let Some(event) = result else {
                return Ok(ExitCode::SUCCESS);
            };
            write_json_line(&mut output, &event)?;
            matches!(event.item.outcome, Outcome::Submitted { .. })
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
        JobsCommand::SubmitOdbc { lookup, dsn } => {
            let (mapping, command) = lookup.read()?;
            submit_odbc(&client, &mapping, &dsn, &command, report)?
        }
        JobsCommand::SubmitOledb {
            lookup,
            server,
            catalog,
        } => {
            let (mapping, command) = lookup.read()?;
            submit_oledb(&client, &mapping, &server, &catalog, &command, report)?
        }
        JobsCommand::SubmitHttp {
            mapping,
            snapshot,
            source,
        } => {
            let mapping = Mapping::from_reader(File::open(mapping)?)?;
            let input = fetch_csv_snapshot(&source, source_token()?.as_deref(), &snapshot)?;
            submit_csv(&client, &mapping, input, report)?
        }
        JobsCommand::SubmitProduction { manifest } => {
            let input = ProductionInput::from_reader(open_input(&manifest)?)?;
            let key = input.idempotency_key()?;
            let receipt = client.submit_production(input.tenant_id, key, &input.job)?;
            write_json_line(&mut output, &receipt)?;
            return Ok(ExitCode::SUCCESS);
        }
        JobsCommand::Instances { tenant, job_id } => {
            for instance in client.instances(tenant, job_id)? {
                write_json_line(&mut output, &instance)?;
            }
            return Ok(ExitCode::SUCCESS);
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
        JobsCommand::SubmitSoap {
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
        JobsCommand::SubmitSoapSnapshot { response, snapshot } => {
            let mapping = Mapping::from_reader(File::open(&response.mapping)?)?;
            submit_soap_xml(
                &client,
                &mapping,
                File::open(snapshot)?,
                response.profile(),
                report,
            )?
        }
        JobsCommand::SubmitMesMqtt {
            broker,
            client_id,
            topic,
            ca,
            user,
            mapping,
            archive,
            wait_seconds,
        } => {
            let password = user
                .as_ref()
                .map(|_| env::var("VELLUM_MQTT_PASSWORD"))
                .transpose()?;
            let report = vellum_integrations::submit_mes_mqtt(
                &client,
                vellum_integrations::MesMqtt {
                    broker: &broker,
                    client_id: &client_id,
                    topic: &topic,
                    ca: ca.as_deref(),
                    credentials: user.as_deref().zip(password.as_deref()),
                    mapping: &mapping,
                    archive: &archive,
                    wait: std::time::Duration::from_secs(wait_seconds),
                },
            )?;
            let Some(report) = report else {
                return Ok(ExitCode::SUCCESS);
            };
            write_json_line(&mut output, &report)?;
            matches!(
                report.item.outcome,
                vellum_integrations::Outcome::Submitted { .. }
            )
        }
        JobsCommand::ReplayMesEvent { report, archive } => {
            let receipt = vellum_integrations::replay_mes_event(&client, &archive, &report)?;
            write_json_line(&mut output, &receipt)?;
            matches!(
                receipt.item.outcome,
                vellum_integrations::Outcome::Submitted { .. }
            )
        }
        JobsCommand::SubmitWorkflow { workflow, reports } => {
            let (admitted, mut receipts) =
                workflow.read()?.submit_to_receipts(&client, &reports)?;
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
