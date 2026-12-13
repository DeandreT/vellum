use std::collections::BTreeMap;

use ir::{Content, Dpi, Record, Sha256Digest, Template};

use super::{
    export::emit_native,
    profile::{LineResident, Provisioning, ResidentDialect, ResidentInventory},
    resident::{fields, graphic, missing, require_inventory},
};
use crate::{
    FormatError,
    raster::dimensions,
    scene::{Resolved, Scene},
};

const MAX_FIELDS: usize = 12;
const MAX_FIELD_WIDTH: usize = 32;

pub(super) fn provision(
    template: &Template,
    profile: &LineResident,
    dpi: Dpi,
) -> Result<Provisioning, FormatError> {
    super::resident::require_static_layers(template)?;
    let dialect = profile.dialect;
    let form = &profile.form;
    let (stem, extension) = match dialect {
        ResidentDialect::Tspl2Basic => (file_stem(form, ".BAS")?, ".BMP"),
        ResidentDialect::Epl2PageMode => {
            let minimum = match dpi.get() {
                203 => 16,
                300 => 18,
                _ => return Err(FormatError::render(form, "EPL2 requires 203 or 300 dpi")),
            };
            // Only a physically zero gap selects Q's continuous-media mode.
            let gap = template.stock.gap;
            if gap != ir::Length::ZERO && !(minimum..=240).contains(&gap.dots(dpi)) {
                return Err(FormatError::render(
                    form,
                    format!("EPL2 gap must be zero for continuous media or {minimum}–240 dots"),
                ));
            }
            (file_stem(form, "")?, "")
        }
        ResidentDialect::CpclFormatFile => (file_stem(form, ".FMT")?, ""),
    };
    if matches!(stem, "AUTO" | "AUTOFR" | "AUTOEXEC") {
        return Err(FormatError::render(
            form,
            "automatic startup names are reserved",
        ));
    }
    if matches!(dialect, ResidentDialect::CpclFormatFile) && !profile.graphics.is_empty() {
        return Err(FormatError::render(
            form,
            "CPCL format-file profiles do not provision graphics",
        ));
    }
    if !(1..=MAX_FIELDS).contains(&profile.field_widths.len()) {
        return Err(FormatError::render(
            form,
            "declare 1–12 fixed-width text fields",
        ));
    }

    // Stored commands use the original layout, with neutral placeholder
    // text rather than a production record. Scene still validates the layout.
    let mut layout = template.clone();
    layout.variables.clear();
    for element in &mut layout.elements {
        match &element.content {
            Content::Field { style, .. } => {
                width(profile, &element.id)?;
                element.content = Content::Text {
                    text: "X".into(),
                    style: *style,
                };
            }
            Content::Barcode { .. } => {
                return Err(FormatError::render(
                    &element.id,
                    "these resident profiles support text fields, not stored barcodes",
                ));
            }
            _ => {}
        }
    }
    let scene = Scene::new(&layout, &Record::new(), dialect.format())?;
    let stock = dimensions(scene.width, scene.height, dpi)?;
    let mut body = String::new();
    let mut field_widths = Vec::new();
    let mut graphics = BTreeMap::new();
    for (item, element) in scene.items.iter().zip(&template.elements) {
        let id = &element.id;
        if let Content::Raster {
            width,
            height,
            grayscale,
        } = &element.content
        {
            if matches!(dialect, ResidentDialect::CpclFormatFile) {
                return Err(FormatError::render(
                    id,
                    "CPCL resident graphics are unsupported by this profile",
                ));
            }
            let name = profile.graphics.get(id).ok_or_else(|| missing(id))?;
            file_stem(name, extension)?;
            if name == form || !width.is_multiple_of(8) || *width > 4096 || *height > 4096 {
                return Err(FormatError::render(
                    id,
                    "resident graphic needs a distinct name, a width divisible by eight, and at most 4096 dots per side",
                ));
            }
            let packed = graphic(element, *width, *height, grayscale, stock, dpi)?;
            let data = match dialect {
                ResidentDialect::Tspl2Basic => bmp(*width, *height, &packed.data, packed.row_bytes),
                ResidentDialect::Epl2PageMode => {
                    pcx(*width, *height, &packed.data, packed.row_bytes)
                }
                ResidentDialect::CpclFormatFile => unreachable!("CPCL raster refused above"),
            };
            if graphics.insert(name, data).is_some() {
                return Err(FormatError::render(
                    name,
                    "each resident graphic needs a distinct name",
                ));
            }
            let (x, y) = (element.bounds.x.dots(dpi), element.bounds.y.dots(dpi));
            match dialect {
                ResidentDialect::Tspl2Basic => {
                    body.push_str(&format!("PUTBMP {x},{y},\"{name}\"\r\n"))
                }
                ResidentDialect::Epl2PageMode => {
                    body.push_str(&format!("GG{x},{y},\"{name}\"\r\n"))
                }
                ResidentDialect::CpclFormatFile => unreachable!("CPCL raster refused above"),
            }
            continue;
        }

        if let Content::Text { text, .. } = &element.content
            && !safe_text(text)
        {
            return Err(FormatError::render(
                id,
                "resident text must use the declared ASCII repertoire",
            ));
        }
        let command = emit_native(item, dialect.format(), dpi, scene.width, scene.height, None)?
            .ok_or_else(|| {
                FormatError::render(id, "element is unsupported in this resident form")
            })?;
        if matches!(element.content, Content::Field { .. }) {
            let index = field_widths.len();
            field_widths.push(width(profile, id)?);
            let (suffix, reference) = match dialect {
                ResidentDialect::Tspl2Basic => ("\"X\"\r\n", format!("V{index:02}$")),
                ResidentDialect::Epl2PageMode => ("\"X\"\r\n", format!("V{index:02}")),
                ResidentDialect::CpclFormatFile => ("X\r\n", r"\\".to_owned()),
            };
            let prefix = command
                .strip_suffix(suffix)
                .ok_or_else(|| FormatError::render(id, "unsupported resident text command"))?;
            body.push_str(prefix);
            body.push_str(&reference);
            body.push_str("\r\n");
        } else {
            body.push_str(&command);
        }
    }
    if field_widths.len() != profile.field_widths.len() {
        return Err(FormatError::render(
            form,
            "a declared field width has no matching text field",
        ));
    }
    if graphics.len() != profile.graphics.len() {
        return Err(FormatError::render(
            form,
            "a declared graphic has no matching raster element",
        ));
    }

    let form_bytes = match dialect {
        ResidentDialect::Tspl2Basic => {
            let total: usize = field_widths.iter().sum();
            let gap = template.stock.gap.mm();
            let mut header = format!(
                "DOWNLOAD \"{form}\"\r\nIF LOF(\"{stem}.DAT\")<>{total} THEN\r\nEND\r\nENDIF\r\n\
                 OPEN \"{stem}.DAT\",0\r\nSEEK 0,0\r\n"
            );
            for (i, width) in field_widths.iter().enumerate() {
                header.push_str(&format!("V{i:02}$=FREAD$(0,{width})\r\n"));
            }
            header.push_str(&format!(
                "CLOSE 0\r\nSIZE {} mm,{} mm\r\nGAP {gap} mm,0 mm\r\nDIRECTION 0,0\r\n\
                 CLS\r\n{body}PRINT 1,1\r\nEOP\r\n",
                scene.width, scene.height
            ));
            header
        }
        ResidentDialect::Epl2PageMode => {
            let mut header = format!("FS\"{form}\"\r\n");
            for (i, width) in field_widths.iter().enumerate() {
                header.push_str(&format!("V{i:02},{width},N,\"\"\r\n"));
            }
            header.push_str(&body);
            header.push_str("FE\r\n");
            header
        }
        ResidentDialect::CpclFormatFile => {
            let (w, h) = stock;
            format!("! DF {form}\r\n! 0 200 200 {h} 1\r\nPAGE-WIDTH {w}\r\n{body}FORM\r\nPRINT\r\n")
        }
    };
    let mut provision = Provisioning {
        bytes: Vec::new(),
        inventory: ResidentInventory::default(),
    };
    for (name, bytes) in graphics {
        let header = match dialect {
            ResidentDialect::Tspl2Basic => format!("DOWNLOAD \"{name}\",{},", bytes.len()),
            ResidentDialect::Epl2PageMode => {
                // The EPL GM example requires two deletes of this exact name.
                format!(
                    "GK\"{name}\"\r\nGK\"{name}\"\r\nGM\"{name}\"{}\r\n",
                    bytes.len()
                )
            }
            ResidentDialect::CpclFormatFile => unreachable!("CPCL raster refused above"),
        };
        provision.bytes.extend_from_slice(header.as_bytes());
        provision.bytes.extend_from_slice(&bytes);
        provision.bytes.extend_from_slice(b"\r\n");
        provision
            .inventory
            .assets
            .insert(name.clone(), Sha256Digest::of(&bytes));
    }
    provision
        .inventory
        .assets
        .insert(form.clone(), Sha256Digest::of(form_bytes.as_bytes()));
    provision.bytes.extend_from_slice(form_bytes.as_bytes());
    Ok(provision)
}

pub(super) fn recall(
    scene: &Scene<'_>,
    profile: &LineResident,
    dpi: Dpi,
    inventory: Option<&ResidentInventory>,
) -> Result<Vec<u8>, FormatError> {
    let expected = provision(scene.template, profile, dpi)?;
    require_inventory(&expected.inventory, inventory)?;
    let mut values = Vec::new();
    for item in fields(scene) {
        let id = &item.element.id;
        let Resolved::Text(value, _) = &item.resolved else {
            return Err(FormatError::render(id, "expected a bound text field"));
        };
        let count = width(profile, id)?;
        if value.len() != count || !safe_text(value) {
            return Err(FormatError::render(
                id,
                format!(
                    "resident field requires exactly {count} ASCII letters, digits, spaces, '.', '-' or '_' with no outer spaces"
                ),
            ));
        }
        values.push(value.as_str());
    }
    let form = &profile.form;
    let output = match profile.dialect {
        ResidentDialect::Tspl2Basic => {
            // The record is a counted file body, never passed to BASIC as code.
            let data = values.concat();
            let slot = format!("{}.DAT", file_stem(form, ".BAS")?);
            format!(
                "KILL \"{slot}\"\r\nDOWNLOAD \"{slot}\",{},{}\r\nRUN \"{form}\"\r\n",
                data.len(),
                data
            )
        }
        ResidentDialect::Epl2PageMode => {
            let (w, h) = dimensions(scene.width, scene.height, dpi)?;
            let gap = scene.template.stock.gap.dots(dpi);
            format!(
                "\r\nN\r\nq{w}\r\nQ{h},{gap}\r\nFR\"{form}\"\r\n?\r\n{}\r\nP1\r\n",
                values.join("\r\n")
            )
        }
        ResidentDialect::CpclFormatFile => format!("! UF {form}\r\n{}\r\n", values.join("\r\n")),
    };
    Ok(output.into_bytes())
}

fn width(profile: &LineResident, id: &str) -> Result<usize, FormatError> {
    profile
        .field_widths
        .get(id)
        .copied()
        .filter(|width| (1..=MAX_FIELD_WIDTH).contains(width))
        .ok_or_else(|| {
            FormatError::render(id, "resident field needs a declared width of 1–32 bytes")
        })
}

fn safe_text(value: &str) -> bool {
    value.trim() == value
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b" .-_".contains(&byte))
}

fn file_stem<'a>(name: &'a str, extension: &str) -> Result<&'a str, FormatError> {
    name.strip_suffix(extension)
        .filter(|stem| {
            (1..=8).contains(&stem.len())
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        })
        .ok_or_else(|| {
            FormatError::render(
                name,
                format!("expected 1–8 uppercase letters or digits followed by {extension:?}"),
            )
        })
}

/// Windows BMP, one plane, 1 bpp, bottom-up, four-byte aligned scanlines.
fn bmp(width: u32, height: u32, packed: &[u8], stride: usize) -> Vec<u8> {
    let pitch = stride.next_multiple_of(4);
    let image_size = (pitch * height as usize) as u32;
    let mut file = b"BM".to_vec();
    for value in [62 + image_size, 0, 62, 40, width, height] {
        file.extend(value.to_le_bytes());
    }
    file.extend([1, 0, 1, 0]); // one plane, one bit per pixel
    for value in [0, image_size, 0, 0, 2, 2] {
        file.extend(value.to_le_bytes());
    }
    file.extend([255, 255, 255, 0, 0, 0, 0, 0]); // white zero, black one
    for row in packed.rchunks_exact(stride) {
        file.extend(row);
        file.resize(file.len() + pitch - stride, 0);
    }
    file
}

/// PCX RLE, one plane, 1 bpp, a black/white palette and even scanline pitch.
fn pcx(width: u32, height: u32, packed: &[u8], stride: usize) -> Vec<u8> {
    let pitch = stride.next_multiple_of(2);
    let mut file = vec![0; 128];
    file[..4].copy_from_slice(&[0x0a, 5, 1, 1]);
    file[8..10].copy_from_slice(&((width - 1) as u16).to_le_bytes());
    file[10..12].copy_from_slice(&((height - 1) as u16).to_le_bytes());
    file[19..22].fill(255); // black zero, white one
    file[65] = 1;
    file[66..68].copy_from_slice(&(pitch as u16).to_le_bytes());
    file[68] = 1;
    for row in packed.chunks_exact(stride) {
        for value in row
            .iter()
            .map(|byte| !byte)
            .chain(std::iter::repeat_n(255, pitch - stride))
        {
            if value >= 0xc0 {
                file.push(0xc1); // escape a literal that looks like an RLE marker
            }
            file.push(value);
        }
    }
    file
}
