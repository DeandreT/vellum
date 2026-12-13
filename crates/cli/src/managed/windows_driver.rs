use ir::{Dpi, Length};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DriverProfile {
    pub queue: String,
    pub dpi: Dpi,
    pub width_mm: Length,
    pub height_mm: Length,
}

impl DriverProfile {
    pub fn valid(&self) -> bool {
        cfg!(windows)
            && !self.queue.trim().is_empty()
            && !self.queue.contains('\0')
            && self.width_mm > Length::ZERO
            && self.height_mm > Length::ZERO
    }
}

#[cfg(windows)]
impl DriverProfile {
    pub fn submit(&self, title: &str, bytes: &[u8]) -> super::Outcome {
        use std::{io, io::Cursor};
        use windows_print::{Raster, RawError};

        let submit = || -> Result<std::num::NonZeroU32, RawError> {
            let mut decoder = png::Decoder::new(Cursor::new(bytes));
            decoder.set_limits(png::Limits {
                bytes: ir::MAX_PIXELS,
            });
            let mut reader = decoder.read_info().map_err(png_not_submitted)?;
            let image = reader.info();
            let x = u32::try_from(self.width_mm.dots(self.dpi)).unwrap_or(0);
            let y = u32::try_from(self.height_mm.dots(self.dpi)).unwrap_or(0);
            let ppm = (f64::from(self.dpi.get()) / 25.4 * 1000.0).round() as u32;
            if image.width != x
                || image.height != y
                || image.color_type != png::ColorType::Grayscale
                || image.bit_depth != png::BitDepth::Eight
                || image.animation_control.is_some()
                || !image.pixel_dims.is_some_and(|pixels| {
                    pixels.unit == png::Unit::Meter && pixels.xppu == ppm && pixels.yppu == ppm
                })
            {
                return Err(RawError::NotSubmitted(io::Error::other(
                    "PNG must match the Windows driver's declared stock, DPI, and single grayscale page",
                )));
            }
            let size = u64::from(x) * u64::from(y);
            if size == 0 || size > ir::MAX_PIXELS as u64 {
                return Err(RawError::NotSubmitted(io::Error::other(
                    "driver raster exceeds supported dimensions",
                )));
            }
            let mut gray = vec![0; size as usize];
            reader.next_frame(&mut gray).map_err(png_not_submitted)?;
            let raster =
                Raster::new(x, y, self.dpi.get(), &gray).map_err(RawError::NotSubmitted)?;
            windows_print::submit_driver(&self.queue, title, &raster)
        };
        super::routes::windows_outcome(submit())
    }
}

#[cfg(windows)]
fn png_not_submitted(error: png::DecodingError) -> windows_print::RawError {
    windows_print::RawError::NotSubmitted(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        error,
    ))
}
