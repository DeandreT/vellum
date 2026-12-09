use expr::gs1::Gs1Data;
use ir::{Content, Dpi, Ink, MAX_PIXELS, Rotation, Symbology};

use super::{DeviceReader, LinearStyle, Origin, rotation, symbology, zpl::hex_bytes};
use crate::{
    FormatError, InputFormat,
    ingest::{mm, point},
    raster::from_packed,
};

pub(super) fn read(reader: &mut DeviceReader<'_>, bytes: &[u8]) -> Result<(), FormatError> {
    let format = reader.builder.format;
    let mut input = bytes;
    let mut line = 0;
    let mut printed = false;
    let mut cpcl_header = false;
    let mut cpcl_caption = false;
    let mut offset = 0.0;
    let mut direction = false;
    while !input.is_empty() {
        line += 1;
        if line > 100_000 {
            return Err(reader.builder.error(line, "too many thermal commands"));
        }
        input = input.trim_ascii_start();
        if input.is_empty() {
            break;
        }
        if printed {
            reader
                .builder
                .unsupported(line, "Commands after the first print job were omitted.");
            break;
        }
        let bitmap = if format == InputFormat::Epl {
            input.strip_prefix(b"GW")
        } else if format == InputFormat::Tspl {
            input.strip_prefix(b"BITMAP ")
        } else {
            None
        };
        if let Some(data) = bitmap {
            input = binary_bitmap(reader, data, line)?;
            continue;
        }
        let end = input
            .iter()
            .position(|b| matches!(b, b'\r' | b'\n'))
            .unwrap_or(input.len());
        let (command, tail) = input.split_at(end);
        input = tail;
        let decoded = match std::str::from_utf8(command) {
            Ok(text) => std::borrow::Cow::Borrowed(text),
            Err(_) => {
                reader.builder.warn(
                    "printer_encoding",
                    line,
                    "Decoded non-UTF-8 commands as Windows-1252.",
                );
                encoding_rs::WINDOWS_1252.decode(command).0
            }
        };
        let command = decoded.trim();
        let location = format!("line {line}");
        match format {
            InputFormat::Epl => printed = epl(reader, command, &location)?,
            InputFormat::Tspl => printed = tspl(reader, command, &location, &mut direction)?,
            InputFormat::Cpcl => {
                let mut options = Cpcl {
                    header: &mut cpcl_header,
                    caption: &mut cpcl_caption,
                    offset: &mut offset,
                };
                printed = cpcl(reader, command, &location, &mut options)?;
            }
            _ => {
                return Err(reader
                    .builder
                    .error(location, "invalid line-based printer dialect"));
            }
        }
    }
    if format == InputFormat::Cpcl && !cpcl_header {
        return Err(reader
            .builder
            .error("CPCL", "missing CPCL ! session header"));
    }
    if !printed {
        reader.builder.warn(
            "print_command",
            "label",
            "The file has no final print command.",
        );
    }
    if direction {
        let width = reader.builder.template.stock.width.mm();
        let height = reader.builder.template.stock.height.mm();
        for element in &mut reader.builder.template.elements {
            element.bounds.x = mm(width - element.bounds.x.mm())?;
            element.bounds.y = mm(height - element.bounds.y.mm())?;
            element.rotation = match element.rotation {
                Rotation::None => Rotation::Degree180,
                Rotation::Degree90 => Rotation::Degree270,
                Rotation::Degree180 => Rotation::None,
                Rotation::Degree270 => Rotation::Degree90,
            };
        }
    }
    Ok(())
}

#[derive(Clone)]
struct Arg {
    text: String,
    quoted: bool,
}

fn csv(source: &str) -> Result<Vec<Arg>, &'static str> {
    let mut args = Vec::new();
    let mut value = String::new();
    let mut quoted = false;
    let mut inside = false;
    let mut characters = source.chars().peekable();
    while let Some(c) = characters.next() {
        match c {
            '"' if inside => {
                if characters.peek() == Some(&'"') {
                    characters.next();
                    value.push('"');
                } else {
                    inside = false;
                }
            }
            '"' if value.trim().is_empty() && !quoted => {
                quoted = true;
                inside = true;
                value.clear();
            }
            '\\' if inside && matches!(characters.peek(), Some('"' | '\\')) => {
                if let Some(next) = characters.next() {
                    value.push(next);
                }
            }
            ',' if !inside => {
                let text = if quoted {
                    std::mem::take(&mut value)
                } else {
                    value.trim().to_owned()
                };
                args.push(Arg { text, quoted });
                value.clear();
                quoted = false;
            }
            c if inside || !quoted => value.push(c),
            c if !c.is_whitespace() => return Err("unexpected token after quoted parameter"),
            _ => (),
        }
    }
    if inside {
        return Err("unterminated quoted parameter");
    }
    let text = if quoted {
        value
    } else {
        value.trim().to_owned()
    };
    args.push(Arg { text, quoted });
    Ok(args)
}

struct Args<'a> {
    values: Vec<Arg>,
    format: InputFormat,
    location: &'a str,
}

impl<'a> Args<'a> {
    fn csv(format: InputFormat, location: &'a str, source: &str) -> Result<Self, FormatError> {
        let values = csv(source).map_err(|m| FormatError::parse(format, location, m))?;
        Ok(Self {
            values,
            format,
            location,
        })
    }

    fn words(format: InputFormat, location: &'a str, source: &str, count: usize) -> Self {
        let mut rest = source.trim_start();
        let mut values = Vec::new();
        for _ in 0..count {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let (word, tail) = rest.split_at(end);
            values.push(Arg {
                text: word.to_owned(),
                quoted: false,
            });
            rest = tail.trim_start();
        }
        if !rest.is_empty() {
            values.push(Arg {
                text: rest.to_owned(),
                quoted: true,
            });
        }
        Self {
            values,
            format,
            location,
        }
    }

    fn error(&self, message: impl ToString) -> FormatError {
        FormatError::parse(self.format, self.location, message)
    }

    fn raw(&self, index: usize) -> &str {
        self.values.get(index).map_or("", |p| p.text.as_str())
    }

    fn n(&self, index: usize) -> Result<f64, FormatError> {
        self.raw(index)
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(|| self.error(format!("invalid number in parameter {}", index + 1)))
    }

    fn n_or(&self, index: usize, default: f64) -> Result<f64, FormatError> {
        if self.raw(index).is_empty() {
            Ok(default)
        } else {
            self.n(index)
        }
    }

    fn text(&self, index: usize) -> Option<&str> {
        self.values
            .get(index)
            .filter(|p| p.quoted)
            .map(|p| p.text.as_str())
    }

    fn at(&self, index: usize, rotation: Rotation) -> Result<Origin, FormatError> {
        Ok(Origin {
            x: self.n(index)?,
            y: self.n(index + 1)?,
            rotation,
            reverse: false,
        })
    }

    fn rotation(&self, index: usize, degrees: bool) -> Result<Rotation, FormatError> {
        let n = self.n(index)?;
        let turns = if degrees { n / 90.0 } else { n };
        rotation(turns as i32)
            .filter(|_| turns.fract() == 0.0)
            .ok_or_else(|| self.error("rotation must be a quarter-turn"))
    }

    fn physical(&self, index: usize, default_mm: bool) -> Result<f64, FormatError> {
        let source = self.raw(index).trim();
        let lower = source.to_ascii_lowercase();
        let (number, scale) = if let Some(value) = lower.strip_suffix("mm") {
            (value, 1.0)
        } else if let Some(value) = lower.strip_suffix("in") {
            (value, 25.4)
        } else if let Some(value) = lower.strip_suffix('"') {
            (value, 25.4)
        } else {
            (lower.as_str(), if default_mm { 1.0 } else { 25.4 })
        };
        number
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(|n| n * scale)
            .ok_or_else(|| self.error("invalid physical size"))
    }
}

fn binary_bitmap<'a>(
    reader: &mut DeviceReader<'_>,
    source: &'a [u8],
    line: usize,
) -> Result<&'a [u8], FormatError> {
    let tspl = reader.builder.format == InputFormat::Tspl;
    let fields = if tspl { 5 } else { 4 };
    let mut offset = 0;
    let mut args = Vec::new();
    for i in 0..fields {
        let length = source[offset..]
            .iter()
            .position(|b| *b == b',' || matches!(b, b'\r' | b'\n'))
            .ok_or_else(|| reader.builder.error(line, "truncated bitmap header"))?;
        let end = offset + length;
        let delimiter = source[end];
        if delimiter != b',' && (tspl || i + 1 != fields) {
            return Err(reader
                .builder
                .error(line, "invalid bitmap header delimiter"));
        }
        let text =
            std::str::from_utf8(&source[offset..end]).map_err(|e| reader.builder.error(line, e))?;
        args.push(Arg {
            text: text.trim().to_owned(),
            quoted: false,
        });
        offset = end
            + if source[end..].starts_with(b"\r\n") {
                2
            } else {
                1
            };
    }
    let location = format!("line {line}");
    let args = Args {
        values: args,
        format: reader.builder.format,
        location: &location,
    };
    let x = args.n(0)?;
    let y = args.n(1)?;
    let width = args.raw(2).parse::<usize>().map_err(|e| args.error(e))?;
    let height = args.raw(3).parse::<usize>().map_err(|e| args.error(e))?;
    let size = width
        .checked_mul(height)
        .filter(|size| (1..=MAX_PIXELS / 8).contains(size))
        .ok_or_else(|| args.error("bitmap exceeds the supported size"))?;
    let (payload, rest) = source[offset..]
        .split_at_checked(size)
        .ok_or_else(|| args.error("truncated binary bitmap"))?;
    if tspl && !matches!(args.raw(4), "0" | "1" | "2") {
        return Err(args.error("unknown TSPL bitmap mode"));
    }
    let reverse = tspl && args.raw(4) == "2";
    reader.builder.reserve_raster(size as u64 * 8, &location)?;
    let content = from_packed(width, payload, true).map_err(|m| args.error(m))?;
    if tspl && args.raw(4) == "1" {
        reader
            .builder
            .unsupported(line, "OR bitmap mode was reconstructed as overwrite.");
    }
    let page_width = reader.builder.template.stock.width.mm() * crate::scene::dot_scale(reader.dpi);
    let visible_width = ((width * 8) as f64).min((page_width - x).max(1.0).round());
    let mut content = content;
    if visible_width < (width * 8) as f64
        && let Content::Raster {
            width, grayscale, ..
        } = &mut content
    {
        let cutoff = visible_width as usize;
        *grayscale = grayscale
            .chunks_exact(*width as usize)
            .flat_map(|row| row[..cutoff].iter().copied())
            .collect();
        *width = cutoff as u32;
    }
    reader.push(
        Origin {
            x,
            y,
            reverse,
            ..Origin::default()
        },
        visible_width,
        height as f64,
        content,
    )?;
    Ok(rest)
}

fn epl(reader: &mut DeviceReader<'_>, command: &str, location: &str) -> Result<bool, FormatError> {
    let (tag, raw) = if let Some(arguments) = command.strip_prefix("LO") {
        ("LO", arguments)
    } else {
        command.split_at_checked(1).unwrap_or((command, ""))
    };
    let format = InputFormat::Epl;
    match tag {
        "N" if raw.is_empty() => reader.builder.template.elements.clear(),
        "q" => {
            let args = Args::csv(format, location, raw)?;
            reader.width(reader.physical(args.n(0)?))?;
        }
        "Q" => {
            let args = Args::csv(format, location, raw)?;
            reader.height(reader.physical(args.n(0)?))?;
            reader.builder.template.stock.gap = mm(reader.physical(args.n_or(1, 0.0)?))?;
            if args.n_or(2, 0.0)? != 0.0 {
                reader
                    .builder
                    .unsupported(location, "Nonzero gap offset was omitted.");
            }
        }
        "A" => {
            let args = Args::csv(format, location, raw)?;
            let Some(text) = args.text(7) else {
                reader
                    .builder
                    .unsupported(location, "EPL variable or unquoted text was not evaluated.");
                return Ok(false);
            };
            let font = font_size(reader, location, args.raw(3));
            let mut origin = args.at(0, args.rotation(2, false)?)?;
            origin.reverse = args.raw(6) == "R";
            let v = args.n(5)?;
            reader.text(origin, text, font * v, args.n(4)? / v, None)?;
        }
        "B" => {
            let args = Args::csv(format, location, raw)?;
            let Some(sym) = symbology(format, args.raw(3)) else {
                reader.builder.unsupported(
                    location,
                    format!("Unsupported EPL barcode type '{}'.", args.raw(3)),
                );
                return Ok(false);
            };
            let Some(text) = args.text(8) else {
                reader.builder.unsupported(
                    location,
                    "EPL barcode variable or unquoted value was not evaluated.",
                );
                return Ok(false);
            };
            check_ratio(reader, location, sym, args.n(4)?, args.n(5)?);
            read_barcode(
                reader,
                args.at(0, args.rotation(2, false)?)?,
                text,
                LinearStyle {
                    symbology: sym,
                    module: args.n(4)?,
                    height: args.n(6)?,
                    caption: args.raw(7) == "B",
                },
                location,
            )?;
        }
        "LO" => {
            let args = Args::csv(format, location, raw)?;
            reader.rectangle(
                args.at(0, Rotation::None)?,
                args.n(2)?,
                args.n(3)?,
                0.0,
                true,
                Ink::Black,
            )?;
        }
        "X" => {
            let args = Args::csv(format, location, raw)?;
            let origin = args.at(0, Rotation::None)?;
            border(
                reader,
                origin,
                args.n(3)? - origin.x,
                args.n(4)? - origin.y,
                args.n(2)?,
            )?;
        }
        "P" if raw.is_empty() || raw.as_bytes()[0].is_ascii_digit() => {
            if !matches!(raw, "" | "1" | "1,1") {
                reader.builder.warn(
                    "copies_omitted",
                    location,
                    "Print quantity was omitted from the template.",
                );
            }
            return Ok(true);
        }
        _ => reader.builder.unsupported(
            location,
            format!("EPL command '{command}' was not applied."),
        ),
    }
    Ok(false)
}

fn tspl(
    reader: &mut DeviceReader<'_>,
    command: &str,
    location: &str,
    direction: &mut bool,
) -> Result<bool, FormatError> {
    let (tag, raw) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    let args = Args::csv(InputFormat::Tspl, location, raw.trim_start())?;
    match tag.to_ascii_uppercase().as_str() {
        "SIZE" => {
            let mm = args
                .values
                .iter()
                .any(|arg| arg.text.trim_end().to_ascii_lowercase().ends_with("mm"));
            reader.width(args.physical(0, mm)?)?;
            reader.height(args.physical(1, mm)?)?;
        }
        "GAP" => {
            let mm_units = args
                .values
                .iter()
                .any(|arg| arg.text.trim_end().to_ascii_lowercase().ends_with("mm"));
            reader.builder.template.stock.gap = mm(args.physical(0, mm_units)?)?;
            if !args.raw(1).is_empty() && args.physical(1, mm_units)? != 0.0 {
                reader
                    .builder
                    .unsupported(location, "Nonzero gap offset was omitted.");
            }
        }
        "DIRECTION" => {
            *direction = args.n(0)? == 1.0;
            if !matches!(args.raw(0), "0" | "1") || !matches!(args.raw(1), "" | "0") {
                reader.builder.unsupported(
                    location,
                    "Unsupported direction or printer mirroring option.",
                );
            }
        }
        "CLS" => reader.builder.template.elements.clear(),
        "TEXT" => {
            let text_index = args.values.len() - 1;
            let Some(text) = args.text(text_index).filter(|_| text_index >= 6) else {
                reader
                    .builder
                    .unsupported(location, "TSPL text expression was not evaluated.");
                return Ok(false);
            };
            if text_index != 6 {
                reader
                    .builder
                    .unsupported(location, "Extended TEXT alignment and styles were omitted.");
            }
            let font = font_size(reader, location, args.raw(2));
            let v = args.n(5)?;
            reader.text(
                args.at(0, args.rotation(3, true)?)?,
                text,
                font * v,
                args.n(4)? / v,
                None,
            )?;
        }
        "BARCODE" => {
            let Some(sym) = symbology(InputFormat::Tspl, args.raw(2)) else {
                reader.builder.unsupported(
                    location,
                    format!("Unsupported TSPL barcode type '{}'.", args.raw(2)),
                );
                return Ok(false);
            };
            let Some(text) = args.text(8) else {
                reader
                    .builder
                    .unsupported(location, "TSPL barcode expression was not evaluated.");
                return Ok(false);
            };
            if !matches!(args.raw(4), "0" | "1") {
                reader
                    .builder
                    .unsupported(location, "Caption alignment was approximated.");
            }
            check_ratio(reader, location, sym, args.n(6)?, args.n(7)?);
            read_barcode(
                reader,
                args.at(0, args.rotation(5, true)?)?,
                text,
                LinearStyle {
                    symbology: sym,
                    module: args.n(6)?,
                    height: args.n(3)?,
                    caption: args.raw(4) != "0",
                },
                location,
            )?;
        }
        "QRCODE" | "DMATRIX" => {
            let index = args.values.len() - 1;
            let Some(text) = args.text(index).filter(|_| index >= 4) else {
                reader
                    .builder
                    .unsupported(location, "Matrix payload expression was not evaluated.");
                return Ok(false);
            };
            let qr = tag.eq_ignore_ascii_case("QRCODE");
            let (rotation, module) = if qr {
                if index < 6 {
                    return Err(args.error("incomplete QRCODE parameters"));
                }
                if args.raw(2) != "M"
                    || args.raw(4) != "A"
                    || args.values[6..index].iter().any(|arg| arg.text != "M2")
                {
                    reader.builder.unsupported(location, "QR error level, model, mask or input mode was normalized to automatic Model 2 / M.");
                }
                (args.rotation(5, true)?, args.n(3)?)
            } else {
                let mut module = 3.0;
                for option in &args.values[4..index] {
                    if let Some(raw) = option.text.strip_prefix(['x', 'X']) {
                        module = raw
                            .parse()
                            .map_err(|_| args.error("invalid DataMatrix module size"))?;
                    } else {
                        reader.builder.unsupported(
                            location,
                            "Forced DataMatrix options were normalized to automatic ECC200.",
                        );
                    }
                }
                (Rotation::None, module)
            };
            let symbology = if qr {
                Symbology::Qr
            } else {
                Symbology::DataMatrix
            };
            reader.barcode(
                args.at(0, rotation)?,
                text,
                LinearStyle {
                    symbology,
                    module,
                    height: 0.0,
                    caption: false,
                },
                None,
                location,
            )?;
        }
        "BAR" => reader.rectangle(
            args.at(0, Rotation::None)?,
            args.n(2)?,
            args.n(3)?,
            0.0,
            true,
            Ink::Black,
        )?,
        "BOX" => {
            let origin = args.at(0, Rotation::None)?;
            if !args.raw(5).is_empty() {
                reader
                    .builder
                    .unsupported(location, "Box corner radius was omitted.");
            }
            border(
                reader,
                origin,
                args.n(2)? - origin.x,
                args.n(3)? - origin.y,
                args.n(4)?,
            )?;
        }
        "PRINT" => {
            if !matches!(raw, "1" | "1,1") {
                reader.builder.warn(
                    "copies_omitted",
                    location,
                    "Print quantity was omitted from the template.",
                );
            }
            return Ok(true);
        }
        _ => reader.builder.unsupported(
            location,
            format!("TSPL command '{tag}' was not evaluated or applied."),
        ),
    }
    Ok(false)
}

struct Cpcl<'a> {
    header: &'a mut bool,
    caption: &'a mut bool,
    offset: &'a mut f64,
}

fn cpcl(
    reader: &mut DeviceReader<'_>,
    command: &str,
    location: &str,
    state: &mut Cpcl<'_>,
) -> Result<bool, FormatError> {
    let (tag, data) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    let format = InputFormat::Cpcl;
    let words = |count| Args::words(format, location, data, count);
    let origin = |args: &Args<'_>, index, rotation| {
        args.at(index, rotation).map(|o| Origin {
            x: o.x + *state.offset,
            ..o
        })
    };
    if !*state.header && tag != "!" {
        return Err(reader
            .builder
            .error(location, "CPCL requires a leading ! session header"));
    }
    match tag {
        "!" if !*state.header => {
            let args = words(5);
            *state.offset = args.n(0)?;
            let xdpi = args.raw(1).parse::<u16>().map_err(|e| args.error(e))?;
            let ydpi = args.raw(2).parse::<u16>().map_err(|e| args.error(e))?;
            if xdpi != ydpi {
                return Err(
                    args.error("different horizontal and vertical resolution is unsupported")
                );
            }
            let target = match (xdpi, reader.dpi.get()) {
                (200, 203) => 203,
                _ => xdpi,
            };
            reader.dpi = Dpi::try_from(target)?;
            reader.height(reader.physical(args.n(3)?))?;
            if args.n(4)? != 1.0 {
                reader.builder.warn(
                    "copies_omitted",
                    location,
                    "Print quantity was omitted from the template.",
                );
            }
            *state.header = true;
        }
        "PAGE-WIDTH" | "PW" => reader.width(reader.physical(words(1).n(0)?))?,
        "TEXT" | "T" | "T90" | "T180" | "T270" | "TEXT90" | "TEXT180" | "TEXT270" => {
            let args = words(4);
            let rotation = if tag.ends_with("270") {
                Rotation::Degree90
            } else if tag.ends_with("180") {
                Rotation::Degree180
            } else if tag.ends_with("90") {
                Rotation::Degree270
            } else {
                Rotation::None
            };
            let font = match args.raw(0) {
                "0" => 16.0,
                "4" => 48.0,
                "7" => 24.0,
                other => font_size(reader, location, other),
            };
            if !matches!(args.raw(1), "0") {
                reader.builder.unsupported(
                    location,
                    "CPCL font size index was approximated with the resident default.",
                );
            }
            reader.text(origin(&args, 2, rotation)?, args.raw(4), font, 1.0, None)?;
        }
        "BARCODE-TEXT" | "BT" => {
            *state.caption = !data.trim().eq_ignore_ascii_case("OFF");
            if *state.caption {
                reader.builder.warn(
                    "cpcl_caption",
                    location,
                    "Device barcode caption metrics were approximated.",
                );
            }
        }
        "BARCODE" | "B" | "VBARCODE" | "VB" => {
            let args = words(6);
            let Some(symbology) = symbology(format, args.raw(0)) else {
                reader.builder.unsupported(
                    location,
                    format!("Unsupported CPCL barcode type '{}'.", args.raw(0)),
                );
                return Ok(false);
            };
            let rotation = if tag.starts_with('V') {
                Rotation::Degree270
            } else {
                Rotation::None
            };
            let module = args.n(1)?;
            check_ratio(
                reader,
                location,
                symbology,
                module,
                module * args.n(2)? / 10.0,
            );
            read_barcode(
                reader,
                origin(&args, 4, rotation)?,
                args.raw(6),
                LinearStyle {
                    symbology,
                    module,
                    height: args.n(3)?,
                    caption: *state.caption,
                },
                location,
            )?;
        }
        "LINE" | "L" => {
            let args = words(5);
            let mut origin = origin(&args, 0, Rotation::None)?;
            let mut dx = args.n(2)? + *state.offset - origin.x;
            let mut dy = args.n(3)? - origin.y;
            let thickness = args.n(4)?;
            // CPCL axis-aligned strokes start at the supplied top/left edge
            // and include the endpoint dot. IR strokes follow a centerline.
            if dy == 0.0 {
                origin.x += dx.min(0.0);
                origin.y += thickness / 2.0;
                dx = dx.abs() + 1.0;
            } else if dx == 0.0 {
                origin.y += dy.min(0.0);
                origin.x += thickness / 2.0;
                dy = dy.abs() + 1.0;
            }
            let content = Content::Line {
                end: point(reader.physical(dx), reader.physical(dy))?,
                stroke: mm(reader.physical(thickness))?,
            };
            reader.push(origin, dx.abs().max(1.0), dy.abs().max(1.0), content)?;
        }
        "BOX" => {
            let args = words(5);
            let origin = origin(&args, 0, Rotation::None)?;
            border(
                reader,
                origin,
                args.n(2)? + *state.offset - origin.x,
                args.n(3)? - origin.y,
                args.n(4)?,
            )?;
        }
        "EG" | "EXPANDED-GRAPHICS" => {
            let args = words(4);
            let width = args.raw(0).parse::<usize>().map_err(|e| args.error(e))?;
            let height = args.raw(1).parse::<usize>().map_err(|e| args.error(e))?;
            let bytes = hex_bytes(args.raw(4).as_bytes()).map_err(|m| args.error(m))?;
            if width.checked_mul(height) != Some(bytes.len()) {
                return Err(args.error("graphics length mismatch"));
            }
            reader
                .builder
                .reserve_raster(bytes.len() as u64 * 8, location)?;
            let content = from_packed(width, &bytes, false).map_err(|m| args.error(m))?;
            reader.push(
                origin(&args, 2, Rotation::None)?,
                (width * 8) as f64,
                height as f64,
                content,
            )?;
        }
        "FORM" | "LEFT" => (),
        "PRINT" => return Ok(true),
        _ => reader
            .builder
            .unsupported(location, format!("CPCL command '{tag}' was not applied.")),
    }
    Ok(false)
}

fn read_barcode(
    reader: &mut DeviceReader<'_>,
    origin: Origin,
    text: &str,
    style: LinearStyle,
    location: &str,
) -> Result<(), FormatError> {
    if style.symbology == Symbology::Gs1128
        && !text.starts_with('(')
        && !reader.tokens.keys().any(|t| text.contains(t))
    {
        let data = Gs1Data::parse_wire(text).map_err(|e| reader.builder.error(location, e))?;
        reader.barcode(origin, &data.hri(), style, None, location)
    } else {
        reader.barcode(origin, text, style, None, location)
    }
}

fn border(
    reader: &mut DeviceReader<'_>,
    origin: Origin,
    width: f64,
    height: f64,
    stroke: f64,
) -> Result<(), FormatError> {
    if 2.0 * stroke >= width.min(height) {
        reader.rectangle(origin, width, height, 0.0, true, Ink::Black)
    } else {
        reader.rectangle(
            origin.translate(stroke / 2.0, stroke / 2.0),
            width - stroke,
            height - stroke,
            stroke,
            false,
            Ink::Black,
        )
    }
}

fn check_ratio(
    reader: &mut DeviceReader<'_>,
    location: &str,
    symbology: Symbology,
    narrow: f64,
    wide: f64,
) {
    let ratio = match symbology {
        Symbology::Code39 => 2.0,
        Symbology::Itf14 => 3.0,
        _ => return,
    };
    if wide != narrow * ratio {
        reader
            .builder
            .unsupported(location, "Wide-to-narrow ratio was normalized.");
    }
}

fn font_size(reader: &mut DeviceReader<'_>, location: &str, font: &str) -> f64 {
    match font {
        "1" => 12.0,
        "2" => 20.0,
        "3" => 24.0,
        "4" => 32.0,
        "5" => 48.0,
        "6" if reader.builder.format == InputFormat::Tspl => 27.0,
        "7" if reader.builder.format == InputFormat::Tspl => 48.0,
        "8" if reader.builder.format == InputFormat::Tspl => 20.0,
        _ => {
            reader.builder.warn(
                "device_font",
                location,
                format!("Printer font '{font}' was approximated."),
            );
            24.0
        }
    }
}
