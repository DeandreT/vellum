use std::fmt::Write as _;

use expr::gs1::Gs1Data;
use ir::{Align, Content, Dpi, Ink, Rotation, Symbology};

use crate::{
    Diagnostic, FormatError, OutputFormat,
    raster::{self, Canvas},
    scene::{BarcodeLayout, Item, Rect, Resolved, Scene, dot_scale},
};

pub(crate) fn compile(
    scene: &mut Scene<'_>,
    format: OutputFormat,
    dpi: Dpi,
) -> Result<Vec<u8>, FormatError> {
    compile_with(scene, format, dpi, Policy::Auto, "")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Policy {
    Auto,
    Native,
    Raster,
}

pub(super) fn compile_with(
    scene: &mut Scene<'_>,
    format: OutputFormat,
    dpi: Dpi,
    policy: Policy,
    zpl_media: &str,
) -> Result<Vec<u8>, FormatError> {
    let (width, height) = raster::dimensions(scene.width, scene.height, dpi)?;
    let scale = dot_scale(dpi);
    let gap = scene.template.stock.gap.dots(dpi);
    let mut output = match format {
        OutputFormat::Zpl => format!("^XA\n{zpl_media}^PW{width}^LL{height}^LH0,0^CI28\n"),
        OutputFormat::Epl => format!("N\r\nq{width}\r\nQ{height},{gap}\r\n"),
        OutputFormat::Tspl => format!(
            "SIZE {} mm,{} mm\r\nGAP {} mm,0 mm\r\nDIRECTION 0,0\r\nCLS\r\n",
            scene.width,
            scene.height,
            scene.template.stock.gap.mm()
        ),
        OutputFormat::Cpcl => {
            let nominal = if dpi == Dpi::THERMAL { 200 } else { dpi.get() };
            format!("! 0 {nominal} {nominal} {height} 1\r\nPAGE-WIDTH {width}\r\n")
        }
        _ => {
            return Err(FormatError::render(
                "thermal",
                "invalid thermal output format",
            ));
        }
    }
    .into_bytes();

    let mut native = String::new();
    let mut native_bytes = output.len();
    let mut fallback = Vec::new();
    let mut painted: Vec<Rect> = Vec::new();
    let mut device_fonts = false;
    let mut commands = scene.trace.as_ref().map(|_| Vec::new());
    for item in scene.items.iter().filter(|_| policy != Policy::Raster) {
        if let Some(trace) = &scene.trace {
            trace.check()?;
        }
        let layout = matches!(item.resolved, Resolved::Barcode { .. })
            .then(|| item.barcode(Some(dpi)))
            .transpose()?;
        let area = layout
            .as_ref()
            .map_or_else(|| item.paint_bounds(), |layout| item.on_page(layout.mask));
        if layout.is_some() && painted.iter().any(|region| region.overlaps(area)) {
            fallback.push((&item.element.id, "Rendered as a printer graphic to clear earlier paint from barcode spaces and quiet zones."));
            continue;
        }
        match emit_native(item, format, dpi, scene.width, scene.height, layout.as_ref())? {
            Some(command) => {
                device_fonts |= matches!(item.resolved, Resolved::Text(..));
                if !command.is_empty() {
                    painted.push(area);
                    if let Some(commands) = &mut commands {
                        commands.push(item);
                    }
                }
                // A later item may force a whole-page raster instead. Stop
                // retaining an oversized tentative stream, but don't reject
                // the artifact unless this branch actually wins.
                native_bytes = native_bytes.saturating_add(command.len());
                if scene.trace.as_ref().is_none_or(|trace| trace.artifact_fits(native_bytes)) {
                    native.push_str(&command);
                }
            }
            None => fallback.push((&item.element.id, "Rendered the page as a monochrome printer graphic to preserve unsupported native geometry, styling or data.")),
        }
    }
    if policy == Policy::Native
        && let Some((id, reason)) = fallback.first()
    {
        return Err(FormatError::render(
            id,
            format!("native-only thermal profile cannot render this element: {reason}"),
        ));
    }
    if fallback.is_empty() && policy != Policy::Raster {
        // Tentative native commands are discarded wholesale on fallback. Only
        // this branch confirms native emission; fallback observes the rasterizer.
        if let (Some(trace), Some(commands)) = (&mut scene.trace, commands) {
            trace.check_artifact(native_bytes)?;
            for item in commands {
                trace.native(item)?;
            }
        }
        output.extend(native.into_bytes());
        if device_fonts {
            scene.diagnostics.push(Diagnostic::warning("device_font", "label", "Native text uses printer-resident fonts; font metrics may differ from vector or raster exports."));
        }
    } else {
        if policy == Policy::Raster {
            scene.diagnostics.push(Diagnostic::warning(
                "thermal_raster",
                "label",
                "Rendered the page as a printer graphic as declared by the thermal profile.",
            ));
        }
        scene.diagnostics.extend(
            fallback
                .into_iter()
                .map(|(id, message)| Diagnostic::warning("thermal_raster", id, message)),
        );
        let canvas = raster::render(scene, dpi)?;
        if policy == Policy::Raster
            && let Some(glyph) = scene
                .diagnostics
                .iter()
                .find(|item| item.code == "raster_glyph")
        {
            return Err(FormatError::render(
                &glyph.location,
                "declared raster profile cannot render a required glyph",
            ));
        }
        if let Some(trace) = &scene.trace {
            // ^GFA encodes two ASCII bytes per packed byte, before its headers.
            let stride = (canvas.width as usize).div_ceil(8);
            trace.check_artifact(output.len() + 2 * stride * canvas.height as usize)?;
        }
        write_graphic(&mut output, format, &canvas);
    }
    let trailer = match format {
        OutputFormat::Zpl => "^XZ\n",
        OutputFormat::Epl => "P1\r\n",
        OutputFormat::Tspl => "PRINT 1,1\r\n",
        OutputFormat::Cpcl => "FORM\r\nPRINT\r\n",
        _ => "",
    };
    output.extend_from_slice(trailer.as_bytes());
    if scene.width * scale != f64::from(width) || scene.height * scale != f64::from(height) {
        scene.diagnostics.push(Diagnostic::warning(
            "dot_rounding",
            "stock",
            "Thermal coordinates are rounded to the nearest target dot.",
        ));
    }
    Ok(output)
}

pub(super) fn emit_native(
    item: &Item<'_>,
    format: OutputFormat,
    dpi: Dpi,
    page_width: f64,
    page_height: f64,
    barcode_layout: Option<&BarcodeLayout<'_>>,
) -> Result<Option<String>, FormatError> {
    let el = item.element;
    let dots = |v: f64| (v * dot_scale(dpi)).round() as i32;
    let (x, y, w, h) = (
        item.bounds.x.dots(dpi),
        item.bounds.y.dots(dpi),
        el.bounds.width.dots(dpi),
        el.bounds.height.dots(dpi),
    );
    if el.ink == Ink::White
        || el.reverse
        || el.rotation != Rotation::None
        || x < 0
        || y < 0
        || x + w > dots(page_width)
        || y + h > dots(page_height)
    {
        return Ok(None);
    }
    let mut output = String::new();
    match &item.resolved {
        Resolved::Text(text, style) => {
            let size = style.size.dots(dpi);
            if style.bold
                || style.align != Align::Left
                || !text.is_ascii()
                || text.bytes().any(|c| !(b' '..=b'~').contains(&c))
                || size < 8
            {
                return Ok(None);
            }
            if text.is_empty() {
                return Ok(Some(output));
            }
            let (font, multiplier) = bitmap_font(size);
            output = match format {
                OutputFormat::Zpl => format!(
                    "^FO{x},{y}^A0N,{size},{}^FH_^FD{}^FS\n",
                    zpl_cell_width(size),
                    zpl_data(text)
                ),
                OutputFormat::Epl if font <= 5 => format!(
                    "A{x},{y},0,{font},{multiplier},{multiplier},N,\"{}\"\r\n",
                    epl_data(text)
                ),
                OutputFormat::Tspl if !text.contains(['"', '\\']) => {
                    format!("TEXT {x},{y},\"{font}\",0,{multiplier},{multiplier},\"{text}\"\r\n")
                }
                OutputFormat::Cpcl if text == text.trim() && matches!(size, 16 | 24 | 48) => {
                    let font = match size {
                        16 => 0,
                        24 => 7,
                        _ => 4,
                    };
                    format!("TEXT {font} 0 {x} {y} {text}\r\n")
                }
                _ => return Ok(None),
            };
        }
        Resolved::ShapedText(..) => return Ok(None),
        Resolved::Barcode { value, .. } => {
            let (Content::Barcode { style, .. }, Some(layout)) = (&el.content, barcode_layout)
            else {
                return Ok(None);
            };
            // Native commands are limited to forms with a known data contract. All
            // other symbols use the exact validated module geometry.
            if format == OutputFormat::Zpl
                && let Some(command) = native_zpl_barcode(item, x, y, dpi, layout)?
            {
                return Ok(Some(command));
            }
            if matches!(style.symbology, Symbology::Code128 | Symbology::Code39)
                && !style.human_readable
                && !value.contains(['"', '\\'])
                && value.bytes().all(|b| (b' '..=b'~').contains(&b))
            {
                let m = style.module.dots(dpi);
                let start = x + m * 10;
                let sym = if style.symbology == Symbology::Code128 {
                    "128"
                } else {
                    "39"
                };
                let epl = if style.symbology == Symbology::Code128 {
                    "1"
                } else {
                    "3"
                };
                let wide = m * 2;
                let command = match format {
                    OutputFormat::Epl => Some(format!(
                        "B{start},{y},0,{epl},{m},{wide},{h},N,\"{value}\"\r\n"
                    )),
                    OutputFormat::Tspl => Some(format!(
                        "BARCODE {start},{y},\"{sym}\",{h},0,0,{m},{wide},\"{value}\"\r\n"
                    )),
                    OutputFormat::Cpcl if value == value.trim() => {
                        Some(format!("BARCODE {sym} {m} 20 {h} {start} {y} {value}\r\n"))
                    }
                    _ => None,
                };
                if command.is_some() && m <= 10 {
                    return Ok(command);
                }
            }
            if matches!(style.symbology, Symbology::Qr | Symbology::DataMatrix)
                && format == OutputFormat::Tspl
                && !style.human_readable
                && value.is_ascii()
                && !value.contains(['"', '\\'])
                && !value.chars().any(char::is_control)
            {
                let m = style.module.dots(dpi);
                let (offset, command) = if style.symbology == Symbology::Qr {
                    (
                        m * 4,
                        format!(
                            "QRCODE {},{},M,{m},A,0,M2,\"{value}\"\r\n",
                            x + m * 4,
                            y + m * 4
                        ),
                    )
                } else {
                    (
                        m,
                        format!(
                            "DMATRIX {},{},{},{},x{m},\"{value}\"\r\n",
                            x + m,
                            y + m,
                            dots(layout.mask.w) - 2 * m,
                            dots(layout.mask.h) - 2 * m
                        ),
                    )
                };
                if offset > 0 && m <= 10 {
                    return Ok(Some(command));
                }
            }
            if layout.caption.is_some()
                || matches!(
                    style.symbology,
                    Symbology::Qr
                        | Symbology::Gs1DigitalLinkQr
                        | Symbology::DataMatrix
                        | Symbology::DataMatrixSquare(_)
                        | Symbology::Gs1DataMatrix
                        | Symbology::Gs1DataMatrixSquare(_)
                        | Symbology::Pdf417
                        | Symbology::Gs1DataBarOmnidirectional
                        | Symbology::Gs1DataBarLimited
                        | Symbology::Gs1DataBarExpanded
                        | Symbology::Gs1DataBarOmniCompositeA
                        | Symbology::UspsIntelligentMail
                )
            {
                return Ok(None);
            }
            for &rect in &layout.black {
                let Rect {
                    x: left,
                    y: top,
                    w,
                    h,
                } = rect;
                if !filled(
                    &mut output,
                    format,
                    x + dots(left),
                    y + dots(top),
                    dots(w),
                    dots(h),
                ) {
                    return Ok(None);
                }
            }
        }
        Resolved::Other => match &el.content {
            Content::Rectangle { style } if style.fill => {
                let half = dots(style.stroke.mm() / 2.0);
                if (half > 0 && (x < half || y < half))
                    || !filled(
                        &mut output,
                        format,
                        x - half,
                        y - half,
                        w + 2 * half,
                        h + 2 * half,
                    )
                {
                    return Ok(None);
                }
            }
            Content::Rectangle { style } => {
                let t = style.stroke.dots(dpi).max(1);
                let (l, top, r, b) = (x - t / 2, y - t / 2, x + w + t / 2, y + h + t / 2);
                if l < 0 || top < 0 || t * 2 >= w.min(h) {
                    return Ok(None);
                }
                output = match format {
                    OutputFormat::Zpl => {
                        format!("^FO{l},{top}^GB{},{},{t},B,0^FS\n", r - l, b - top)
                    }
                    OutputFormat::Epl => format!("X{l},{top},{t},{r},{b}\r\n"),
                    OutputFormat::Tspl => format!("BOX {l},{top},{r},{b},{t}\r\n"),
                    OutputFormat::Cpcl => format!("BOX {l} {top} {r} {b} {t}\r\n"),
                    _ => return Ok(None),
                };
            }
            Content::Line { end, stroke } if format == OutputFormat::Cpcl => {
                let (dx, dy) = (end.x.dots(dpi), end.y.dots(dpi));
                let half = f64::from(stroke.dots(dpi).max(1)) / (2.0 * dot_scale(dpi));
                let (left, top, right, bottom) = match (dx, dy) {
                    (_, 0) => {
                        let y = dots(item.bounds.y.mm() - half);
                        (x + dx.min(0), y, x + (dx.max(0) - 1).max(dx.min(0)), y)
                    }
                    (0, _) => {
                        let x = dots(item.bounds.x.mm() - half);
                        (x, y + dy.min(0), x, y + (dy.max(0) - 1).max(dy.min(0)))
                    }
                    _ => (x, y, x + dx, y + dy),
                };
                if [left, top, right, bottom].iter().any(|&v| v < 0) {
                    return Ok(None);
                }
                let stroke = stroke.dots(dpi).max(1);
                output = format!("LINE {left} {top} {right} {bottom} {stroke}\r\n");
            }
            _ => return Ok(None),
        },
    }
    Ok(Some(output))
}

fn filled(output: &mut String, format: OutputFormat, x: i32, y: i32, w: i32, h: i32) -> bool {
    if w <= 0 || h <= 0 {
        return false;
    }
    match format {
        OutputFormat::Zpl => {
            let _ = writeln!(output, "^FO{x},{y}^GB{w},{h},{},B,0^FS", w.min(h));
        }
        OutputFormat::Epl => {
            let _ = write!(output, "LO{x},{y},{w},{h}\r\n");
        }
        OutputFormat::Tspl => {
            let _ = write!(output, "BAR {x},{y},{w},{h}\r\n");
        }
        OutputFormat::Cpcl => {
            let _ = write!(output, "LINE {x} {y} {} {y} {h}\r\n", x + w - 1);
        }
        _ => return false,
    }
    true
}

fn native_zpl_barcode(
    item: &Item<'_>,
    x: i32,
    y: i32,
    dpi: Dpi,
    layout: &BarcodeLayout<'_>,
) -> Result<Option<String>, FormatError> {
    let (Resolved::Barcode { value, modules }, Content::Barcode { style, .. }) =
        (&item.resolved, &item.element.content)
    else {
        return Ok(None);
    };
    if !value.is_ascii() || value.chars().any(char::is_control) {
        return Ok(None);
    }
    let m = style.module.dots(dpi);
    let [top, _, _, left] = modules.quiet().map(|v| v as i32 * m);
    let (x, y) = (x + left, y + top);
    let h = layout
        .black
        .first()
        .map_or(0, |rect| (rect.h * dot_scale(dpi)).round() as i32);
    let show = if style.human_readable { 'Y' } else { 'N' };
    if style.human_readable {
        // Firmware caption height and placement are device-dependent.
        return Ok(None);
    }
    let command = match style.symbology {
        Symbology::Code128 if m <= 10 && !value.contains('>') => {
            format!("^BY{m}^BCN,{h},{show},N,N,A^FH_^FD{}", zpl_data(value))
        }
        Symbology::Gs1128 if m <= 10 => {
            let gs1 =
                Gs1Data::parse_hri(value).map_err(|e| FormatError::render(&item.element.id, e))?;
            let wire = gs1.wire();
            if !wire.bytes().all(|byte| byte.is_ascii_digit()) || !wire.len().is_multiple_of(2) {
                return Ok(None);
            }
            // Explicit set C and leading FNC1. No automatic check digit changes.
            format!("^BY{m}^BCN,{h},{show},N,N,N^FD>;>8{wire}")
        }
        Symbology::Code39 if m <= 10 => {
            format!("^BY{m},2.0^B3N,N,{h},{show},N^FH_^FD{}", zpl_data(value))
        }
        Symbology::Ean13 if m <= 10 => format!(
            "^BY{m}^BEN,{h},{show},N^FD{}",
            &modules.human_readable()[..12]
        ),
        Symbology::Upca if m <= 10 => format!(
            "^BY{m}^BUN,{h},{show},N,Y^FD{}",
            &modules.human_readable()[..11]
        ),
        Symbology::Qr if (1..=10).contains(&m) => {
            format!("^BQN,2,{m},M^FH_^FDMA,{}", zpl_data(value))
        }
        Symbology::DataMatrix if (1..=200).contains(&m) && !value.contains('!') => {
            format!("^BXN,{m},200,,,,!^FH_^FD{}", zpl_data(value))
        }
        _ => return Ok(None),
    };
    Ok(Some(format!("^FO{x},{y}{command}^FS\n")))
}

/// Nominal ^A0N cell width, not a measurement of a printer's resident glyphs.
pub(crate) fn zpl_cell_width(size: i32) -> i32 {
    (size * 3 / 5).max(1)
}

fn bitmap_font(size: i32) -> (i32, i32) {
    let mut best = (1, 1);
    let mut distance = i32::MAX;
    for (font, nominal) in [(1, 12), (2, 20), (3, 24), (4, 32), (5, 48)] {
        for multiplier in 1..=4 {
            let difference = (size - nominal * multiplier).abs();
            if difference < distance {
                best = (font, multiplier);
                distance = difference;
            }
        }
    }
    best
}

pub(super) fn zpl_data(data: &str) -> String {
    let mut result = String::new();
    for b in data.bytes() {
        if !matches!(b, b'^' | b'~' | b'_') && (b' '..=b'~').contains(&b) {
            result.push(char::from(b));
        } else {
            let _ = write!(result, "_{b:02X}");
        }
    }
    result
}

fn epl_data(data: &str) -> String {
    data.replace('\\', "\\\\").replace('"', "\\\"")
}

fn write_graphic(output: &mut Vec<u8>, format: OutputFormat, canvas: &Canvas) {
    let width_bytes = (canvas.width as usize).div_ceil(8);
    let packed = canvas.packed();
    match format {
        OutputFormat::Zpl | OutputFormat::Cpcl => {
            let rows = (65_000 / width_bytes).max(1);
            for (index, chunk) in packed.chunks(rows * width_bytes).enumerate() {
                let y = index * rows;
                let mut line = if format == OutputFormat::Zpl {
                    format!("^FO0,{y}^GFA,{0},{0},{width_bytes},", chunk.len())
                } else {
                    format!("EG {width_bytes} {} 0 {y} ", chunk.len() / width_bytes)
                };
                for byte in chunk {
                    let _ = write!(line, "{byte:02X}");
                }
                line.push_str(if format == OutputFormat::Zpl {
                    "^FS\n"
                } else {
                    "\r\n"
                });
                output.extend_from_slice(line.as_bytes());
            }
        }
        OutputFormat::Epl | OutputFormat::Tspl => {
            let prefix = if format == OutputFormat::Epl {
                format!("GW0,0,{width_bytes},{},", canvas.height)
            } else {
                format!("BITMAP 0,0,{width_bytes},{},0,", canvas.height)
            };
            output.extend_from_slice(prefix.as_bytes());
            output.extend(packed.iter().map(|b| !b));
            output.extend_from_slice(b"\r\n");
        }
        _ => (),
    }
}
