#![cfg(not(target_arch = "wasm32"))]

mod counter_handoff;
mod label;
mod migration;
mod review;
mod rfid;
mod typography;

use std::{
    error::Error,
    fs::File,
    io::{self, Read, Write},
    net::{SocketAddr, ToSocketAddrs},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use clap::{Args, Parser, Subcommand, ValueEnum};
use formats::{
    CompileOptions, Diagnostic, MAX_INPUT_BYTES, OutputFormat, ResidentInventory, ThermalProfile,
};
use ir::{Dpi, Record, RevisionPackage, Template};
use migration::{ImportBatch, LocalFonts, Source};
use serde_json::json;
use spooler::{PrintError, PrintJob, RAW_PORT, Tcp9100, Transport};

mod managed;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Parser)]
#[command(
    name = "vellum",
    version,
    about = "Design, import, compile, and print warehouse labels"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Inspect, preview or verify a label offline using a review API request.
    Label(label::Label),
    /// Inspect a label or check compatibility with --preflight [--json].
    Inspect {
        input: PathBuf,
        /// Include a migration report without creating an output file.
        #[arg(long, conflicts_with = "preflight")]
        report: bool,
        #[command(flatten)]
        source: Source,
    },
    /// Convert or relink to a new `.vellum` file, or check first with --preflight.
    Import {
        input: PathBuf,
        #[arg(
            short,
            long,
            required_unless_present = "preflight",
            conflicts_with = "preflight"
        )]
        output: Option<PathBuf>,
        #[arg(long)]
        strict: bool,
        /// Include a migration report on successful conversion.
        #[arg(long, conflicts_with = "preflight")]
        report: bool,
        #[command(flatten)]
        source: Source,
    },
    /// Check multiple labels with --preflight or convert each to a new file.
    ImportBatch(ImportBatch),
    /// List installed face identities for mapping, or show the Bundled Carlito license.
    Fonts {
        /// Print the bundled font's license instead of listing faces.
        #[arg(long)]
        carlito_license: bool,
    },
    /// Generate one local PDF from mapped ordinal, total and optional per-box inputs.
    SerialBatch {
        /// Editable .vellum design or verified .vpack.
        input: PathBuf,
        /// Local JSON plan with roles and source rows.
        #[arg(long)]
        plan: PathBuf,
        #[command(flatten)]
        fonts: LocalFonts,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Emit the counter handoff payload from an explicitly verified live value.
    CounterHandoff(counter_handoff::CounterHandoff),
    /// Set portable OpenType typography on a text element and write an editable label.
    Typography(typography::Typography),
    /// Render a `.vellum` or `.vpack` with a typed JSON data record.
    Compile {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(short, long)]
        format: Target,
        #[command(flatten)]
        render: Render,
    },
    /// Create an offline thermal asset download file and list its exact inventory.
    ThermalProvision {
        input: PathBuf,
        #[arg(long)]
        thermal_profile: PathBuf,
        #[arg(long)]
        font_file: Option<PathBuf>,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Build a deterministic revision package (`.vpack`).
    Package {
        input: PathBuf,
        #[command(flatten)]
        fonts: LocalFonts,
        /// Embed or replace the read-only operator presentation in the label.
        #[arg(long)]
        operator_form: Option<PathBuf>,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Verify a retained .vpack and compare it with a prior release.
    Review(review::Review),
    /// Preview compiled output or send it to a local print destination.
    Print {
        input: PathBuf,
        #[arg(short, long, default_value = "zpl")]
        format: Target,
        #[arg(long, conflicts_with_all = ["tcp", "route"], required_unless_present_any = ["tcp", "route"])]
        dry_run: bool,
        #[arg(long, value_name = "HOST[:PORT]", conflicts_with = "route")]
        tcp: Option<String>,
        #[command(flatten)]
        managed: managed::LocalPrint,
        #[command(flatten)]
        render: Render,
    },
    /// Manage a durable local print journal and run an outbound site agent.
    Agent(managed::Agent),
    /// Inspect an explicit Linux CUPS server or control a journaled queue job.
    Queue(managed::Queue),
    /// Prepare an offline RFID payload from a bound label.
    Rfid(rfid::Rfid),
}

#[derive(Args)]
struct Render {
    #[command(flatten)]
    fonts: LocalFonts,
    #[arg(long, default_value_t = 203)]
    dpi: u16,
    #[arg(long)]
    data: Option<PathBuf>,
    /// Require a station's declared thermal language, DPI and output policy.
    #[arg(long)]
    thermal_profile: Option<PathBuf>,
    /// Verified station inventory required for a stored thermal form profile.
    #[arg(long, requires = "thermal_profile")]
    resident_inventory: Option<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Target {
    Zpl,
    Epl,
    Tspl,
    Cpcl,
    Svg,
    Html,
    Pdf,
    Png,
}

impl From<Target> for OutputFormat {
    fn from(value: Target) -> Self {
        match value {
            Target::Zpl => Self::Zpl,
            Target::Epl => Self::Epl,
            Target::Tspl => Self::Tspl,
            Target::Cpcl => Self::Cpcl,
            Target::Svg => Self::Svg,
            Target::Html => Self::Html,
            Target::Pdf => Self::Pdf,
            Target::Png => Self::Png,
        }
    }
}

impl Render {
    fn compile(&self, path: &Path, format: Target) -> Result<formats::Compiled> {
        self.fonts.register()?;
        let template = load_template(path)?;
        let record = self
            .data
            .as_deref()
            .map(json_file::<Record>)
            .transpose()?
            .unwrap_or_default();
        let options = CompileOptions {
            dpi: Dpi::try_from(self.dpi)?,
        };
        if let Some(profile) = &self.thermal_profile {
            let profile: ThermalProfile = json_file(profile)?;
            let inventory = self
                .resident_inventory
                .as_deref()
                .map(json_file::<ResidentInventory>)
                .transpose()?;
            return Ok(profile.compile(
                &template,
                &record,
                format.into(),
                options,
                inventory.as_ref(),
            )?);
        }
        Ok(formats::compile(
            &template,
            &record,
            format.into(),
            options,
        )?)
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        // For label review exit 2 is reserved for a complete domain report.
        // Keep clap's existing help and usage exits on all other commands.
        Err(error)
            if error.use_stderr() && std::env::args_os().nth(1).is_some_and(|s| s == "label") =>
        {
            let _ = error.print();
            return ExitCode::FAILURE;
        }
        Err(error) => error.exit(),
    };
    match run(cli.command) {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "vellum: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<ExitCode> {
    let result = match command {
        Command::Label(args) => return args.run(),
        Command::Inspect {
            input,
            report,
            source,
        } => migration::inspect(&input, &source, report),
        Command::Import {
            input,
            output,
            strict,
            report,
            source,
        } => migration::convert(&input, output.as_deref(), &source, strict, report),
        Command::ImportBatch(args) => args.run(),
        Command::Fonts { carlito_license } => {
            if carlito_license {
                io::stdout()
                    .lock()
                    .write_all(formats::workstation::CARLITO_LICENSE.as_bytes())?;
                Ok(())
            } else {
                stdout(&formats::workstation::discover()?)
            }
        }
        Command::SerialBatch {
            input,
            plan,
            fonts,
            output,
        } => {
            fonts.register()?;
            let template = load_template(&input)?;
            let job = formats::serial_job::SerialJob::parse(&read(&plan)?)?;
            let records = job.expand(&template)?;
            let pdf = formats::compile_batch_pdf(&template, &records, Default::default())?;
            diagnostics(&pdf.diagnostics)?;
            save(&output, &pdf.bytes)?;
            stdout(&json!({"path": output, "labels": records.len(), "sha256": pdf.sha256}))
        }
        Command::CounterHandoff(args) => args.run(),
        Command::Typography(args) => args.run(),
        Command::Compile {
            input,
            output,
            format,
            render,
        } => {
            let compiled = render.compile(&input, format)?;
            diagnostics(&compiled.diagnostics)?;
            save(&output, &compiled.bytes)?;
            stdout(
                &json!({ "path": output, "format": compiled.format, "bytes": compiled.bytes.len(), "sha256": compiled.sha256 }),
            )
        }
        Command::ThermalProvision {
            input,
            thermal_profile,
            font_file,
            output,
        } => {
            let template = load_template(&input)?;
            let profile: ThermalProfile = json_file(&thermal_profile)?;
            let font = font_file.as_deref().map(read).transpose()?;
            let provisioning = profile.provision(&template, font.as_deref())?;
            save(&output, &provisioning.bytes)?;
            stdout(&provisioning.inventory)
        }
        Command::Package {
            input,
            operator_form,
            fonts,
            output,
        } => {
            fonts.register()?;
            let mut template = load_template(&input)?;
            migration::require_ready(&template)?;
            if let Some(path) = operator_form {
                template.operator_form = Some(json_file(&path)?);
            }
            let package = RevisionPackage::new(&template)?;
            save(&output, &serde_json::to_vec(&package)?)?;
            stdout(&serde_json::to_value(package.manifest())?)
        }
        Command::Review(args) => args.run(),
        Command::Print {
            input,
            format,
            tcp,
            managed,
            render,
            ..
        } => {
            let compiled = render.compile(&input, format)?;
            diagnostics(&compiled.diagnostics)?;
            if managed.route.is_some() {
                return managed.submit(&compiled).map(|()| ExitCode::SUCCESS);
            }
            let job = PrintJob::new(&compiled)?;
            if let Some(target) = tcp {
                if !compiled.format.is_thermal() {
                    return Err(PrintError::Format(compiled.format).into());
                }
                let transport = Tcp9100 {
                    address: address(&target)?,
                    timeout: Duration::from_secs(5),
                };
                let receipt = transport.submit(&job)?;
                stdout(
                    &json!({ "status": "sent_to_stream", "format": compiled.format, "payload": receipt }),
                )
            } else {
                stdout(
                    &json!({ "status": "dry_run", "format": compiled.format, "payload": job.receipt() }),
                )
            }
        }
        Command::Agent(agent) => agent.run(),
        Command::Queue(queue) => queue.run(),
        Command::Rfid(rfid) => rfid.run(),
    };
    result.map(|()| ExitCode::SUCCESS)
}

fn is_package(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("vpack"))
}

fn load_template(path: &Path) -> Result<Template> {
    if is_package(path) {
        Ok(json_file::<RevisionPackage>(path)?.verify()?)
    } else {
        Ok(Template::from_json(&read(path)?)?)
    }
}

fn json_file<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&read(path)?)?)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = File::open(path)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    file.take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(formats::FormatError::InputTooLarge.into());
    }
    Ok(bytes)
}

fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(path).map_err(|error| {
        io::Error::new(
            error.error.kind(),
            format!("{}: {}", path.display(), error.error),
        )
    })?;
    Ok(())
}

fn diagnostics(items: &[Diagnostic]) -> Result<()> {
    let mut stderr = io::stderr().lock();
    for item in items {
        serde_json::to_writer(&mut stderr, item)?;
        writeln!(stderr)?;
    }
    Ok(())
}

fn stdout(value: &impl serde::Serialize) -> Result<()> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, value)?;
    writeln!(stdout)?;
    Ok(())
}

fn address(target: &str) -> Result<SocketAddr> {
    if let Ok(address) = target.parse() {
        return Ok(address);
    }
    if let Ok(ip) = target.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, RAW_PORT));
    }
    if let Some(ip) = target
        .strip_prefix('[')
        .and_then(|target| target.strip_suffix(']'))
    {
        return Ok(SocketAddr::new(ip.parse()?, RAW_PORT));
    }
    if target.contains(':') {
        return target
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::other("printer host did not resolve").into());
    }
    (target, RAW_PORT)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::other("printer host did not resolve").into())
}
