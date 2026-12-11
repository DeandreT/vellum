use std::io;

// A top-down uncompressed GDI bitmap uses four bytes per source dot.
const MAX_PIXELS: usize = 16_000_000;

/// One grayscale sample per dot at the explicitly selected resolution.
pub struct Raster<'a> {
    width: i32,
    height: i32,
    dpi: i32,
    gray: &'a [u8],
}

pub(crate) struct Device {
    pub dpi_x: i32,
    pub dpi_y: i32,
    pub page_width: i32,
    pub page_height: i32,
    pub left: i32,
    pub top: i32,
    pub printable_width: i32,
    pub printable_height: i32,
}

pub(crate) struct PrintableRaster {
    pub width: i32,
    pub height: i32,
    pub bgra: Vec<u32>,
}

impl<'a> Raster<'a> {
    pub fn new(width: u32, height: u32, dpi: u16, gray: &'a [u8]) -> io::Result<Self> {
        let dots = u64::from(width) * u64::from(height);
        if dots == 0 || dots > MAX_PIXELS as u64 || dots != gray.len() as u64 || dpi == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid grayscale raster dimensions, length, or resolution",
            ));
        }
        // A positive dimension is at most the validated pixel count.
        Ok(Self {
            width: width as i32,
            height: height as i32,
            dpi: i32::from(dpi),
            gray,
        })
    }

    pub(crate) fn prepare(&self, device: Device) -> io::Result<PrintableRaster> {
        if device.dpi_x != self.dpi || device.dpi_y != self.dpi {
            return Err(io::Error::other(
                "driver resolution differs from the raster profile",
            ));
        }
        if self.width.abs_diff(device.page_width) > 1
            || self.height.abs_diff(device.page_height) > 1
        {
            return Err(io::Error::other(
                "driver page size differs from the raster profile",
            ));
        }
        if !(0..self.width).contains(&device.left)
            || !(0..self.height).contains(&device.top)
            || device.printable_width <= 0
            || device.printable_height <= 0
        {
            return Err(io::Error::other(
                "driver reported an invalid printable area",
            ));
        }
        let right = self
            .width
            .min(device.left.saturating_add(device.printable_width));
        let bottom = self
            .height
            .min(device.top.saturating_add(device.printable_height));
        let width = right - device.left;
        let height = bottom - device.top;
        let left = device.left as usize;
        let right = right as usize;
        let top = device.top as usize;
        let bottom = bottom as usize;
        let mut bgra = Vec::with_capacity(width as usize * height as usize);
        for (y, row) in self.gray.chunks_exact(self.width as usize).enumerate() {
            let kept = if (top..bottom).contains(&y) {
                left..right
            } else {
                0..0
            };
            if row[..kept.start]
                .iter()
                .chain(&row[kept.end..])
                .any(|&gray| gray != 255)
            {
                return Err(io::Error::other(
                    "raster has marks outside the driver's printable area",
                ));
            }
            for &gray in &row[kept] {
                bgra.push(u32::from_ne_bytes([gray, gray, gray, 0]));
            }
        }
        Ok(PrintableRaster {
            width,
            height,
            bgra,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> Device {
        Device {
            dpi_x: 300,
            dpi_y: 300,
            page_width: 4,
            page_height: 3,
            left: 1,
            top: 1,
            printable_width: 2,
            printable_height: 2,
        }
    }

    #[test]
    fn retains_dot_order_when_removing_unprintable_blank_margins() {
        let pixels = [255, 255, 255, 255, 255, 0, 127, 255, 255, 44, 220, 255];
        let raster = Raster::new(4, 3, 300, &pixels).unwrap();
        let prepared = raster.prepare(device()).unwrap();
        assert_eq!((prepared.width, prepared.height), (2, 2));
        assert_eq!(
            prepared
                .bgra
                .iter()
                .map(|pixel| pixel.to_ne_bytes())
                .collect::<Vec<_>>(),
            [
                [0, 0, 0, 0],
                [127, 127, 127, 0],
                [44, 44, 44, 0],
                [220, 220, 220, 0]
            ],
        );
    }

    #[test]
    fn refuses_to_scale_clip_or_accept_an_invalid_buffer() {
        let pixels = [0; 12];
        assert!(Raster::new(4, 3, 300, &pixels[..2]).is_err());
        assert!(
            Raster::new(4, 3, 300, &pixels)
                .unwrap()
                .prepare(device())
                .is_err()
        );
        let white = [255; 12];
        assert!(
            Raster::new(4, 3, 203, &white)
                .unwrap()
                .prepare(device())
                .is_err()
        );
        assert!(
            Raster::new(6, 2, 300, &white)
                .unwrap()
                .prepare(device())
                .is_err()
        );
    }
}
