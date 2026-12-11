use std::{io, num::NonZeroU32, ptr};

use windows_sys::Win32::Graphics::Printing::{
    AbortPrinter, ClosePrinter, DOC_INFO_1W, EndDocPrinter, EndPagePrinter, OpenPrinterW,
    PRINTER_HANDLE, StartDocPrinterW, StartPagePrinter, WritePrinter,
};

use super::RawError;

mod driver;
pub(super) use driver::submit_driver;
pub(super) mod inspect;

struct Printer {
    handle: PRINTER_HANDLE,
    active: bool,
}

impl Drop for Printer {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: This handle owns the current job created by StartDocPrinterW.
            // Abort is best effort; some bytes may have been delivered already.
            unsafe { AbortPrinter(self.handle) };
        }
        // SAFETY: The handle was returned by OpenPrinterW, is owned exclusively
        // by this Printer, and is closed exactly once.
        unsafe { ClosePrinter(self.handle) };
    }
}

impl Printer {
    fn open(queue: &[u16]) -> io::Result<Self> {
        if queue.last() != Some(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "queue name must end in NUL",
            ));
        }
        let mut handle = PRINTER_HANDLE::default();
        // SAFETY: queue is NUL-terminated UTF-16, handle is a writable output slot,
        // and a null defaults pointer requests the spooler's standard access.
        if unsafe { OpenPrinterW(queue.as_ptr(), &mut handle, ptr::null()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            handle,
            active: false,
        })
    }
}

pub(super) fn submit_raw(queue: &str, title: &str, bytes: &[u8]) -> Result<NonZeroU32, RawError> {
    let queue = wide_name(queue).map_err(RawError::NotSubmitted)?;
    let mut title = wide_name(title).map_err(RawError::NotSubmitted)?;
    let size = u32::try_from(bytes.len())
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or_else(|| {
            RawError::NotSubmitted(io::Error::new(
                io::ErrorKind::InvalidInput,
                "RAW payload must contain between 1 and u32::MAX bytes",
            ))
        })?;
    let mut printer = Printer::open(&queue).map_err(RawError::NotSubmitted)?;
    let mut raw = [b'R' as u16, b'A' as u16, b'W' as u16, 0];
    let metadata = DOC_INFO_1W {
        pDocName: title.as_mut_ptr(),
        pOutputFile: ptr::null_mut(),
        pDatatype: raw.as_mut_ptr(),
    };
    // SAFETY: The printer handle is live. metadata points to the SDK level-1
    // structure with live, NUL-terminated writable strings. Null output means
    // the named queue's configured destination.
    let raw_id = unsafe { StartDocPrinterW(printer.handle, 1, &metadata) };
    let job_id = NonZeroU32::new(raw_id).ok_or_else(|| RawError::DeliveryUnknown {
        job_id: None,
        source: io::Error::last_os_error(),
    })?;
    printer.active = true;
    let unknown = |source| RawError::DeliveryUnknown {
        job_id: Some(job_id),
        source,
    };

    // SAFETY: The handle has an active job returned by StartDocPrinterW.
    if unsafe { StartPagePrinter(printer.handle) } == 0 {
        return Err(unknown(io::Error::last_os_error()));
    }
    let mut written = 0;
    // SAFETY: The job and its page are open. size is exactly bytes.len(),
    // both buffers outlive the call, and written is writable.
    if unsafe {
        WritePrinter(
            printer.handle,
            bytes.as_ptr().cast(),
            size.get(),
            &mut written,
        )
    } == 0
    {
        return Err(unknown(io::Error::last_os_error()));
    }
    if written != size.get() {
        return Err(unknown(io::Error::new(
            io::ErrorKind::WriteZero,
            format!("spooler reported {written} of {} bytes", size.get()),
        )));
    }
    // SAFETY: StartPagePrinter succeeded on this same handle, and the page is
    // still open.
    if unsafe { EndPagePrinter(printer.handle) } == 0 {
        return Err(unknown(io::Error::last_os_error()));
    }
    // SAFETY: The last page is closed and the printer owns this active job.
    if unsafe { EndDocPrinter(printer.handle) } == 0 {
        return Err(unknown(io::Error::last_os_error()));
    }
    printer.active = false;
    Ok(job_id)
}

fn wide_name(value: &str) -> io::Result<Vec<u16>> {
    if value.is_empty() || value.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "queue and document names must be nonempty and contain no NUL",
        ));
    }
    Ok(value.encode_utf16().chain([0]).collect())
}
