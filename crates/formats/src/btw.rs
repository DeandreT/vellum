//! Single-template Unicode archives. The two preview streams are
//! length-delimited and skipped. Only the object stream supplies label content.
mod appliance;
mod forms;
mod legacy;
pub use forms::BtwFormSources;
mod objects;
mod table;
#[cfg(test)]
mod tests;

use flate2::{Decompress, FlushDecompress, Status};

use crate::{FontMap, FormatError, Imported, InputFormat, ingest::Builder};

type Result<T> = std::result::Result<T, FormatError>;
const VERSION: u32 = 111055;
const MIL: f64 = 0.0254;
const SIGNATURE: &[u8] = b"\r\nBar Tender Format File\r\n";
const PAGE: &[u8] = b"\xff\xff\0\0\xff\xff\0\x01\0\0";
const WIDE: &[u8] = b"\xff\xfe\xff";

fn unsupported(location: &str, message: &str) -> FormatError {
    FormatError::parse(InputFormat::Btw, location, message)
}

fn jpeg(bytes: &[u8], builder: &mut Builder, location: &str) -> Result<ir::Content> {
    let (width, height, grayscale) = decode_jpeg(bytes, builder, location, false)?;
    builder.warn(
        "btw_jpeg",
        location,
        "Converted embedded JPEG to grayscale. Check artwork contrast before printing.",
    );
    Ok(ir::Content::Raster {
        width,
        height,
        grayscale,
    })
}

fn jpeg_color(
    bytes: &[u8],
    builder: &mut Builder,
    location: &str,
) -> Result<(ir::Content, u32, u32)> {
    let (width, height, rgb) = decode_jpeg(bytes, builder, location, true)?;
    let content = ir::Content::rgb_raster(width, height, rgb)
        .ok_or_else(|| unsupported(location, "The decoded JPEG exceeds the RGB artwork limit."))?;
    Ok((content, width, height))
}

fn decode_jpeg(
    bytes: &[u8],
    builder: &mut Builder,
    location: &str,
    color: bool,
) -> Result<(u32, u32, Vec<u8>)> {
    use zune_jpeg::{
        JpegDecoder,
        zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
    };
    let damaged = || {
        unsupported(
            location,
            "Corrupt, unsupported or oversized embedded JPEG. Replace it with a complete grayscale or RGB JPEG.",
        )
    };
    if !bytes.starts_with(&[255, 216]) || !bytes.ends_with(&[255, 217]) {
        return Err(damaged());
    }
    let options = DecoderOptions::default()
        .set_strict_mode(true)
        .set_max_width(8192)
        .set_max_height(8192)
        .jpeg_set_max_scans(32)
        .jpeg_set_out_colorspace(if color {
            ColorSpace::RGB
        } else {
            ColorSpace::Luma
        });
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().map_err(|_| damaged())?;
    let (width, height) = decoder.dimensions().ok_or_else(damaged)?;
    let pixels = width
        .checked_mul(height)
        .filter(|n| (1..=ir::MAX_PIXELS).contains(n))
        .ok_or_else(damaged)?;
    let size = pixels
        .checked_mul(if color { 3 } else { 1 })
        .ok_or_else(damaged)?;
    if !matches!(
        decoder.input_colorspace(),
        Some(ColorSpace::YCbCr | ColorSpace::Luma)
    ) || decoder.output_buffer_size() != Some(size)
    {
        return Err(damaged());
    }
    builder.reserve_raster(pixels as u64, location)?;
    let mut samples = vec![0; size];
    decoder.decode_into(&mut samples).map_err(|_| damaged())?;
    Ok((width as u32, height as u32, samples))
}

fn face_key<'a>(fonts: &'a FontMap, family: &'a str, bold: bool) -> &'a str {
    if bold && let Some((key, _)) = fonts.get_key_value(&format!("{family} Bold")) {
        return key;
    }
    family
}

fn embedded_font(builder: &mut Builder, fonts: &FontMap, family: &str) -> Result<ir::Sha256Digest> {
    let Some(crate::FontTarget::Embedded(font)) = fonts.get(family) else {
        return Err(FormatError::Migration {
            location: "font map".into(),
            message: format!(
                "Use Advanced mapping or --font-map to embed an outline font for {family:?}. This layout requires the font bytes, not a monospace substitution."
            ),
        });
    };
    let digest = font.digest().clone();
    if !builder.template.fonts.contains_key(&digest) {
        let used: usize = builder
            .template
            .fonts
            .values()
            .map(|f| f.bytes().len())
            .sum();
        require(used + font.bytes().len() <= ir::MAX_EMBEDDED_FONT_BYTES)?;
        crate::typography::validate_font(font.bytes())?;
        builder.template.fonts.insert(digest.clone(), font.clone());
        builder.template.schema_version = builder
            .template
            .schema_version
            .max(ir::TYPOGRAPHY_SCHEMA_VERSION);
        if font.linked_identity().is_some() {
            builder.warn("btw_font_linked", family,
                "Linked local face. SVG, HTML and PDF use 600 dpi glyph images. Check glyphs and spacing.");
        } else {
            builder.warn(
                "btw_font_embedded",
                family,
                "Embedded the selected outline font. Check the glyphs and spacing.",
            );
        }
    }
    Ok(digest)
}

fn invalid() -> FormatError {
    FormatError::parse(
        InputFormat::Btw,
        "archive",
        "Damaged or unsupported record. Choose an unprotected single-template design without scripts, counters or linked artwork.",
    )
}

fn require(condition: bool) -> Result<()> {
    condition.then_some(()).ok_or_else(invalid)
}

#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(count).ok_or_else(invalid)?;
        self.0 = rest;
        Ok(head)
    }

    fn expect(&mut self, value: &[u8]) -> Result<()> {
        require(self.take(value.len())? == value)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn word(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn dword(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn mils(&mut self) -> Result<f64> {
        Ok(f64::from(self.dword()? as i32) * MIL)
    }

    fn blob(&mut self) -> Result<&'a [u8]> {
        let size = self.dword()? as usize;
        self.take(size)
    }

    fn string(&mut self) -> Result<String> {
        self.expect(WIDE)?;
        let len = match self.byte()? {
            255 => self.word()?,
            short => u16::from(short),
        };
        require(len <= 4096)?;
        utf16(self.take(usize::from(len) * 2)?)
    }

    fn class(&mut self) -> Result<&'a [u8]> {
        self.expect(b"\xff\xff\x01\0")?;
        let n = self.word()?;
        self.take(usize::from(n))
    }

    fn empty_event(&mut self, name: &str) -> Result<()> {
        require(self.string()? == name && self.word()? == 0x8005)?;
        if !self.string()?.is_empty() {
            return Err(FormatError::parse(
                InputFormat::Btw,
                "actions",
                "Scripted actions cannot be imported. Remove them from a copy of the design.",
            ));
        }
        self.expect(&[255; 2])
    }
}

fn utf16(bytes: &[u8]) -> Result<String> {
    char::decode_utf16(
        bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]])),
    )
    .collect::<std::result::Result<_, _>>()
    .map_err(|_| invalid())
}

fn unpack(bytes: &[u8]) -> Result<(u32, Vec<u8>)> {
    if !bytes.starts_with(SIGNATURE) {
        return Err(FormatError::BarTenderBinary);
    }
    let header = bytes
        .iter()
        .take(65536)
        .position(|b| *b == 26)
        .ok_or_else(invalid)?;
    let mut input = Reader(&bytes[header + 1..]);
    let version = input.dword()?;
    if !matches!(version, VERSION | 113002 | 88734 | 88634) {
        return Err(FormatError::parse(
            InputFormat::Btw,
            "version",
            format!(
                "Unsupported .btw archive {version}. Choose a supported, unprotected single-template design."
            ),
        ));
    }
    let text = std::str::from_utf8(&bytes[..header]).map_err(|_| invalid())?;
    let suffix = format!("; ArchiveVersion={version}");
    require(
        text.lines()
            .any(|s| s.starts_with("Document: ") && s.ends_with(&suffix))
            && (text.contains("<Templates>1</Templates>")
                || (version == 88634 && !text.contains("<Templates>")))
            && text.ends_with("----\r\n"),
    )?;
    require(
        input.dword()? == 2
            && input.dword()? == 0
            && input.dword()? == version
            && input.dword()? == 100
            && input.dword()? == 10002,
    )?;
    input.string()?;
    require(input.dword()? == 0)?;
    for _ in 0..2 {
        let preview = input.blob()?;
        require(preview.starts_with(b"\x89PNG\r\n\x1a\n") && preview.ends_with(b"IEND\xaeB`\x82"))?;
    }
    input.expect(&[0, 1])?;
    // Require a completed zlib stream, including its checksum, with no trailer.
    let mut decoder = Decompress::new(true);
    let mut out = Vec::new();
    let mut buf = [0; 16384];
    loop {
        let (start, prior) = (decoder.total_in(), decoder.total_out());
        let status = decoder
            .decompress(&input.0[start as usize..], &mut buf, FlushDecompress::None)
            .map_err(|_| invalid())?;
        let n = (decoder.total_out() - prior) as usize;
        require(out.len() + n <= 16 * 1024 * 1024)?;
        out.extend_from_slice(&buf[..n]);
        if status == Status::StreamEnd {
            require(decoder.total_in() as usize == input.0.len())?;
            return Ok((version, out));
        }
        require(n != 0 || start != decoder.total_in())?;
    }
}

pub(super) fn import(bytes: &[u8], fonts: &FontMap) -> Result<Imported> {
    let (version, body) = unpack(bytes)?;
    if version != 88734
        && fonts
            .values()
            .any(|f| matches!(f, crate::FontTarget::Symbols(_)))
    {
        return Err(FormatError::Migration {
            location: "font map".into(),
            message: "No matching symbol objects in this layout.".into(),
        });
    }
    let mut r = Reader(&body);
    require(r.string()? == "BarTender" && r.string()? == "idbtlf")?;
    if version == 88634 {
        return appliance::import(&body, fonts);
    }
    if version == 113002 {
        return forms::import(&body, fonts);
    }
    if version == 88734 {
        return legacy::import(&body, fonts);
    }
    // Driver data is variable-length. Accept only a unique page header before
    // the first class, and one of the known page option layouts.
    let mut pages =
        r.0.windows(PAGE.len())
            .enumerate()
            .filter(|(_, w)| *w == PAGE);
    let pos = pages.next().ok_or_else(invalid)?.0;
    require(pages.next().is_none())?;
    r.take(pos)?;
    let mut page = r;
    page.take(PAGE.len() + 28)?;
    let (width, height) = (page.mils()?, page.mils()?);
    require(page.dword()? == 1 && page.dword()? == 1)?;
    let page_options = [1357, 1367, 1407]
        .into_iter()
        .find(|&size| {
            r.0.get(size..)
                .is_some_and(|tail| tail.starts_with(b"\xff\xff\x01\0\x0a\0FormatData"))
        })
        .ok_or_else(invalid)?;
    r.take(page_options)?;
    require(r.class()? == b"FormatData")?;
    let extended = page_options == 1407;
    r.take(if extended { 3416 } else { 3236 })?;
    r.empty_event("Procedures for All Events")?;
    r.empty_event("Functions and Subs")?;
    r.take(35)?;
    if !r.0.starts_with(&[1, 0, 0, 0]) {
        r.take(1)?;
    }
    require(r.dword()? == 1)?;
    let name = r.string()?;
    require(r.dword()? == 1 && r.string()?.is_empty() && r.dword()? == 0)?;
    r.expect(&[1, 2, 0, 0, 0])?;
    let count = r.word()?;
    require((1..=256).contains(&count))?;
    let mut builder = Builder::new(InputFormat::Btw, &name, width, height)?;
    // The single-sheet footer starts with the layer order, whose entries
    // reference the archive object IDs rather than the physical record order.
    let tail = if extended { 15893 } else { 15713 };
    let footer_len = tail + 32 + 2 + 2 * usize::from(count);
    let mut objects = Reader(r.take(r.0.len().checked_sub(footer_len).ok_or_else(invalid)?)?);
    require(r.word()? == count)?;
    let mut ids = Vec::new();
    for _ in 0..count {
        let id = r.word()?;
        require((2..0x8000).contains(&id) && !ids.contains(&id))?;
        ids.push(id);
    }
    r.expect(&[255; 6])?;
    r.take(26)?;
    require(r.0.len() == tail && r.class()? == b"BackgroundData")?;
    r.take(if extended { 7110 } else { 6894 })?;
    require(r.class()? == b"DialogData" && r.0.ends_with(b"\xff\xfe\xff\0\xff\xff\x01"))?;
    if objects.0.starts_with(b"\xff\xff\x01\0\x09\0TableData") {
        table::read(&mut objects, &mut builder, fonts, &ids)?;
    } else {
        objects::read(&mut objects, &mut builder, fonts, &ids)?;
    }
    require(objects.0.is_empty())?;
    builder.warn("btw_review", "Design", "Review positions, substituted text, grayscale artwork and barcode size with actual data. Printer settings, forms and external connections are not imported.");
    Ok(builder.finish())
}
