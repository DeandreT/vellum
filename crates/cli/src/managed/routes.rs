use std::{
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use formats::{Compiled, OutputFormat};
use serde::{Deserialize, Serialize};
use spooler::{PrintError, PrintJob, StreamTarget, Tcp9100, Transport};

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
}

impl Profile {
    pub fn check(&self, compiled: &Compiled) -> Result<()> {
        if self.format != compiled.format {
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

fn cups_address(server: &str, queue: &str, tls: bool) -> bool {
    let local_socket = server.starts_with('/');
    let loopback = server
        .parse::<std::net::SocketAddr>()
        .is_ok_and(|address| address.ip().is_loopback());
    let valid_server = local_socket
        || server.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b':' | b'[' | b']')
        });
    !server.is_empty()
        && valid_server
        && (tls || local_socket || loopback)
        && super::valid_id(queue)
}

fn cups(
    server: &str,
    queue: &str,
    tls: bool,
    raw: bool,
    entry: &Entry,
    compiled: &Compiled,
) -> Submission {
    let mut input = tempfile::tempfile().map_err(PrintError::Open)?;
    input.write_all(&compiled.bytes).map_err(PrintError::Open)?;
    input.rewind().map_err(PrintError::Open)?;
    let mut output = tempfile::tempfile().map_err(PrintError::Open)?;
    let mut command = Command::new("lp");
    command
        .env("LC_ALL", "C")
        .args(["-h", server, "-d", queue, "-n", "1", "-t", &entry.job_id])
        .stdin(input)
        .stdout(output.try_clone().map_err(PrintError::Open)?)
        .stderr(Stdio::null());
    if tls {
        command.arg("-E");
    }
    if raw {
        command.args(["-o", "raw"]);
    } else {
        command.args(["-o", "document-format=application/pdf"]);
    }
    command.arg("-");
    let mut child = command.spawn().map_err(PrintError::Open)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PrintError::DeliveryUnknown(result.err().unwrap_or_else(
                    || io::Error::new(io::ErrorKind::TimedOut, "CUPS submission timed out"),
                )));
            }
        }
    };
    if !status.success() {
        return Err(PrintError::DeliveryUnknown(io::Error::other(format!(
            "CUPS did not confirm submission ({status})"
        ))));
    }
    use std::io::Read;
    let mut receipt = String::new();
    output.rewind().map_err(PrintError::DeliveryUnknown)?;
    output
        .take(4096)
        .read_to_string(&mut receipt)
        .map_err(PrintError::DeliveryUnknown)?;
    let spool_id = receipt
        .strip_prefix("request id is ")
        .and_then(|text| text.split_whitespace().next())
        .and_then(|id| {
            let (name, ordinal) = id.rsplit_once('-')?;
            (name.eq_ignore_ascii_case(queue) && ordinal.parse::<u32>().is_ok()).then_some(id)
        })
        .ok_or_else(|| {
            PrintError::DeliveryUnknown(io::Error::other("CUPS did not return a queue job ID"))
        })?;
    Ok(Evidence::QueueAccepted {
        spool_id: spool_id.into(),
    })
}
