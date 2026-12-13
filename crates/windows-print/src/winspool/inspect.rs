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
const MAX_FETCHES: u8 = 3;

struct Reply {
    words: Vec<usize>,
    capacity: u32,
    copied: usize,
}

impl Reply {
    fn new(capacity: u32) -> io::Result<Self> {
        if capacity > MAX_REPLY {
            return Err(io::Error::other("unexpected Windows spooler response size"));
        }
        Ok(Self {
            // Unwritten space must not supply a string terminator.
            words: vec![usize::MAX; (capacity as usize).div_ceil(mem::size_of::<usize>())],
            capacity,
            copied: 0,
        })
    }

    fn fetch(
        mut request: impl FnMut(*mut u8, u32, &mut u32) -> io::Result<()>,
    ) -> io::Result<Self> {
        let mut reply = Self::new(0)?;
        let mut fetches_left = MAX_FETCHES;
        loop {
            let buffer = if reply.capacity == 0 {
                ptr::null_mut()
            } else {
                reply.words.as_mut_ptr().cast()
            };
            let mut needed = 0;
            match request(buffer, reply.capacity, &mut needed) {
                Ok(()) if needed <= reply.capacity => {
                    reply.copied = needed as usize;
                    return Ok(reply);
                }
                Ok(()) => return Err(io::Error::other("unexpected Windows spooler reply length")),
                Err(error)
                    if error.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER as i32)
                        && needed > reply.capacity
                        && fetches_left > 0 =>
                {
                    reply = Self::new(needed)?;
                    fetches_left -= 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn text(&self, address: *const u16) -> io::Result<Option<String>> {
        if address.is_null() {
            return Ok(None);
        }
        let start = self.words.as_ptr().addr();
        // The byte count copied need not be a prefix of the supplied buffer.
        // Strings can be packed at the far end of the full buffer.
        let capacity = self.capacity as usize;
        let even_offset = address
            .addr()
            .checked_sub(start)
            .filter(|offset| offset.is_multiple_of(mem::align_of::<u16>()) && *offset < capacity);
        let offset = even_offset.ok_or_else(|| {
            io::Error::other("Windows spooler returned an invalid string pointer")
        })?;
        let units = (capacity - offset) / mem::size_of::<u16>();
        // SAFETY: The pointer is derived from the initialized reply allocation.
        // The checked offset is u16-aligned, and the slice ends within that
        // allocation and the supplied buffer size. We never follow the raw pointer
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
    let mut count = 0;
    const _: () = assert!(mem::align_of::<usize>() >= mem::align_of::<PRINTER_INFO_4W>());
    let reply = Reply::fetch(|buffer, capacity, needed| {
        // SAFETY: Reply::fetch supplies a null, zero-length probe or a live,
        // aligned allocation writable for capacity bytes. Both counters are
        // writable. Null name and these flags query only OS-known queues.
        let result =
            unsafe { EnumPrintersW(flags, ptr::null(), 4, buffer, capacity, needed, &mut count) };
        spooler_result(result)
    })?;
    if count as usize > reply.copied / mem::size_of::<PRINTER_INFO_4W>() {
        return Err(io::Error::other("incomplete Windows spooler queue list"));
    }
    if count == 0 {
        return Ok(Vec::new());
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
                name: reply.text(record.pPrinterName)?.ok_or_else(|| {
                    io::Error::other("Windows spooler returned a queue with no name")
                })?,
                server: reply.text(record.pServerName)?,
                attributes: record.Attributes,
            })
        })
        .collect()
}

pub(crate) fn spool_job(queue: &str, id: NonZeroU32) -> io::Result<SpoolJob> {
    let queue = wide_name(queue)?;
    let printer = Printer::open(&queue)?;
    const _: () = assert!(mem::align_of::<usize>() >= mem::align_of::<JOB_INFO_1W>());
    let reply = Reply::fetch(|buffer, capacity, needed| {
        // SAFETY: The printer stays open. The size probe or aligned writable
        // buffer and writable output counter are provided by Reply::fetch.
        let result = unsafe { GetJobW(printer.handle, id.get(), 1, buffer, capacity, needed) };
        spooler_result(result)
    })?;
    if reply.copied < mem::size_of::<JOB_INFO_1W>() {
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
        status_text: reply.text(job.pStatus)?,
        spooler_total_pages: job.TotalPages,
        spooler_pages_printed: job.PagesPrinted,
    })
}

fn spooler_result(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_terminated_strings_inside_the_returned_buffer() {
        let mut reply = Reply::new(mem::size_of::<usize>() as u32 + 2).unwrap();
        let mut first_word = [0; mem::size_of::<usize>()];
        first_word[..2].copy_from_slice(&u16::from(b'A').to_ne_bytes());
        reply.words[0] = usize::from_ne_bytes(first_word);
        let text = reply.words.as_ptr().cast::<u16>();
        assert_eq!(reply.text(text).unwrap().as_deref(), Some("A"));
        let end = text.wrapping_add(reply.capacity as usize / 2);
        assert!(reply.text(end.wrapping_sub(1)).is_err()); // No terminator.
        assert!(reply.text(end).is_err()); // Only allocation padding remains.
        assert!(
            reply
                .text(text.cast::<u8>().wrapping_add(1).cast())
                .is_err()
        );
        assert_eq!(reply.text(ptr::null()).unwrap(), None);
    }

    #[test]
    fn refetches_after_growth_and_reads_text_past_the_copied_count() {
        let mut calls = Vec::new();
        let mut text = ptr::null();
        let reply = Reply::fetch(|buffer, capacity, needed| {
            calls.push(capacity);
            match capacity {
                0 | 16 => {
                    assert_eq!(buffer.is_null(), capacity == 0);
                    *needed = capacity + 16;
                    Err(io::Error::from_raw_os_error(
                        ERROR_INSUFFICIENT_BUFFER as i32,
                    ))
                }
                32 => {
                    // SAFETY: Reply::fetch supplied 32 aligned writable bytes.
                    // Simulate the spooler packing a string at the end.
                    unsafe {
                        let tail = buffer.add(28).cast::<u16>();
                        tail.write(u16::from(b'A'));
                        tail.add(1).write(0);
                        text = tail.cast_const();
                    }
                    *needed = 8;
                    Ok(())
                }
                _ => panic!("unexpected buffer size"),
            }
        })
        .unwrap();
        assert_eq!(calls, [0, 16, 32]);
        assert_eq!(reply.copied, 8);
        assert_eq!(reply.text(text).unwrap().as_deref(), Some("A"));
    }

    #[test]
    fn bounds_growing_replies_and_keeps_other_errors() {
        let mut calls = 0;
        let result = Reply::fetch(|_, capacity, needed| {
            calls += 1;
            *needed = capacity + 8;
            Err(io::Error::from_raw_os_error(
                ERROR_INSUFFICIENT_BUFFER as i32,
            ))
        });
        assert!(result.is_err());
        assert_eq!(calls, 1 + MAX_FETCHES);

        let missing_job = 2;
        let result = Reply::fetch(|_, capacity, needed| {
            *needed = capacity + 8;
            let error = if capacity == 0 {
                ERROR_INSUFFICIENT_BUFFER as i32
            } else {
                missing_job
            };
            Err(io::Error::from_raw_os_error(error))
        });
        assert_eq!(result.err().unwrap().raw_os_error(), Some(missing_job));
    }
}
