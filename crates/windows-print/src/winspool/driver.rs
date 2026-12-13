use std::{io, mem, num::NonZeroU32, ptr};

use windows_sys::Win32::{
    Graphics::{
        Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDCW, DEVMODEW, DIB_RGB_COLORS, DM_COPIES,
            DM_OUT_BUFFER, DeleteDC, GetDeviceCaps, HDC, HORZRES, LOGPIXELSX, LOGPIXELSY,
            PHYSICALHEIGHT, PHYSICALOFFSETX, PHYSICALOFFSETY, PHYSICALWIDTH, RASTERCAPS,
            RC_DIBTODEV, SetDIBitsToDevice, VERTRES,
        },
        Printing::DocumentPropertiesW,
    },
    Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage},
    UI::WindowsAndMessaging::IDOK,
};

use super::{Printer, wide_name};
use crate::{Raster, RawError, raster::Device};

struct DriverContext {
    handle: HDC,
    active: bool,
}

impl Drop for DriverContext {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: This context owns the active document. Abort is best effort;
            // the OS may already have passed data to the backend.
            unsafe { AbortDoc(self.handle) };
        }
        // SAFETY: This context owns the CreateDCW handle. It is deleted exactly once.
        unsafe { DeleteDC(self.handle) };
    }
}

pub(crate) fn submit_driver(
    queue: &str,
    title: &str,
    raster: &Raster<'_>,
) -> Result<NonZeroU32, RawError> {
    let queue = wide_name(queue).map_err(RawError::NotSubmitted)?;
    let title = wide_name(title).map_err(RawError::NotSubmitted)?;
    let printer = Printer::open(&queue).map_err(RawError::NotSubmitted)?;
    let mut mode_storage = mode_buffer(&printer, &queue).map_err(RawError::NotSubmitted)?;
    let mode = mode_storage.as_mut_ptr().cast::<DEVMODEW>();
    // SAFETY: mode_buffer returned aligned initialized storage for a complete
    // DEVMODEW header. The mode remains live throughout use by GDI.
    let settings = unsafe { &*mode };
    if settings.dmFields & DM_COPIES == 0 {
        return Err(RawError::NotSubmitted(io::Error::other(
            "the driver did not report its configured copy count",
        )));
    }
    // SAFETY: This is a printer DEVMODE, with DM_COPIES set, so the printer
    // branch of this union provides dmCopies.
    if unsafe { settings.Anonymous1.Anonymous1.dmCopies } != 1 {
        return Err(RawError::NotSubmitted(io::Error::other(
            "configure the Windows driver queue to submit one copy",
        )));
    }
    let driver = windows_sys::w!("WINSPOOL");
    // SAFETY: The driver and queue names are terminated UTF-16; the settings
    // buffer contains the queue's full driver-generated DEVMODE.
    let handle = unsafe { CreateDCW(driver, queue.as_ptr(), ptr::null(), mode) };
    if handle.is_null() {
        return Err(RawError::NotSubmitted(io::Error::last_os_error()));
    }
    let mut context = DriverContext {
        handle,
        active: false,
    };
    let capability = |item| {
        // SAFETY: This is a live GDI context and all callers supply SDK indices.
        unsafe { GetDeviceCaps(context.handle, item) }
    };
    if capability(RASTERCAPS as i32) & RC_DIBTODEV as i32 == 0 {
        return Err(RawError::NotSubmitted(io::Error::other(
            "the Windows driver does not support direct raster transfer",
        )));
    }
    let output = raster
        .prepare(Device {
            dpi_x: capability(LOGPIXELSX as i32),
            dpi_y: capability(LOGPIXELSY as i32),
            page_width: capability(PHYSICALWIDTH as i32),
            page_height: capability(PHYSICALHEIGHT as i32),
            left: capability(PHYSICALOFFSETX as i32),
            top: capability(PHYSICALOFFSETY as i32),
            printable_width: capability(HORZRES as i32),
            printable_height: capability(VERTRES as i32),
        })
        .map_err(RawError::NotSubmitted)?;
    let document = DOCINFOW {
        cbSize: mem::size_of::<DOCINFOW>() as i32,
        lpszDocName: title.as_ptr(),
        lpszOutput: ptr::null(),
        lpszDatatype: ptr::null(),
        fwType: 0,
    };
    // SAFETY: The live context and document are valid. The title is a live,
    // terminated UTF-16 buffer; null output/data type use the driver-rendered path.
    let id = unsafe { StartDocW(context.handle, &document) };
    let job_id = u32::try_from(id)
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or_else(|| RawError::DeliveryUnknown {
            job_id: None,
            source: io::Error::other(format!("StartDocW failed with result {id}")),
        })?;
    context.active = true;
    let unknown = |message| RawError::DeliveryUnknown {
        job_id: Some(job_id),
        source: io::Error::other(message),
    };

    // SAFETY: StartDocW created a live document in this context.
    if unsafe { StartPage(context.handle) } <= 0 {
        return Err(unknown("the Windows driver did not start a page"));
    }
    let bitmap = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: output.width,
            biHeight: -output.height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: The context has an active page. The validated top-down BGRA
    // raster stores width * height initialized, DWORD-aligned pixels; no
    // palette or compressed data is read for this 32-bit BI_RGB header.
    let lines = unsafe {
        SetDIBitsToDevice(
            context.handle,
            0,
            0,
            output.width as u32,
            output.height as u32,
            0,
            0,
            0,
            output.height as u32,
            output.bgra.as_ptr().cast(),
            &bitmap,
            DIB_RGB_COLORS,
        )
    };
    if lines != output.height {
        return Err(unknown(
            "the Windows driver did not accept every raster scan line",
        ));
    }
    // SAFETY: StartPage succeeded and this page is still active.
    if unsafe { EndPage(context.handle) } <= 0 {
        return Err(unknown("the Windows driver did not finish the page"));
    }
    // SAFETY: This context owns the live document after its last page closed.
    if unsafe { EndDoc(context.handle) } <= 0 {
        return Err(unknown(
            "the Windows driver did not confirm the spool submission",
        ));
    }
    context.active = false;
    Ok(job_id)
}

fn mode_buffer(printer: &Printer, queue: &[u16]) -> io::Result<Vec<u32>> {
    const MAX_DEVMODE_BYTES: usize = 2 * u16::MAX as usize;
    const _: () = assert!(mem::align_of::<u32>() >= mem::align_of::<DEVMODEW>());

    // SAFETY: The printer is open and this queue string is NUL-terminated.
    // With mode zero, both optional buffers may be null; only size is queried.
    let bytes = unsafe {
        DocumentPropertiesW(
            ptr::null_mut(),
            printer.handle,
            queue.as_ptr(),
            ptr::null_mut(),
            ptr::null(),
            0,
        )
    };
    if !(mem::size_of::<DEVMODEW>()..=MAX_DEVMODE_BYTES).contains(&(bytes as usize)) {
        return Err(io::Error::other(
            "the Windows queue did not provide a valid driver mode size",
        ));
    }
    // Allocate space for the complete public and private DEVMODE areas (each
    // indexed by a u16 byte count), even if configuration changes after sizing.
    let mut storage = vec![0_u32; MAX_DEVMODE_BYTES.div_ceil(mem::size_of::<u32>())];
    let mode = storage.as_mut_ptr().cast::<DEVMODEW>();
    // SAFETY: The same live printer and queue are used with a writable buffer
    // large and aligned enough for the full DEVMODE. No settings are written
    // to the printer and no dialog is requested.
    let result = unsafe {
        DocumentPropertiesW(
            ptr::null_mut(),
            printer.handle,
            queue.as_ptr(),
            mode,
            ptr::null(),
            DM_OUT_BUFFER,
        )
    };
    if result != IDOK {
        return Err(io::Error::other(
            "the Windows queue did not provide its driver settings",
        ));
    }
    // SAFETY: This pointer is aligned and the full fixed header is initialized.
    let header = unsafe { &*mode };
    if usize::from(header.dmSize) < mem::size_of::<DEVMODEW>() {
        return Err(io::Error::other(
            "the driver settings lack a complete DEVMODE header",
        ));
    }
    Ok(storage)
}
