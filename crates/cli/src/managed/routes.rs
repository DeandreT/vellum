use std::{
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    thread,
    time::{Duration, Instant},
};

use formats::{Compiled, OutputFormat};
use serde::{Deserialize, Serialize};
use spooler::{PrintError, PrintJob, StreamTarget, Tcp9100, Transport};
use uuid::Uuid;

use super::{Entry, Evidence, Outcome, windows_driver::DriverProfile};
use crate::Result;

type Submission = std::result::Result<Evidence, PrintError>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub format: OutputFormat,
    pub destination: Destination,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Destination {
    RawTcp {
        address: std::net::SocketAddr,
    },
    WindowsRaw {
        queue: String,
    },
    WindowsDriver(DriverProfile),
    UsbDevice {
        path: PathBuf,
    },
    CupsRaw {
        server: String,
        queue: String,
        tls: bool,
    },
    CupsDriver {
        server: String,
        queue: String,
        tls: bool,
    },
    CaptureFile {
        directory: PathBuf,
    },
    CaptureLedger,
}

impl Profile {
    pub fn check(&self, compiled: &Compiled) -> Result<()> {
        self.check_format(compiled.format)
    }

    pub fn check_format(&self, format: OutputFormat) -> Result<()> {
        if self.format != format {
            return Err(
                io::Error::other("payload format differs from the local route profile").into(),
            );
        }
        let supported = match &self.destination {
            Destination::RawTcp { .. } => self.format.is_thermal(),
            Destination::WindowsRaw { queue } => {
                cfg!(windows)
                    && !queue.trim().is_empty()
                    && !queue.contains('\0')
                    && self.format.is_thermal()
            }
            Destination::WindowsDriver(profile) => {
                profile.valid() && self.format == OutputFormat::Png
            }
            Destination::UsbDevice { path } => {
                cfg!(target_os = "linux") && path.is_absolute() && self.format.is_thermal()
            }
            Destination::CupsRaw { server, queue, tls } => {
                cfg!(target_os = "linux")
                    && cups_address(server, queue, *tls)
                    && self.format.is_thermal()
            }
            Destination::CupsDriver { server, queue, tls } => {
                cfg!(target_os = "linux")
                    && cups_address(server, queue, *tls)
                    && self.format == OutputFormat::Pdf
            }
            Destination::CaptureFile { directory } => directory.is_absolute(),
            Destination::CaptureLedger => true,
        };
        if !supported {
            return Err(io::Error::other(
                "route is incompatible with the platform, destination, or format",
            )
            .into());
        }
        Ok(())
    }
}

impl Destination {
    pub fn submit(&self, entry: &Entry, compiled: &Compiled, job: &PrintJob<'_>) -> Outcome {
        let result = match self {
            Self::RawTcp { address } => Tcp9100 {
                address: *address,
                timeout: Duration::from_secs(5),
            }
            .submit(job)
            .map(|_| Evidence::LocalStream),
            #[cfg(windows)]
            Self::WindowsRaw { queue } => {
                return windows_outcome(windows_print::submit_raw(
                    queue,
                    &entry.job_id,
                    &compiled.bytes,
                ));
            }
            #[cfg(windows)]
            Self::WindowsDriver(profile) => return profile.submit(&entry.job_id, &compiled.bytes),
            #[cfg(not(windows))]
            Self::WindowsRaw { .. } | Self::WindowsDriver(_) => {
                return Outcome::NotSubmitted {
                    detail: "Windows print queues require Windows".into(),
                };
            }
            Self::UsbDevice { path } => usb(path, job),
            Self::CupsRaw { server, queue, tls } => {
                cups(server, queue, *tls, true, entry, compiled)
            }
            Self::CupsDriver { server, queue, tls } => {
                cups(server, queue, *tls, false, entry, compiled)
            }
            Self::CaptureFile { directory } => capture(directory, entry, &compiled.bytes),
            Self::CaptureLedger => Err(PrintError::Open(io::Error::other(
                "capture requires a prepared ledger",
            ))),
        };
        match result {
            Ok(evidence) => Outcome::Submitted { evidence },
            Err(error @ PrintError::DeliveryUnknown(_)) => Outcome::Uncertain {
                detail: error.to_string(),
                spool_id: None,
            },
            Err(error) => Outcome::NotSubmitted {
                detail: error.to_string(),
            },
        }
    }
}

#[cfg(windows)]
pub(super) fn windows_outcome(
    result: std::result::Result<std::num::NonZeroU32, windows_print::RawError>,
) -> Outcome {
    use windows_print::RawError;

    match result {
        Ok(job_id) => Outcome::Submitted {
            evidence: Evidence::QueueAccepted {
                spool_id: job_id.to_string(),
                submission_id: None,
            },
        },
        Err(error @ RawError::NotSubmitted(_)) => Outcome::NotSubmitted {
            detail: error.to_string(),
        },
        Err(error @ RawError::DeliveryUnknown { job_id, .. }) => Outcome::Uncertain {
            detail: error.to_string(),
            spool_id: job_id.map(|id| id.to_string()),
        },
    }
}

fn usb(path: &Path, job: &PrintJob<'_>) -> Submission {
    let path = path.canonicalize().map_err(PrintError::Open)?;
    let printer_number = path
        .to_str()
        .and_then(|path| path.strip_prefix("/dev/usb/lp"));
    if !printer_number.is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    }) {
        return Err(PrintError::NotDevice);
    }
    StreamTarget::UsbDevice(path).submit(job)?;
    Ok(Evidence::LocalStream)
}

fn capture(directory: &Path, entry: &Entry, bytes: &[u8]) -> Submission {
    let path = directory.join(format!("{}.print", entry.job_id));
    let mut temporary = tempfile::NamedTempFile::new_in(directory).map_err(PrintError::Open)?;
    temporary.write_all(bytes).map_err(PrintError::Open)?;
    temporary.as_file().sync_all().map_err(PrintError::Open)?;
    temporary
        .persist_noclobber(&path)
        .map_err(|error| PrintError::DeliveryUnknown(error.error))?;
    sync_directory(directory).map_err(PrintError::DeliveryUnknown)?;
    Ok(Evidence::CaptureFile { path })
}

pub(super) fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "durable directory publication is unsupported",
        ))
    }
}

pub(super) fn cups_server(server: &str, tls: bool) -> bool {
    let local_socket = server.starts_with('/');
    if local_socket {
        return !tls && !server.bytes().any(|byte| byte.is_ascii_control());
    }
    if let Ok(address) = server.parse::<std::net::SocketAddr>() {
        return address.port() != 0 && (tls || address.ip().is_loopback());
    }
    let host = match server.split_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok_and(|port| port > 0) => host,
        Some(_) => return false,
        None => server,
    };
    tls && host.split('.').all(|label| {
        label
            .as_bytes()
            .first()
            .zip(label.as_bytes().last())
            .is_some_and(|(first, last)| {
                first.is_ascii_alphanumeric() && last.is_ascii_alphanumeric()
            })
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

pub(super) fn cups_address(server: &str, queue: &str, tls: bool) -> bool {
    cups_server(server, tls) && super::valid_id(queue) && !matches!(queue, "." | "..")
}

fn cups(
    server: &str,
    queue: &str,
    tls: bool,
    raw: bool,
    entry: &Entry,
    compiled: &Compiled,
) -> Submission {
    let submission_id = Uuid::new_v4();
    let title = cups_title(&entry.job_id, submission_id);
    let spool_id = if tls {
        super::queue::print_ipps(server, queue, raw, &title, &compiled.bytes)?
    } else {
        cups_lp(server, queue, raw, &title, &compiled.bytes)?
    };
    Ok(Evidence::QueueAccepted {
        spool_id,
        submission_id: Some(submission_id),
    })
}

pub(super) fn cups_title(job_id: &str, submission_id: Uuid) -> String {
    format!("{job_id} [vellum {submission_id}]")
}

fn cups_lp(
    server: &str,
    queue: &str,
    raw: bool,
    title: &str,
    bytes: &[u8],
) -> std::result::Result<String, PrintError> {
    let mut input = tempfile::tempfile().map_err(PrintError::Open)?;
    input.write_all(bytes).map_err(PrintError::Open)?;
    input.rewind().map_err(PrintError::Open)?;
    let mut output = tempfile::tempfile().map_err(PrintError::Open)?;
    let mut errors = tempfile::tempfile().map_err(PrintError::Open)?;
    let mut command = Command::new("lp");
    command
        .env("LC_ALL", "C")
        .args(["-h", server, "-d", queue, "-n", "1", "-t", title])
        .stdin(input)
        .stdout(output.try_clone().map_err(PrintError::Open)?)
        .stderr(errors.try_clone().map_err(PrintError::Open)?);
    if raw {
        command.args(["-o", "raw"]);
    } else {
        command.args(["-o", "document-format=application/pdf"]);
    }
    command.arg("-");
    let mut child = command.spawn().map_err(PrintError::Open)?;
    let status = wait_cups(&mut child).map_err(PrintError::DeliveryUnknown)?;
    if !status.success() {
        let mut detail = Vec::new();
        if errors.rewind().is_ok() {
            let _ = errors.take(2048).read_to_end(&mut detail);
        }
        // lp uses a multi-step protocol. Even a reported denial can follow
        // job creation, so an exit code is not proof that nothing was queued.
        return Err(PrintError::DeliveryUnknown(io::Error::other(format!(
            "CUPS did not confirm submission ({status}): {}",
            String::from_utf8_lossy(&detail).trim()
        ))));
    }
    let mut receipt = String::new();
    output.rewind().map_err(PrintError::DeliveryUnknown)?;
    output
        .take(4096)
        .read_to_string(&mut receipt)
        .map_err(PrintError::DeliveryUnknown)?;
    let spool_id = receipt
        .strip_prefix("request id is ")
        .and_then(|text| text.split_whitespace().next())
        .filter(|id| cups_job_number(queue, id).is_some())
        .ok_or_else(|| {
            PrintError::DeliveryUnknown(io::Error::other("CUPS did not return a queue job ID"))
        })?;
    Ok(spool_id.into())
}

pub(super) fn cups_job_number(queue: &str, spool_id: &str) -> Option<u32> {
    let (name, ordinal) = spool_id.rsplit_once('-')?;
    let number = ordinal.parse::<u32>().ok()?;
    (name.eq_ignore_ascii_case(queue) && (1..=i32::MAX as u32).contains(&number)).then_some(number)
}

pub(super) fn wait_cups(child: &mut Child) -> io::Result<ExitStatus> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result.err().unwrap_or_else(|| {
                    io::Error::new(io::ErrorKind::TimedOut, "CUPS command timed out")
                }));
            }
        }
    };
    Ok(status)
}
