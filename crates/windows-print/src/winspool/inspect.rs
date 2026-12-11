use std::{io, mem, num::NonZeroU32, ptr, slice};

use windows_sys::Win32::{
    Foundation::ERROR_INSUFFICIENT_BUFFER,
    Graphics::Printing::{
        EnumPrintersW, GetJobW, JOB_INFO_1W, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL,
        PRINTER_INFO_4W,
    },
};

use super::{Printer, wide_name};
use crate::{InstalledQueue, SpoolJob};

const MAX_REPLY: u32 = 8 * 1024 * 1024;

struct Reply {
    words: Vec<usize>,
    bytes: u32,
}

impl Reply {
    fn new(bytes: u32) -> io::Result<Self> {
        if !(1..=MAX_REPLY).contains(&bytes) {
            return Err(io::Error::other("unexpected Windows spooler response size"));
        }
        Ok(Self {
            words: vec![0; (bytes as usize).div_ceil(mem::size_of::<usize>())],
            bytes,
        })
    }

    fn text(&self, address: *const u16, used: usize) -> io::Result<Option<String>> {
        if address.is_null() {
            return Ok(None);
        }
        let start = self.words.as_ptr().addr();
        let even_offset = address.addr().checked_sub(start).filter(|offset| {
            offset.is_multiple_of(mem::align_of::<u16>())
                && *offset < used
                && used <= self.bytes as usize
        });
        let offset = even_offset.ok_or_else(|| {
            io::Error::other("Windows spooler returned an invalid string pointer")
        })?;
        let units = (used - offset) / mem::size_of::<u16>();
        // SAFETY: The pointer is derived from the initialized reply allocation.
        // The checked offset is u16-aligned, and the slice ends within that
        // allocation and the reported reply size. We never follow the raw pointer
        // returned by the spooler directly.
        let wide = unsafe {
            slice::from_raw_parts(
                self.words.as_ptr().cast::<u8>().add(offset).cast::<u16>(),
                units,
            )
        };
        let end = wide
            .iter()
            .position(|&unit| unit == 0)
            .ok_or_else(|| io::Error::other("Windows spooler string has no terminator"))?;
        String::from_utf16(&wide[..end])
            .map(Some)
            .map_err(io::Error::other)
    }
}

pub(crate) fn installed_queues() -> io::Result<Vec<InstalledQueue>> {
    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let mut needed = 0;
    let mut count = 0;
    // SAFETY: The output counters are valid. A null, zero-length buffer
    // requests the size; null name and these flags restrict lookup to installed
    // local queues and Windows-managed connections.
    let result = unsafe {
        EnumPrintersW(
            flags,
            ptr::null(),
            4,
            ptr::null_mut(),
            0,
            &mut needed,
            &mut count,
        )
    };
    if result != 0 && needed == 0 && count == 0 {
        return Ok(Vec::new());
    }
    check_probe(result)?;
    let mut reply = Reply::new(needed)?;
    // SAFETY: The reply allocation is aligned for PRINTER_INFO_4W, valid for
    // at least reply.bytes bytes, and remains live with both output counters.
    if unsafe {
        EnumPrintersW(
            flags,
            ptr::null(),
            4,
            reply.words.as_mut_ptr().cast(),
            reply.bytes,
            &mut needed,
            &mut count,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    const _: () = assert!(mem::align_of::<usize>() >= mem::align_of::<PRINTER_INFO_4W>());
    let used = needed as usize;
    if used > reply.bytes as usize || count as usize > used / mem::size_of::<PRINTER_INFO_4W>() {
        return Err(io::Error::other("incomplete Windows spooler queue list"));
    }
    // SAFETY: The OS filled level-4 records in an aligned allocation. The
    // checked count fits inside the returned response, and all fields have
    // pointer or integer types valid with their returned bit patterns.
    let records = unsafe {
        slice::from_raw_parts(
            reply.words.as_ptr().cast::<PRINTER_INFO_4W>(),
            count as usize,
        )
    };
    records
        .iter()
        .map(|record| {
            Ok(InstalledQueue {
                name: reply.text(record.pPrinterName, used)?.ok_or_else(|| {
                    io::Error::other("Windows spooler returned a queue with no name")
                })?,
                server: reply.text(record.pServerName, used)?,
                attributes: record.Attributes,
            })
        })
        .collect()
}

pub(crate) fn spool_job(queue: &str, id: NonZeroU32) -> io::Result<SpoolJob> {
    let queue = wide_name(queue)?;
    let printer = Printer::open(&queue)?;
    let mut needed = 0;
    // SAFETY: The printer is open; the null, zero-length buffer requests the
    // size for this job's level-1 record without applying any job changes.
    let result = unsafe { GetJobW(printer.handle, id.get(), 1, ptr::null_mut(), 0, &mut needed) };
    check_probe(result)?;
    let mut reply = Reply::new(needed)?;
    // SAFETY: This request has a live printer, writable buffer for reply.bytes
    // bytes, and a writable output counter.
    if unsafe {
        GetJobW(
            printer.handle,
            id.get(),
            1,
            reply.words.as_mut_ptr().cast(),
            reply.bytes,
            &mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    const _: () = assert!(mem::align_of::<usize>() >= mem::align_of::<JOB_INFO_1W>());
    let used = needed as usize;
    if !(mem::size_of::<JOB_INFO_1W>()..=reply.bytes as usize).contains(&used) {
        return Err(io::Error::other("incomplete Windows spooler job record"));
    }
    // SAFETY: The level-1 fixed record fits, is aligned, and contains only
    // integer and raw pointer fields. The optional status string is checked
    // separately before reading any of it.
    let job = unsafe { &*reply.words.as_ptr().cast::<JOB_INFO_1W>() };
    if job.JobId != id.get() {
        return Err(io::Error::other(
            "Windows spooler returned a different job ID",
        ));
    }
    Ok(SpoolJob {
        id,
        status_flags: job.Status,
        status_text: reply.text(job.pStatus, used)?,
        spooler_total_pages: job.TotalPages,
        spooler_pages_printed: job.PagesPrinted,
    })
}

fn check_probe(result: i32) -> io::Result<()> {
    if result == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_terminated_strings_inside_the_returned_buffer() {
        let mut reply = Reply::new(16).unwrap();
        let mut first_word = [0; mem::size_of::<usize>()];
        first_word[..2].copy_from_slice(&u16::from(b'A').to_ne_bytes());
        reply.words[0] = usize::from_ne_bytes(first_word);
        let text = reply.words.as_ptr().cast::<u16>();
        assert_eq!(reply.text(text, 4).unwrap().as_deref(), Some("A"));
        assert!(reply.text(text, 2).is_err());
        assert!(reply.text(text.wrapping_add(2), 4).is_err());
        assert!(
            reply
                .text(text.cast::<u8>().wrapping_add(1).cast(), 4)
                .is_err()
        );
        assert_eq!(reply.text(ptr::null(), 4).unwrap(), None);
    }
}
