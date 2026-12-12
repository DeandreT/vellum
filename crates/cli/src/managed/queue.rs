use std::{io, path::PathBuf};

use clap::{Args, Subcommand};
use serde_json::{Value, json};

use super::{
    Destination, Evidence, Journal, Outcome, Routes,
    ipp::{self, Attributes, Request},
    lookup,
    routes::{cups_address, cups_job_number, cups_server, cups_title},
};
use crate::{Result, json_file, stdout};

const PRINTER_ATTRIBUTES: &[&str] = &[
    "printer-name",
    "printer-make-and-model",
    "printer-is-accepting-jobs",
    "printer-state",
    "printer-state-reasons",
    "queued-job-count",
    "document-format-supported",
    "media-supported",
    "printer-resolution-supported",
    "operations-supported",
    "uri-security-supported",
    "uri-authentication-supported",
];
const JOB_ATTRIBUTES: &[&str] = &[
    "job-id",
    "job-name",
    "job-printer-uri",
    "job-state",
    "job-state-reasons",
];

#[derive(Args)]
pub(crate) struct Queue {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// List queues on one explicit CUPS server; does not browse the network.
    Discover {
        #[arg(long)]
        server: String,
        #[arg(long)]
        tls: bool,
    },
    /// Read the configured queue's state and advertised capabilities.
    Status(Route),
    /// Ask CUPS to validate the one-copy job ticket without sending a document.
    Validate(Route),
    /// Read the spool job state for a recorded queue acceptance.
    Job(JournalJob),
    /// Cancel one recorded spool job, subject to the CUPS server's authorization.
    Cancel(JournalJob),
}

#[derive(Args)]
struct Route {
    #[arg(long)]
    routes: PathBuf,
    #[arg(long)]
    route: String,
}

#[derive(Args)]
struct JournalJob {
    #[arg(long)]
    journal: PathBuf,
    #[arg(long)]
    job_id: String,
}

impl Queue {
    pub fn run(self) -> Result<()> {
        if !cfg!(target_os = "linux") {
            return Err(io::Error::other("CUPS queue commands require Linux").into());
        }
        match self.action {
            Action::Discover { server, tls } => {
                if !cups_server(&server, tls) {
                    return Err(
                        io::Error::other("invalid explicit CUPS server or TLS policy").into(),
                    );
                }
                let mut request = Request::new(&server, tls, "/", ipp::GET_PRINTERS)?;
                request.user()?;
                request.requested(PRINTER_ATTRIBUTES)?;
                let response = request.send(&[])?;
                response.check(&[0, ipp::NOT_FOUND])?;
                stdout(&response.records(ipp::PRINTER, PRINTER_ATTRIBUTES))
            }
            Action::Status(route) => route.inspect(false),
            Action::Validate(route) => route.inspect(true),
            Action::Job(job) => job.inspect(false),
            Action::Cancel(job) => job.inspect(true),
        }
    }
}

impl Route {
    fn inspect(self, validate: bool) -> Result<()> {
        let routes: Routes = json_file(&self.routes)?;
        let profile = lookup(&routes, &self.route)?;
        profile.check_format(profile.format)?;
        let printer = Printer::from(&profile.destination)?;
        if validate {
            let mut request = printer.request(ipp::VALIDATE_JOB)?;
            print_ticket(&mut request, printer.mime)?;
            request.send(&[])?.check(&[0])?;
            stdout(&json!({"status": "ticket_validated", "route": self.route}))
        } else {
            let mut request = printer.request(ipp::GET_PRINTER_ATTRIBUTES)?;
            request.requested(PRINTER_ATTRIBUTES)?;
            let response = request.send(&[])?;
            response.check(&[0])?;
            let attributes = single(response.records(ipp::PRINTER, PRINTER_ATTRIBUTES))?;
            stdout(&json!({"route": self.route, "attributes": attributes}))
        }
    }
}

impl JournalJob {
    fn inspect(self, cancel: bool) -> Result<()> {
        let journal = Journal::read(&self.journal)?;
        let entry = journal.entry(&self.job_id)?;
        let Some(Outcome::Submitted {
            evidence:
                Evidence::QueueAccepted {
                    spool_id,
                    submission_id,
                },
        }) = &entry.outcome
        else {
            return Err(io::Error::other("job has no journaled queue acceptance").into());
        };
        if cancel && submission_id.is_none() {
            return Err(io::Error::other(
                "refusing to cancel a legacy queue record without a unique submission ID",
            )
            .into());
        }
        let title =
            submission_id.map_or_else(|| entry.job_id.clone(), |id| cups_title(&entry.job_id, id));
        let printer = Printer::from(&entry.destination)?;
        let number = cups_job_number(printer.queue, spool_id)
            .ok_or_else(|| io::Error::other("journaled job ID does not match its queue"))?;
        let mut request = printer.request(ipp::GET_JOB_ATTRIBUTES)?;
        request.attribute(ipp::INTEGER, "job-id", &number.to_be_bytes())?;
        request.requested(JOB_ATTRIBUTES)?;
        let response = request.send(&[])?;
        response.check(&[0])?;
        let attributes = single(response.records(ipp::JOB, JOB_ATTRIBUTES))?;
        let actual_queue = attributes
            .get("job-printer-uri")
            .and_then(Value::as_str)
            .and_then(|uri| uri.rsplit_once("/printers/"))
            .map(|(_, queue)| queue);
        if attributes.get("job-id").and_then(Value::as_u64) != Some(u64::from(number))
            || attributes.get("job-name").and_then(Value::as_str) != Some(&title)
            || !actual_queue.is_some_and(|name| name.eq_ignore_ascii_case(printer.queue))
        {
            return Err(io::Error::other(
                "CUPS job does not match the journaled ID, name and queue",
            )
            .into());
        }
        if cancel {
            let mut request = printer.request(ipp::CANCEL_JOB)?;
            request.attribute(ipp::INTEGER, "job-id", &number.to_be_bytes())?;
            request
                .send(&[])
                .and_then(|response| response.check(&[0]))
                .map_err(|error| io::Error::other(format!("cancellation unconfirmed: {error}")))?;
            stdout(&json!({"status": "cancel_accepted", "spool_id": spool_id}))
        } else {
            stdout(&json!({"spool_id": spool_id, "attributes": attributes}))
        }
    }
}

struct Printer<'a> {
    server: &'a str,
    queue: &'a str,
    tls: bool,
    mime: &'static str,
}

impl<'a> Printer<'a> {
    fn from(destination: &'a Destination) -> io::Result<Self> {
        let (server, queue, tls, raw) = match destination {
            Destination::CupsRaw { server, queue, tls } => (server, queue, *tls, true),
            Destination::CupsDriver { server, queue, tls } => (server, queue, *tls, false),
            _ => return Err(io::Error::other("this command requires a CUPS route")),
        };
        if !cups_address(server, queue, tls) {
            return Err(io::Error::other(
                "invalid explicit CUPS queue or TLS policy",
            ));
        }
        Ok(Self {
            server,
            queue,
            tls,
            mime: document_format(raw),
        })
    }

    fn request(&self, operation: u16) -> io::Result<Request> {
        let mut request = Request::new(
            self.server,
            self.tls,
            &format!("/printers/{}", self.queue),
            operation,
        )?;
        request.target()?;
        request.user()?;
        Ok(request)
    }
}

fn document_format(raw: bool) -> &'static str {
    if raw {
        "application/vnd.cups-raw"
    } else {
        "application/pdf"
    }
}

fn print_ticket(request: &mut Request, mime: &str) -> io::Result<()> {
    request.attribute(ipp::MIME, "document-format", mime.as_bytes())?;
    request.attribute(ipp::BOOLEAN, "ipp-attribute-fidelity", &[1])?;
    request.group(ipp::JOB);
    request.attribute(ipp::INTEGER, "copies", &1i32.to_be_bytes())
}

pub(super) fn print_ipps(
    server: &str,
    queue: &str,
    raw: bool,
    title: &str,
    bytes: &[u8],
) -> std::result::Result<String, spooler::PrintError> {
    use spooler::PrintError;
    let printer = Printer {
        server,
        queue,
        tls: true,
        mime: document_format(raw),
    };
    let mut request = printer.request(ipp::PRINT_JOB).map_err(PrintError::Open)?;
    request
        .attribute(ipp::NAME, "job-name", title.as_bytes())
        .map_err(PrintError::Open)?;
    print_ticket(&mut request, printer.mime).map_err(PrintError::Open)?;
    let response = request.send(bytes).map_err(PrintError::DeliveryUnknown)?;
    let job_id = response
        .accepted_job()
        .map_err(PrintError::DeliveryUnknown)?;
    Ok(format!("{queue}-{job_id}"))
}

fn single(mut records: Vec<Attributes>) -> Result<Attributes> {
    if records.len() != 1 {
        return Err(io::Error::other("CUPS did not return a single matching object").into());
    }
    Ok(records.remove(0))
}
