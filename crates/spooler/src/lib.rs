//! Native transport for pre-rendered labels. A send is never automatically retried.

#![cfg(not(target_arch = "wasm32"))]

use std::{
    fs::{FileType, OpenOptions},
    io::{self, Write},
    net::{Shutdown, SocketAddr, TcpStream},
    path::PathBuf,
    time::Duration,
};

use formats::{Compiled, OutputFormat};
use ir::Sha256Digest;
use serde::Serialize;
use thiserror::Error;

pub use formats::edge::{ContentEncoding, EdgeDeviceCommand, EdgeFormat, Receipt};

pub const RAW_PORT: u16 = 9100;

#[derive(Debug, Error)]
pub enum PrintError {
    #[error("output {0:?} is not supported by this printer transport")]
    Format(OutputFormat),
    #[error("payload is empty or does not match its SHA-256 digest")]
    Digest,
    #[error("invalid EdgeAgent document ID, copies, encoding or content size")]
    EdgePayload,
    #[error("cannot open print destination: {0}")]
    Open(#[source] io::Error),
    #[error("USB print destination must be an OS printer device")]
    NotDevice,
    #[error("print submission may have been partial; check the destination before retrying: {0}")]
    DeliveryUnknown(#[source] io::Error),
    #[error("queue rejected print submission: {0}")]
    Queue(String),
}

pub struct PrintJob<'a> {
    compiled: &'a Compiled,
}

impl<'a> PrintJob<'a> {
    pub fn new(compiled: &'a Compiled) -> Result<Self, PrintError> {
        if compiled.bytes.is_empty() || Sha256Digest::of(&compiled.bytes) != compiled.sha256 {
            return Err(PrintError::Digest);
        }
        Ok(Self { compiled })
    }

    pub fn receipt(&self) -> Receipt {
        Receipt {
            bytes: self.compiled.bytes.len(),
            sha256: self.compiled.sha256.clone(),
        }
    }

    fn raw(&self) -> Result<&[u8], PrintError> {
        if !self.compiled.format.is_thermal() {
            return Err(PrintError::Format(self.compiled.format));
        }
        Ok(&self.compiled.bytes)
    }
}

pub trait Transport {
    /// Confirms handoff to the stream or queue, never physical printing.
    fn submit(&self, job: &PrintJob<'_>) -> Result<Receipt, PrintError>;
}

pub struct Tcp9100 {
    pub address: SocketAddr,
    pub timeout: Duration,
}

impl Transport for Tcp9100 {
    fn submit(&self, job: &PrintJob<'_>) -> Result<Receipt, PrintError> {
        let bytes = job.raw()?;
        let mut socket =
            TcpStream::connect_timeout(&self.address, self.timeout).map_err(PrintError::Open)?;
        socket
            .set_write_timeout(Some(self.timeout))
            .map_err(PrintError::Open)?;
        submit_stream(&mut socket, bytes)?;
        socket
            .shutdown(Shutdown::Write)
            .map_err(PrintError::DeliveryUnknown)?;
        Ok(job.receipt())
    }
}

pub enum StreamTarget {
    /// Write a new print file, leaving any existing file untouched.
    NewFile(PathBuf),
    /// Open an existing OS device stream, e.g. `/dev/usb/lp0`, without truncating it.
    UsbDevice(PathBuf),
}

impl Transport for StreamTarget {
    fn submit(&self, job: &PrintJob<'_>) -> Result<Receipt, PrintError> {
        let bytes = job.raw()?;
        let mut options = OpenOptions::new();
        options.write(true);
        let mut stream = match self {
            Self::NewFile(path) => options.create_new(true).open(path),
            Self::UsbDevice(path) => {
                if !usb_device(path.metadata().map_err(PrintError::Open)?.file_type()) {
                    return Err(PrintError::NotDevice);
                }
                let file = options.open(path).map_err(PrintError::Open)?;
                if !usb_device(file.metadata().map_err(PrintError::Open)?.file_type()) {
                    return Err(PrintError::NotDevice);
                }
                Ok(file)
            }
        }
        .map_err(PrintError::Open)?;
        submit_stream(&mut stream, bytes)?;
        Ok(job.receipt())
    }
}

#[cfg(unix)]
fn usb_device(kind: FileType) -> bool {
    use std::os::unix::fs::FileTypeExt;
    kind.is_char_device()
}

#[cfg(not(unix))]
fn usb_device(kind: FileType) -> bool {
    !kind.is_file() && !kind.is_dir()
}

pub fn write_raw(job: &PrintJob<'_>, stream: &mut impl Write) -> Result<Receipt, PrintError> {
    submit_stream(stream, job.raw()?)?;
    Ok(job.receipt())
}

fn submit_stream(mut stream: impl Write, bytes: &[u8]) -> Result<(), PrintError> {
    stream
        .write_all(bytes)
        .and_then(|()| stream.flush())
        .map_err(PrintError::DeliveryUnknown)
}

/// Implemented by a native CUPS/IPP client. The adapter owns printer discovery,
/// credentials, TLS, spool job IDs and transport-specific recovery.
pub trait IppClient {
    fn print_job(
        &self,
        destination: &str,
        media_type: &str,
        bytes: &[u8],
    ) -> Result<String, PrintError>;
}

pub struct CupsIpp<'a, C> {
    pub destination: &'a str,
    pub client: &'a C,
}

impl<C: IppClient> CupsIpp<'_, C> {
    pub fn submit(&self, job: &PrintJob<'_>) -> Result<Queued, PrintError> {
        let media_type = match job.compiled.format {
            OutputFormat::Zpl => "application/vnd.zebra-zpl",
            OutputFormat::Epl | OutputFormat::Tspl | OutputFormat::Cpcl => {
                "application/octet-stream"
            }
            OutputFormat::Pdf => "application/pdf",
            OutputFormat::Png => "image/png",
            OutputFormat::Svg => "image/svg+xml",
            OutputFormat::Html => "text/html",
        };
        let job_id = self
            .client
            .print_job(self.destination, media_type, &job.compiled.bytes)?;
        Ok(Queued {
            job_id,
            payload: job.receipt(),
        })
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Queued {
    pub job_id: String,
    pub payload: Receipt,
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct EdgePayload(formats::edge::EdgePayload);

impl EdgePayload {
    pub fn new(job: &PrintJob<'_>, document_id: String, copies: u16) -> Result<Self, PrintError> {
        use formats::edge::EdgeError;
        formats::edge::EdgePayload::from_compiled(job.compiled, document_id, copies)
            .map(Self)
            .map_err(|error| match error {
                EdgeError::Format(format) => PrintError::Format(format),
                EdgeError::Digest => PrintError::Digest,
                EdgeError::Payload => PrintError::EdgePayload,
            })
    }
}

impl std::ops::Deref for EdgePayload {
    type Target = formats::edge::EdgePayload;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::{
        io::Read,
        net::{Ipv4Addr, TcpListener},
        thread,
    };

    fn compiled(format: OutputFormat, bytes: &[u8]) -> Compiled {
        Compiled {
            format,
            bytes: bytes.to_vec(),
            sha256: Sha256Digest::of(bytes),
            diagnostics: vec![],
        }
    }

    #[test]
    fn raw_tcp_loopback_preserves_exact_bytes_and_does_not_mutate_job() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut bytes = Vec::new();
            socket.read_to_end(&mut bytes).unwrap();
            bytes
        });
        let payload = compiled(OutputFormat::Zpl, b"^XA^FO0,0^FDVellum^FS^XZ");
        let job = PrintJob::new(&payload).unwrap();
        let receipt = Tcp9100 {
            address,
            timeout: Duration::from_secs(2),
        }
        .submit(&job)
        .unwrap();
        assert_eq!(receipt, job.receipt());
        assert_eq!(server.join().unwrap(), payload.bytes);
        assert_eq!(RAW_PORT, 9100);
    }

    #[test]
    fn edge_receipt_hashes_raw_document_and_embeds_wire_command() {
        let compiled = compiled(OutputFormat::Png, b"\x89PNG\r\n\x1a\n");
        let job = PrintJob::new(&compiled).unwrap();
        let edge = EdgePayload::new(&job, "carton:17".into(), 2).unwrap();
        let wire = serde_json::to_string(&edge).unwrap();
        assert!(wire.contains(
            r#""device_command":{"device_class":"printer","command":{"operation":"print_document","#
        ));
        let json = serde_json::to_value(edge).unwrap();
        assert_eq!(json["device_command"]["device_class"], "printer");
        let command = &json["device_command"]["command"];
        assert_eq!(command["operation"], "print_document");
        assert_eq!(command["format"], "png");
        assert_eq!(
            STANDARD
                .decode(command["content"].as_str().unwrap())
                .unwrap(),
            compiled.bytes
        );
        assert_eq!(json["payload"]["sha256"], compiled.sha256.as_str());
        assert!(matches!(
            write_raw(&job, &mut Vec::new()),
            Err(PrintError::Format(OutputFormat::Png))
        ));
    }

    #[test]
    fn neither_usb_nor_new_file_transport_overwrites_a_regular_file() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), b"retain these bytes").unwrap();
        let compiled = compiled(OutputFormat::Zpl, b"^XA^XZ");
        let job = PrintJob::new(&compiled).unwrap();
        let path = file.path().to_path_buf();
        assert!(matches!(
            StreamTarget::UsbDevice(path.clone()).submit(&job),
            Err(PrintError::NotDevice)
        ));
        assert!(matches!(
            StreamTarget::NewFile(path).submit(&job),
            Err(PrintError::Open(_))
        ));
        assert_eq!(std::fs::read(file.path()).unwrap(), b"retain these bytes");
    }
}
