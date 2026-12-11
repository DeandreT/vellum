#![cfg(not(target_arch = "wasm32"))]

use std::{
    collections::BTreeMap,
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
    CompileOptions, Diagnostic, ImportOptions, InputFormat, MAX_INPUT_BYTES, OutputFormat, Severity,
};
use ir::{Dpi, Record, RevisionPackage, Template};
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
    /// Show an editable label, its bindings, and any import diagnostics.
    Inspect {
        input: PathBuf,
        #[command(flatten)]
        source: Source,
    },
    /// Convert a supported source to canonical `.vellum` JSON.
    Import {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        strict: bool,
        #[command(flatten)]
        source: Source,
    },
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
    /// Build a deterministic revision package (`.vpack`).
    Package {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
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
}

#[derive(Args)]
struct Source {
    #[arg(long, default_value_t = 203)]
    dpi: u16,
    /// JSON object mapping exact capture tokens to variable names.
    #[arg(long)]
    token_map: Option<PathBuf>,
    /// PDF page to import (one-based).
    #[arg(long, default_value_t = 1)]
    pdf_page: u32,
    /// Zebra Print-to-File capture accompanying a NiceLabel layout.
    #[arg(long)]
    nicelabel_fallback: Option<PathBuf>,
}

#[derive(Args)]
struct Render {
    #[arg(long, default_value_t = 203)]
    dpi: u16,
    #[arg(long)]
    data: Option<PathBuf>,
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

impl Source {
    fn import(&self, path: &Path) -> Result<formats::Imported> {
        let format = InputFormat::from_path(path)?;
        // Refusal is extension-based; never inspect proprietary BarTender bytes.
        let input = if format == InputFormat::Btw {
            Vec::new()
        } else {
            read(path)?
        };
        let options = ImportOptions {
            dpi: Dpi::try_from(self.dpi)?,
            tokens: self
                .token_map
                .as_deref()
                .map(json_file::<BTreeMap<String, String>>)
                .transpose()?
                .unwrap_or_default(),
            pdf_page: self.pdf_page,
            nicelabel_fallback: self.nicelabel_fallback.as_deref().map(read).transpose()?,
        };
        Ok(formats::import(format, &input, &options)?)
    }
}

impl Render {
    fn compile(&self, path: &Path, format: Target) -> Result<formats::Compiled> {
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
        Ok(formats::compile(
            &template,
            &record,
            format.into(),
            options,
        )?)
    }
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "vellum: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<()> {
    match command {
        Command::Inspect { input, source } if !is_package(&input) => {
            let imported = source.import(&input)?;
            stdout(&json!({ "template": imported.template, "diagnostics": imported.diagnostics }))
        }
        Command::Inspect { input, .. } => {
            let package = json_file::<RevisionPackage>(&input)?;
            let template = package.verify()?;
            stdout(&json!({ "manifest": package.manifest(), "template": template }))
        }
        Command::Import {
            input,
            output,
            strict,
            source,
        } => {
            let imported = source.import(&input)?;
            diagnostics(&imported.diagnostics)?;
            if strict
                && imported
                    .diagnostics
                    .iter()
                    .any(|item| item.severity == Severity::Unsupported)
            {
                return Err(io::Error::other("strict import refused unsupported features").into());
            }
            let bytes = imported.template.canonical_json()?;
            save(&output, &bytes)?;
            stdout(
                &json!({ "path": output, "bytes": bytes.len(), "sha256": ir::Sha256Digest::of(&bytes) }),
            )
        }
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
        Command::Package { input, output } => {
            let package = RevisionPackage::new(&load_template(&input)?)?;
            save(&output, &serde_json::to_vec(&package)?)?;
            stdout(&serde_json::to_value(package.manifest())?)
        }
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
                return managed.submit(&compiled);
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
    }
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
