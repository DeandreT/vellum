use std::io::Read;

use base64::{Engine, engine::general_purpose::STANDARD};
use expr::gs1::{Gs1Data, SEPARATOR};
use flate2::read::ZlibDecoder;
use ir::{Align, Content, Ink, MAX_PIXELS, Rotation, Symbology};

use super::{DeviceReader, LinearStyle, Origin};
use crate::{FormatError, InputFormat, raster::from_packed};

struct FieldBlock {
    width: f64,
    max_lines: usize,
    align: Align,
}

struct Field {
    origin: Origin,
    baseline: bool,
    height: f64,
    width: Option<f64>,
    block: Option<FieldBlock>,
    hex: Option<u8>,
    number: Option<String>,
    data: Option<Vec<u8>>,
    barcode: Option<Barcode>,
    graphic: Option<Content>,
    box_spec: Option<BoxSpec>,
    unsupported: bool,
}

struct Barcode {
    style: LinearStyle,
    mode: String,
}

struct BoxSpec {
    width: f64,
    height: f64,
    stroke: f64,
    ink: Ink,
}

impl Field {
    fn new(height: f64, width: Option<f64>, rotation: Rotation) -> Self {
        Self {
            origin: Origin {
                rotation,
                ..Origin::default()
            },
            baseline: false,
            height,
            width,
            block: None,
            hex: None,
            number: None,
            data: None,
            barcode: None,
            graphic: None,
            box_spec: None,
            unsupported: false,
        }
    }

    fn pending(&self) -> bool {
        self.data.is_some()
            || self.number.is_some()
            || self.box_spec.is_some()
            || self.graphic.is_some()
    }
}

pub(super) fn read(
    reader: &mut DeviceReader<'_>,
    bytes: &[u8],
    review: bool,
) -> Result<(), FormatError> {
    let format = reader.builder.format;
    if !bytes.windows(3).any(|window| window == b"^XA") {
        let guidance = if format == InputFormat::Prn {
            "capture is not a Zebra ZPL job; select a Zebra ZPL driver and Print to File again"
        } else {
            "missing ^XA format start"
        };
        return Err(reader.builder.error("ZPL", guidance));
    }
    let initial_stock = reader.builder.template.stock;
    let mut opened = false;
    let mut closed = false;
    let mut count = 0;
    let mut position = 0;
    let mut size = (30.0, None);
    let mut module = 2.0;
    let mut wide_ratio = 3.0;
    let mut bar_height = 100.0;
    let mut default_rotation = Rotation::None;
    let mut home = (0.0, 0.0);
    let mut utf8 = false;
    let mut field = Field::new(size.0, size.1, default_rotation);
    while position < bytes.len() {
        let Some(start) = bytes[position..]
            .iter()
            .position(|b| matches!(b, b'^' | b'~'))
            .map(|i| i + position)
        else {
            if bytes[position..].iter().any(|b| !b.is_ascii_whitespace()) {
                reader.builder.unsupported(
                    position,
                    "Non-ZPL bytes after the command stream were omitted.",
                );
            }
            break;
        };
        if bytes[position..start]
            .iter()
            .any(|b| !b.is_ascii_whitespace())
        {
            reader.builder.unsupported(
                position,
                "Non-command bytes outside ZPL fields were omitted.",
            );
        }
        let header_end = start + 3;
        let Some(command) = bytes.get(start..header_end) else {
            return Err(reader.builder.error(start, "truncated ZPL command"));
        };
        let next = if command == b"^FX" {
            bytes[header_end..]
                .windows(3)
                .position(|b| b == b"^FS")
                .map(|n| n + header_end)
        } else {
            bytes[header_end..]
                .iter()
                .position(|b| matches!(b, b'^' | b'~'))
                .map(|n| n + header_end)
        }
        .unwrap_or(bytes.len());
        let raw = &bytes[header_end..next];
        let ascii = std::str::from_utf8(raw).unwrap_or_default().trim();
        // Only indices 0 through 7 are command parameters. Fields and graphic
        // payloads can contain arbitrarily many commas; they use raw/ascii.
        let params: Vec<_> = ascii.split(',').take(8).map(str::trim).collect();
        let label = format!("{} at byte {start}", String::from_utf8_lossy(command));
        let param = |index: usize| params.get(index).copied().unwrap_or_default();
        let num = |index: usize, default: f64| {
            let value = param(index);
            if value.is_empty() {
                return Ok(default);
            }
            value
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| {
                    FormatError::parse(
                        format,
                        &label,
                        format!("invalid numeric parameter {}", index + 1),
                    )
                })
        };
        let orient = |part: &str| match part {
            "" => Ok(default_rotation),
            "N" => Ok(Rotation::None),
            "R" => Ok(Rotation::Degree90),
            "I" => Ok(Rotation::Degree180),
            "B" => Ok(Rotation::Degree270),
            _ => Err(FormatError::parse(
                format,
                &label,
                "invalid ZPL field orientation",
            )),
        };
        position = next;
        if command == b"^XA" {
            if opened {
                return Err(reader.builder.error(&label, "nested ^XA"));
            }
            if closed {
                reader.builder.unsupported(
                    &label,
                    "Additional ZPL formats were omitted; only the first label is imported.",
                );
                break;
            }
            opened = true;
            continue;
        }
        if !opened {
            reader
                .builder
                .unsupported(&label, "Command outside the label format was omitted.");
            continue;
        }
        count += 1;
        if count > 100_000 {
            return Err(if review {
                FormatError::InputTooLarge
            } else {
                reader.builder.error(&label, "too many commands")
            });
        }
        match command {
            b"^XZ" => {
                if field.pending() {
                    reader
                        .builder
                        .warn("missing_fs", &label, "Opened field was completed at ^XZ.");
                    finish(reader, field, utf8, home, &label)?;
                    field = Field::new(size.0, size.1, default_rotation);
                }
                closed = true;
                opened = false;
            }
            b"^FS" => {
                let next = Field::new(size.0, size.1, default_rotation);
                finish(
                    reader,
                    std::mem::replace(&mut field, next),
                    utf8,
                    home,
                    &label,
                )?;
            }
            // A missing first parameter isn't evidence of physical stock.
            // Review restores the seed (supplied size or placeholder) while
            // legacy imports retain the existing 812/1218-dot convention.
            b"^PW" if review && param(0).is_empty() => {
                reader.builder.template.stock.width = initial_stock.width;
                reader.has_width = false;
            }
            b"^PW" => reader.width(reader.physical(num(0, 812.0)?))?,
            b"^LL" => {
                if review && param(0).is_empty() {
                    reader.builder.template.stock.height = initial_stock.height;
                    reader.has_height = false;
                } else {
                    reader.height(reader.physical(num(0, 1218.0)?))?;
                }
                if !param(1).is_empty() {
                    reader.builder.warn(
                        "zpl_media",
                        &label,
                        "The label-length media override is device configuration.",
                    );
                }
            }
            b"^LH" => home = (num(0, 0.0)?, num(1, 0.0)?),
            b"^FO" | b"^FT" => {
                if field.pending() {
                    if field.graphic.is_some()
                        && field.data.is_none()
                        && field.number.is_none()
                        && field.box_spec.is_none()
                    {
                        reader.builder.warn(
                            "missing_fs",
                            &label,
                            "Graphic field without ^FS was completed before the next field.",
                        );
                        let next = Field::new(size.0, size.1, default_rotation);
                        finish(
                            reader,
                            std::mem::replace(&mut field, next),
                            utf8,
                            home,
                            &label,
                        )?;
                    } else {
                        return Err(reader.builder.error(&label, "previous field has no ^FS"));
                    }
                }
                field.origin.x = num(0, 0.0)?;
                field.origin.y = num(1, 0.0)?;
                field.baseline = command == b"^FT";
                if !matches!(param(2), "" | "0") {
                    reader
                        .builder
                        .unsupported(&label, "Non-left field justification was not applied.");
                }
            }
            b"^FR" => field.origin.reverse = true,
            b"^FW" => {
                default_rotation = orient(param(0))?;
                field.origin.rotation = default_rotation;
                if !matches!(param(1), "" | "0") {
                    reader
                        .builder
                        .unsupported(&label, "Non-left default justification was not applied.");
                }
            }
            b"^FX" => (),
            b"^FH" => {
                field.hex = Some(
                    raw.first()
                        .copied()
                        .filter(|b| !b.is_ascii_whitespace())
                        .unwrap_or(b'_'),
                )
            }
            b"^FN" => {
                let number = param(0);
                if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(reader.builder.error(&label, "^FN requires a field number"));
                }
                field.number = Some(number.to_owned());
                if !param(1).is_empty() {
                    reader.builder.warn(
                        "zpl_field_name",
                        &label,
                        "The printer prompt was omitted; the binding uses the numeric field ID.",
                    );
                }
            }
            b"^FD" => {
                field.data = Some(
                    raw.strip_suffix(b"\r\n")
                        .or_else(|| raw.strip_suffix(b"\n"))
                        .unwrap_or(raw)
                        .to_vec(),
                )
            }
            b"^FB" => {
                let width = num(0, 0.0)?;
                let max_lines = num(1, 1.0)?;
                let spacing = num(2, 0.0)?;
                let hanging = num(4, 0.0)?;
                if width < 0.0 || !(1.0..=9999.0).contains(&max_lines) {
                    return Err(reader.builder.error(&label, "invalid ^FB block geometry"));
                }
                if spacing != 0.0 {
                    reader.builder.unsupported(
                        &label,
                        "Field block line spacing was normalized to Vellum line height.",
                    );
                }
                if hanging != 0.0 {
                    reader
                        .builder
                        .unsupported(&label, "Field block hanging indent was omitted.");
                }
                let align = match param(3) {
                    "" | "L" => Align::Left,
                    "C" => Align::Center,
                    "R" => Align::Right,
                    "J" => {
                        reader
                            .builder
                            .unsupported(&label, "Justified ^FB alignment was normalized to left.");
                        Align::Left
                    }
                    _ => {
                        reader.builder.unsupported(
                            &label,
                            "Unsupported ^FB alignment was normalized to left.",
                        );
                        Align::Left
                    }
                };
                field.block = Some(FieldBlock {
                    width,
                    max_lines: max_lines.round() as usize,
                    align,
                });
            }
            cmd if cmd.starts_with(b"^A")
                && (cmd[2].is_ascii_uppercase() || cmd[2].is_ascii_digit() || cmd[2] == b'@') =>
            {
                if cmd != b"^A0" {
                    reader.builder.warn(
                        "zpl_font",
                        &label,
                        "Printer-resident font was mapped to the Vellum text style.",
                    );
                }
                let (default_h, ratio) =
                    resident_font_cell(cmd[2]).map_or((size.0, 0.6), |(h, w)| (h, w / h));
                let (orientation, height) = if param(0) == "0" {
                    ("", "")
                } else {
                    param(0).split_at_checked(1).unwrap_or(("", ""))
                };
                field.origin.rotation = orient(orientation)?;
                let parsed_height = if height.is_empty() {
                    num(1, default_h)?
                } else {
                    height
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .ok_or_else(|| reader.builder.error(&label, "invalid font height"))?
                };
                field.height = if parsed_height > 0.0 {
                    parsed_height
                } else {
                    default_h
                };
                let parsed_width = if height.is_empty() {
                    num(2, field.height * ratio)?
                } else {
                    num(1, field.height * ratio)?
                };
                field.width = Some(if parsed_width > 0.0 {
                    parsed_width
                } else {
                    field.height * ratio
                });
            }
            b"^CF" => {
                if !matches!(param(0), "" | "0") {
                    reader.builder.warn(
                        "zpl_font",
                        &label,
                        "Printer-resident font was mapped to the Vellum text style.",
                    );
                }
                size = (num(1, size.0)?, Some(num(2, size.0 * 0.6)?));
                field.height = size.0;
                field.width = size.1;
            }
            b"^BY" => {
                module = num(0, 2.0)?;
                wide_ratio = num(1, 3.0)?;
                bar_height = num(2, bar_height)?;
                if !matches!(param(1), "" | "2" | "2.0" | "3" | "3.0") {
                    reader.builder.unsupported(
                        &label,
                        "Custom wide-to-narrow ratios are normalized to the Vellum encoder.",
                    );
                }
            }
            b"^BC" | b"^BQ" | b"^BX" | b"^B3" | b"^BE" | b"^BU" => {
                field.origin.rotation = orient(param(0))?;
                let (symbology, m, height, caption, mode) = match command {
                    b"^BC" => {
                        if param(3) == "Y" || param(4) == "Y" {
                            reader.builder.unsupported(&label, "Above-symbol caption or device UCC check-digit insertion was omitted.");
                        }
                        (
                            Symbology::Code128,
                            module,
                            num(1, bar_height)?,
                            param(2) != "N",
                            param(5),
                        )
                    }
                    b"^BQ" => {
                        if !matches!(param(1), "" | "2") {
                            reader
                                .builder
                                .unsupported(&label, "QR Model 1 was normalized to Model 2.");
                        }
                        (Symbology::Qr, num(2, 3.0)?, 0.0, false, "")
                    }
                    b"^BX" => {
                        if (!matches!(param(2), "" | "200"))
                            || options_present(&params, &[3, 4, 5, 7])
                        {
                            reader.builder.unsupported(&label, "DataMatrix ECC, forced geometry, formatting or aspect options were normalized to automatic ECC200.");
                        }
                        (Symbology::DataMatrix, num(1, 3.0)?, 0.0, false, param(6))
                    }
                    b"^B3" => {
                        if param(1) == "Y" {
                            field.unsupported = true;
                            reader.builder.unsupported(
                                &label,
                                "Code 39 with a device-generated check character was omitted.",
                            );
                        }
                        if param(4) == "Y" {
                            reader.builder.unsupported(
                                &label,
                                "Above-barcode caption was normalized to below the barcode.",
                            );
                        }
                        if wide_ratio != 2.0 {
                            reader.builder.unsupported(
                                &label,
                                "Code 39 wide-to-narrow ratio was normalized to 2:1.",
                            );
                        }
                        (
                            Symbology::Code39,
                            module,
                            num(2, bar_height)?,
                            param(3) != "N",
                            "",
                        )
                    }
                    _ => {
                        if param(3) == "Y" {
                            reader.builder.unsupported(
                                &label,
                                "Above-barcode caption was normalized to below the barcode.",
                            );
                        }
                        (
                            if command == b"^BE" {
                                Symbology::Ean13
                            } else {
                                Symbology::Upca
                            },
                            module,
                            num(1, bar_height)?,
                            param(2) != "N",
                            "",
                        )
                    }
                };
                field.barcode = Some(Barcode {
                    style: LinearStyle {
                        symbology,
                        module: m,
                        height,
                        caption,
                    },
                    mode: mode.to_owned(),
                });
            }
            b"^GB" => {
                let stroke = num(2, 1.0)?;
                if !matches!(param(4), "" | "0") {
                    reader
                        .builder
                        .unsupported(&label, "Rounded ^GB corners were squared.");
                }
                field.box_spec = Some(BoxSpec {
                    width: num(0, 1.0)?.max(stroke),
                    height: num(1, 1.0)?.max(stroke),
                    stroke,
                    ink: if param(3) == "W" {
                        Ink::White
                    } else {
                        Ink::Black
                    },
                });
            }
            b"^GF" if matches!(param(0), "" | "A") => {
                let size = num(2, 0.0)?;
                let stride = num(3, 0.0)?;
                let data = ascii.splitn(5, ',').nth(4).unwrap_or_default();
                if review && size > (MAX_PIXELS / 8) as f64 {
                    return Err(ir::Invalid::RasterBudget.into());
                }
                if size < 1.0
                    || size > (MAX_PIXELS / 8) as f64
                    || stride < 1.0
                    || stride > size
                    || size.fract() != 0.0
                    || stride.fract() != 0.0
                {
                    return Err(reader.builder.error(&label, "invalid graphic dimensions"));
                }
                // reserve_raster's only failure is the cumulative pixel cap;
                // malformed RLE, Z64 or row dimensions below are still Parse.
                if let Err(error) = reader.builder.reserve_raster(size as u64 * 8, &label) {
                    return Err(if review {
                        ir::Invalid::RasterBudget.into()
                    } else {
                        error
                    });
                }
                let payload = graphic(data, size as usize, stride as usize)
                    .map_err(|m| reader.builder.error(&label, m))?;
                field.graphic = Some(
                    from_packed(stride as usize, &payload, false)
                        .map_err(|m| reader.builder.error(&label, m))?,
                );
            }
            b"^GF" => reader.builder.unsupported(
                &label,
                "Only ASCII ^GFA (hex, run-length or Z64) graphics are imported.",
            ),
            b"^CI" => {
                utf8 = param(0) == "28";
                if !matches!(param(0), "" | "0" | "27" | "28") || options_present(&params, &[1, 2])
                {
                    reader.builder.unsupported(
                        &label,
                        "Character set/remapping approximated as UTF-8 or Windows-1252.",
                    );
                }
            }
            b"^PQ" if matches!(param(0), "" | "1") && !options_present(&params, &[1, 2, 3, 4]) => {}
            b"^CC" | b"~CC" | b"^CT" | b"~CT" | b"^CD" | b"~CD" => {
                return Err(reader.builder.error(
                    &label,
                    "printer command/control/delimiter changes are unsupported",
                ));
            }
            _ => {
                if command.starts_with(b"^B") || command.starts_with(b"^A") {
                    field.unsupported = true;
                }
                reader
                    .builder
                    .unsupported(&label, "Command was not applied.");
            }
        }
    }
    if !closed {
        return Err(reader.builder.error("ZPL", "missing ^XZ format end"));
    }
    Ok(())
}

fn resident_font_cell(font: u8) -> Option<(f64, f64)> {
    Some(match font {
        b'A' => (9.0, 5.0),
        b'B' => (11.0, 7.0),
        b'C' | b'D' => (18.0, 10.0),
        b'E' => (28.0, 15.0),
        b'F' => (26.0, 13.0),
        b'G' => (60.0, 40.0),
        b'H' => (21.0, 13.0),
        b'P' => (20.0, 18.0),
        b'Q' => (28.0, 24.0),
        b'R' => (35.0, 31.0),
        b'S' => (40.0, 35.0),
        b'T' => (48.0, 42.0),
        b'U' => (59.0, 53.0),
        b'V' => (80.0, 71.0),
        _ => return None,
    })
}

fn wrap_field_block(text: &str, width: f64, max_lines: usize, size: f64) -> (String, bool) {
    let text = text
        .strip_suffix(r"\&")
        .unwrap_or(text)
        .replace(r"\&", "\n");
    let max_chars = if width > 0.0 && size > 0.0 {
        Some((width / (size * 0.62)).floor().max(1.0) as usize)
    } else {
        None
    };
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let Some(limit) = max_chars else {
            lines.push(paragraph.to_owned());
            continue;
        };
        if paragraph.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut current_len = 0;
        for word in paragraph.split_ascii_whitespace() {
            let word_len = word.chars().count();
            if current_len > 0 && current_len + 1 + word_len <= limit {
                current.push(' ');
                current.push_str(word);
                current_len += 1 + word_len;
                continue;
            }
            if current_len > 0 {
                lines.push(std::mem::take(&mut current));
                current_len = 0;
            }
            if word_len <= limit {
                current.push_str(word);
                current_len = word_len;
            } else {
                let mut chars = word.chars();
                loop {
                    let chunk: String = chars.by_ref().take(limit).collect();
                    let len = chunk.chars().count();
                    if len == 0 {
                        break;
                    }
                    if len == limit {
                        lines.push(chunk);
                    } else {
                        current = chunk;
                        current_len = len;
                    }
                }
            }
        }
        if current_len > 0 || lines.is_empty() {
            lines.push(current);
        }
    }
    let truncated = lines.len() > max_lines;
    lines.truncate(max_lines);
    (lines.join("\n"), truncated)
}

fn options_present(params: &[&str], positions: &[usize]) -> bool {
    positions
        .iter()
        .any(|&index| params.get(index).is_some_and(|v| !v.is_empty()))
}

fn finish(
    reader: &mut DeviceReader<'_>,
    field: Field,
    utf8: bool,
    home: (f64, f64),
    location: &str,
) -> Result<(), FormatError> {
    if field.unsupported {
        return Ok(());
    }
    let mut origin = Origin {
        x: field.origin.x + home.0,
        y: field.origin.y + home.1,
        ..field.origin
    };
    if let Some(spec) = field.box_spec {
        origin.rotation = Rotation::None;
        if field.baseline {
            origin = origin.translate(0.0, -spec.height);
        }
        let fill = spec.stroke * 2.0 >= spec.height.min(spec.width);
        if fill {
            reader.rectangle(origin, spec.width, spec.height, 0.0, true, spec.ink)?;
        } else {
            reader.rectangle(
                origin.translate(spec.stroke / 2.0, spec.stroke / 2.0),
                spec.width - spec.stroke,
                spec.height - spec.stroke,
                spec.stroke,
                false,
                spec.ink,
            )?;
        }
        return Ok(());
    }
    if let Some(graphic @ Content::Raster { width, height, .. }) = field.graphic {
        origin.rotation = Rotation::None;
        if field.baseline {
            origin = origin.translate(0.0, -f64::from(height));
        }
        reader.push(origin, f64::from(width), f64::from(height), graphic)?;
        return Ok(());
    }
    if field.data.is_none() && field.number.is_none() {
        return Ok(());
    }
    let bytes = decode_hex_field(&field.data.unwrap_or_default(), field.hex);
    let text = if utf8 || bytes.is_ascii() {
        String::from_utf8(bytes).map_err(|e| reader.builder.error(location, e))?
    } else {
        reader.builder.warn(
            "zpl_codepage",
            location,
            "Decoded printer text using Windows-1252; printer code page may differ.",
        );
        encoding_rs::WINDOWS_1252.decode(&bytes).0.into_owned()
    };
    if let Some(mut barcode) = field.barcode {
        if field.baseline {
            origin = origin.translate(0.0, -barcode.style.height);
        }
        let binding = field.number.as_deref();
        let data = barcode_data(reader, &mut barcode, &text, binding, location)?;
        if let Some(data) = data {
            reader.barcode_placed(
                origin,
                &data,
                barcode.style,
                !field.baseline,
                binding,
                location,
            )?;
        }
    } else {
        if field.baseline {
            origin = origin.translate(0.0, -field.height);
        }
        let horizontal = field.width.unwrap_or(field.height * 0.62) / (field.height * 0.62);
        if (horizontal - 1.0).abs() > 0.1 {
            reader.builder.warn(
                "zpl_font_width",
                location,
                "Device glyph width affects imported bounds; glyphs use the Vellum text style.",
            );
        }
        let (text, box_width, align) = if let Some(block) = field.block {
            let dynamic =
                field.number.is_some() || reader.tokens.keys().any(|token| text.contains(token));
            let text = if dynamic {
                if block.max_lines > 1 && block.width > 0.0 {
                    reader.builder.warn(
                        "zpl_fb_dynamic",
                        location,
                        "Dynamic ^FB word wrapping is not recomputed at render time.",
                    );
                }
                text
            } else {
                let (wrapped, truncated) =
                    wrap_field_block(&text, block.width, block.max_lines, field.height);
                if truncated {
                    reader.builder.warn(
                        "zpl_fb_truncated",
                        location,
                        "Field block text exceeded ^FB maximum line count and was truncated.",
                    );
                }
                wrapped
            };
            (
                text,
                (block.width > 0.0).then_some(block.width),
                block.align,
            )
        } else {
            (text, None, Align::Left)
        };
        reader.text_in_box(
            origin,
            &text,
            field.height,
            horizontal,
            box_width,
            align,
            !field.baseline,
            field.number.as_deref(),
        )?;
    }
    Ok(())
}

fn barcode_data(
    reader: &mut DeviceReader<'_>,
    barcode: &mut Barcode,
    text: &str,
    binding: Option<&str>,
    location: &str,
) -> Result<Option<String>, FormatError> {
    match barcode.style.symbology {
        Symbology::Qr => {
            if text.is_empty() && binding.is_some() {
                return Ok(Some(String::new()));
            }
            let Some((switch, data)) = text.split_once(',') else {
                return Err(reader
                    .builder
                    .error(location, "expected QR field switch (e.g. MA,)"));
            };
            if switch != "MA" {
                reader.builder.unsupported(
                    location,
                    "QR error level or non-automatic field input was normalized to automatic M.",
                );
            }
            Ok(Some(data.to_owned()))
        }
        Symbology::DataMatrix => {
            let marker = if barcode.mode.is_empty() {
                "_"
            } else {
                barcode.mode.as_str()
            };
            if text.contains(marker) {
                reader.builder.unsupported(
                    location,
                    "DataMatrix field escapes were not interpreted; object was omitted.",
                );
                return Ok(None);
            }
            Ok(Some(text.to_owned()))
        }
        Symbology::Code128 => {
            let normalized = text
                .strip_prefix(">;")
                .or_else(|| text.strip_prefix(">:"))
                .or_else(|| text.strip_prefix(">9"))
                .unwrap_or(text);
            if let Some(wire) = normalized
                .strip_prefix(">8")
                .or_else(|| normalized.strip_prefix(SEPARATOR))
                .or_else(|| (barcode.mode == "D").then_some(normalized))
            {
                barcode.style.symbology = Symbology::Gs1128;
                if binding.is_some() || reader.tokens.keys().any(|token| wire.contains(token)) {
                    if wire.starts_with('(') || wire.is_empty() || reader.tokens.contains_key(wire)
                    {
                        return Ok(Some(wire.to_owned()));
                    }
                    reader.builder.unsupported(location, "Mapped GS1 data must use parenthesized identifiers or a single token for the complete payload.");
                    return Ok(None);
                }
                let wire = wire.replace(">8", "\u{1d}");
                let data = if wire.starts_with('(') {
                    Gs1Data::parse_hri(&wire)
                } else {
                    Gs1Data::parse_wire(&wire)
                }
                .map_err(|e| reader.builder.error(location, e))?;
                Ok(Some(data.hri()))
            } else if barcode.mode == "U" || normalized.contains('>') {
                reader.builder.unsupported(
                    location,
                    "This Code 128 invocation, function code or UCC mode was not interpreted.",
                );
                Ok(None)
            } else {
                Ok(Some(normalized.to_owned()))
            }
        }
        _ => Ok(Some(text.to_owned())),
    }
}

fn nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(super) fn hex_bytes(data: &[u8]) -> Result<Vec<u8>, &'static str> {
    if !data.len().is_multiple_of(2) {
        return Err("odd hex byte count");
    }
    data.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| match (nibble(pair[0]), nibble(pair[1])) {
            (Some(hi), Some(lo)) => Ok(hi * 16 + lo),
            _ => Err("invalid hex digit"),
        })
        .collect()
}

fn decode_hex_field(bytes: &[u8], marker: Option<u8>) -> Vec<u8> {
    let mut decoded = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        if marker == Some(bytes[offset])
            && let Some(pair) = bytes.get(offset + 1..offset + 3)
            && let (Some(hi), Some(lo)) = (nibble(pair[0]), nibble(pair[1]))
        {
            decoded.push(hi * 16 + lo);
            offset += 3;
        } else {
            decoded.push(bytes[offset]);
            offset += 1;
        }
    }
    decoded
}

fn graphic(source: &str, size: usize, stride: usize) -> Result<Vec<u8>, &'static str> {
    if !size.is_multiple_of(stride) {
        return Err("graphic size is not a whole number of rows");
    }
    if let Some(data) = source.strip_prefix(":Z64:") {
        let (data, crc) = data.split_once(':').ok_or("missing Z64 CRC")?;
        let expected = u16::from_str_radix(crc, 16).map_err(|_| "invalid Z64 CRC")?;
        let actual = data.bytes().fold(0_u16, |value, b| {
            (0..8).fold(value ^ (u16::from(b) << 8), |v, _| {
                if v & 0x8000 != 0 {
                    (v << 1) ^ 0x1021
                } else {
                    v << 1
                }
            })
        });
        if expected != actual {
            return Err("Z64 CRC mismatch");
        }
        let bytes = STANDARD.decode(data).map_err(|_| "invalid Z64 base64")?;
        let mut out = Vec::with_capacity(size);
        ZlibDecoder::new(bytes.as_slice())
            .take(size as u64 + 1)
            .read_to_end(&mut out)
            .map_err(|_| "invalid Z64 deflate stream")?;
        if out.len() != size {
            return Err("Z64 graphic size mismatch");
        }
        return Ok(out);
    }
    let row = stride * 2;
    let limit = size * 2;
    let mut out = Vec::with_capacity(limit);
    let mut count = 0_usize;
    for b in source.bytes().filter(|b| !b.is_ascii_whitespace()) {
        let add = match b {
            b'G'..=b'Y' => Some(usize::from(b - b'G' + 1)),
            b'g'..=b'z' => Some(usize::from(b - b'g' + 1) * 20),
            _ => None,
        };
        if let Some(add) = add {
            count = count
                .checked_add(add)
                .filter(|n| *n <= limit)
                .ok_or("graphic run length overflow")?;
            continue;
        }
        let columns = out.len() % row;
        if b == b':' && columns == 0 && count == 0 && out.len() >= row && out.len() + row <= limit {
            out.extend_from_within(out.len() - row..);
            continue;
        }
        let (hex, n) = match b {
            b',' if count == 0 => (b'0', row - columns),
            b'!' if count == 0 => (b'F', row - columns),
            value if nibble(value).is_some() => (value, count.max(1)),
            _ => return Err("invalid ^GFA hexadecimal command"),
        };
        if out.len() + n > limit || (count > 0 && columns + n > row) {
            return Err("graphic exceeds declared rows");
        }
        out.extend(std::iter::repeat_n(hex, n));
        count = 0;
    }
    if out.len() != limit || count != 0 {
        return Err("graphic does not match declared size");
    }
    hex_bytes(&out)
}
