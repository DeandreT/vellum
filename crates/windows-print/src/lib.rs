//! Safe access to a named Windows spooler queue.
#![cfg(windows)]

use std::{error::Error, fmt, io, num::NonZeroU32};

mod raster;
pub use raster::Raster;

#[allow(unsafe_code)]
mod winspool;

#[derive(Debug)]
pub enum RawError {
    NotSubmitted(io::Error),
    DeliveryUnknown {
        job_id: Option<NonZeroU32>,
        source: io::Error,
    },
}

impl fmt::Display for RawError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSubmitted(error) => write!(f, "Windows queue did not receive a job: {error}"),
            Self::DeliveryUnknown { source, .. } => {
                write!(f, "Windows queue handoff may be incomplete: {source}")
            }
        }
    }
}

impl Error for RawError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NotSubmitted(source) | Self::DeliveryUnknown { source, .. } => Some(source),
        }
    }
}

/// Submit exactly one nonempty printer-ready document in RAW mode.
///
/// Success is a Windows spooler job ID. The result does not establish device
/// delivery or physical output. A possibly partial submission is never resent.
pub fn submit_raw(queue: &str, title: &str, bytes: &[u8]) -> Result<NonZeroU32, RawError> {
    winspool::submit_raw(queue, title, bytes)
}

/// Render one raster through the configured queue's Windows driver, one dot
/// per driver pixel. Refuses mismatched stock, resolution, or clipped marks.
pub fn submit_driver(
    queue: &str,
    title: &str,
    raster: &Raster<'_>,
) -> Result<NonZeroU32, RawError> {
    winspool::submit_driver(queue, title, raster)
}

#[derive(Debug)]
pub struct InstalledQueue {
    pub name: String,
    pub server: Option<String>,
    pub attributes: u32,
}

#[derive(Debug)]
pub struct SpoolJob {
    pub id: NonZeroU32,
    pub status_flags: u32,
    pub status_text: Option<String>,
    pub spooler_total_pages: u32,
    pub spooler_pages_printed: u32,
}

/// List the local and connected queues already known to Windows.
pub fn installed_queues() -> io::Result<Vec<InstalledQueue>> {
    winspool::inspect::installed_queues()
}

/// Read the Windows spooler's current report for one exact queue and job ID.
pub fn spool_job(queue: &str, id: NonZeroU32) -> io::Result<SpoolJob> {
    if !installed_queues()?
        .iter()
        .any(|installed| installed.name == queue)
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "queue is not installed or connected in Windows",
        ));
    }
    winspool::inspect::spool_job(queue, id)
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_invalid_arguments_before_opening_a_queue() {
        use super::{RawError, submit_raw};

        for (queue, title, payload) in [
            ("", "fixture", b"label".as_slice()),
            ("fixture\0other", "fixture", b"label".as_slice()),
            ("fixture", "title\0other", b"label".as_slice()),
            ("fixture", "title", b"".as_slice()),
        ] {
            assert!(matches!(
                submit_raw(queue, title, payload),
                Err(RawError::NotSubmitted(error)) if error.kind() == std::io::ErrorKind::InvalidInput
            ));
        }
    }
}
