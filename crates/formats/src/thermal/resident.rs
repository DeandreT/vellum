use std::{collections::BTreeMap, fmt::Write as _};

use ir::{Content, Dpi, Ink, Record, Rotation, Sha256Digest, Template};

use super::{
    export::{emit_native, zpl_data},
    profile::{Provisioning, ResidentInventory, ZplResident},
};
use crate::{
    FormatError, OutputFormat,
    raster::{Canvas, dimensions},
    scene::{Resolved, Scene},
};

const MAX_FIELDS: usize = 400;
const MAX_GRAPHIC_BYTES: usize = 99_999;
const MAX_FONT_BYTES: usize = 4 * 1024 * 1024;

struct Assets<'a> {
    form: String,
    graphics: BTreeMap<&'a str, Graphic>,
    inventory: ResidentInventory,
}

pub(super) struct Graphic {
    pub row_bytes: usize,
    pub data: Vec<u8>,
}

pub(super) fn provision(
    template: &Template,
    profile: &ZplResident,
    dpi: Dpi,
    font: Option<&[u8]>,
) -> Result<Provisioning, FormatError> {
    let assets = prepare(template, profile, dpi)?;
    let mut bytes = Vec::new();
    match (&profile.font, font) {
        (Some(font_asset), Some(font)) => {
            if font.len() > MAX_FONT_BYTES
                || Sha256Digest::of(font) != font_asset.sha256
                || !font.starts_with(&[0, 1, 0, 0])
            {
                return Err(FormatError::render(
                    &font_asset.name,
                    "font must be a single TrueType TTF within the size limit and match its declared SHA-256",
                ));
            }
            let face = ttf_parser::Face::parse(font, 0)
                .ok()
                .filter(|face| face.tables().glyf.is_some())
                .ok_or_else(|| {
                    FormatError::render(&font_asset.name, "font has no valid TrueType outlines")
                })?;
            if let Some(missing) =
                (b' '..=b'~').find(|&byte| face.glyph_index(char::from(byte)).is_none())
            {
                return Err(FormatError::render(
                    &font_asset.name,
                    format!("font lacks printable ASCII glyph U+{missing:04X}"),
                ));
            }
            bytes.extend_from_slice(
                format!("~DY{},B,T,{},,", font_asset.name, font.len()).as_bytes(),
            );
            bytes.extend_from_slice(font);
            bytes.push(b'\n');
        }
        (Some(font_asset), None) => return Err(missing(&font_asset.name)),
        (None, Some(_)) => {
            return Err(FormatError::render(
                "thermal profile",
                "the font file has no matching resident font declaration",
            ));
        }
        (None, None) => {}
    }
    for (name, graphic) in assets.graphics {
        let mut command = format!("~DG{name},{},{},", graphic.data.len(), graphic.row_bytes);
        for byte in graphic.data {
            let _ = write!(command, "{byte:02X}");
        }
        command.push('\n');
        bytes.extend(command.into_bytes());
    }
    bytes.extend(assets.form.into_bytes());
    Ok(Provisioning {
        bytes,
        inventory: assets.inventory,
    })
}

pub(super) fn recall(
    scene: &Scene<'_>,
    profile: &ZplResident,
    dpi: Dpi,
    inventory: Option<&ResidentInventory>,
) -> Result<Vec<u8>, FormatError> {
    let assets = prepare(scene.template, profile, dpi)?;
    require_inventory(&assets.inventory, inventory)?;
    let mut bytes = format!("^XA\n^CI28\n^XF{}^FS\n", profile.form);
    for (index, item) in fields(scene).enumerate() {
        let Resolved::Text(value, _) = &item.resolved else {
            return Err(FormatError::render(
                &item.element.id,
                "expected a bound text field",
            ));
        };
        validate_field(&item.element.id, value)?;
        let _ = writeln!(bytes, "^FN{}^FH_^FD{}^FS", index + 1, zpl_data(value));
    }
    bytes.push_str("^XZ\n");
    Ok(bytes.into_bytes())
}

pub(super) fn require_inventory(
    expected: &ResidentInventory,
    inventory: Option<&ResidentInventory>,
) -> Result<(), FormatError> {
    for (name, expected) in &expected.assets {
        let actual = inventory.and_then(|inventory| inventory.assets.get(name));
        match actual {
            Some(digest) if digest == expected => {}
            Some(_) => {
                return Err(FormatError::render(
                    name,
                    "resident asset SHA-256 differs from the required version",
                ));
            }
            None => return Err(missing(name)),
        }
    }
    Ok(())
}

pub(super) fn require_static_layers(template: &Template) -> Result<(), FormatError> {
    if let Some(layer) = template
        .elements
        .iter()
        .find(|layer| layer.show_when.is_some() || layer.position.is_some())
    {
        return Err(FormatError::render(
            &layer.id,
            "resident forms cannot switch conditional layers; use native or raster output",
        ));
    }
    Ok(())
}

fn prepare<'a>(
    template: &Template,
    profile: &'a ZplResident,
    dpi: Dpi,
) -> Result<Assets<'a>, FormatError> {
    require_static_layers(template)?;
    check_name(&profile.form, "ZPL")?;
    let mut inventory = ResidentInventory::default();
    if let Some(font) = &profile.font {
        check_name(&font.name, "TTF")?;
        inventory
            .assets
            .insert(font.name.clone(), font.sha256.clone());
    }
    // Resolve static elements without requiring a production record.
    let mut layout = template.clone();
    layout.variables.clear();
    for item in &mut layout.elements {
        match &item.content {
            Content::Field { style, .. } => {
                item.content = Content::Text {
                    text: "X".into(),
                    style: *style,
                }
            }
            Content::Barcode { .. } => {
                return Err(FormatError::render(
                    &item.id,
                    "stored ZPL forms support variable text only; choose a native or raster profile for barcodes",
                ));
            }
            _ => {}
        }
    }
    let scene = Scene::new(&layout, &Record::new(), OutputFormat::Zpl)?;
    let (w, h) = dimensions(scene.width, scene.height, dpi)?;
    let mut form = format!("^XA\n^DF{}^FS\n^PW{w}^LL{h}^LH0,0^CI28\n", profile.form);
    let mut graphics = BTreeMap::new();
    let mut fields = 0;
    for (item, source) in scene.items.iter().zip(&template.elements) {
        let id = &source.id;
        if let Content::Raster {
            width,
            height,
            grayscale,
        } = &source.content
        {
            let name = profile.graphics.get(id).ok_or_else(|| missing(id))?;
            check_name(name, "GRF")?;
            let graphic = graphic(source, *width, *height, grayscale, (w, h), dpi)?;
            let mut digest_input = (graphic.row_bytes as u32).to_be_bytes().to_vec();
            digest_input.extend_from_slice(&graphic.data);
            if graphics.insert(name.as_str(), graphic).is_some() {
                return Err(FormatError::render(
                    name,
                    "each resident graphic must have a distinct name",
                ));
            }
            inventory
                .assets
                .insert(name.clone(), Sha256Digest::of(&digest_input));
            let x = source.bounds.x.dots(dpi);
            let y = source.bounds.y.dots(dpi);
            let _ = writeln!(form, "^FO{x},{y}^XG{name},1,1^FS");
            continue;
        }
        let command = emit_native(
            item,
            OutputFormat::Zpl,
            dpi,
            scene.width,
            scene.height,
            None,
        )?
        .ok_or_else(|| FormatError::render(id, "this element cannot be stored as native ZPL"))?;
        let variable = matches!(source.content, Content::Field { .. });
        if variable {
            fields += 1;
            if fields > MAX_FIELDS {
                return Err(FormatError::render(
                    id,
                    "stored ZPL form exceeds 400 fields",
                ));
            }
        }
        if matches!(item.resolved, Resolved::Text(..)) && !command.is_empty() {
            let (prefix, data) = command
                .split_once("^FH_^FD")
                .ok_or_else(|| FormatError::render(id, "unexpected native ZPL text command"))?;
            if let Some(font) = &profile.font {
                let prefix = prefix.replacen("^A0N,", "^A@N,", 1);
                let _ = write!(form, "{prefix},{}", font.name);
            } else {
                form.push_str(prefix);
            }
            if variable {
                let _ = writeln!(form, "^FN{fields}^FS");
            } else {
                let _ = write!(form, "^FH_^FD{data}");
            }
        } else {
            form.push_str(&command);
        }
    }
    if graphics.len() != profile.graphics.len() {
        return Err(FormatError::render(
            "thermal profile",
            "a declared graphic has no matching template raster element",
        ));
    }
    form.push_str("^XZ\n");
    inventory
        .assets
        .insert(profile.form.clone(), Sha256Digest::of(form.as_bytes()));
    Ok(Assets {
        form,
        graphics,
        inventory,
    })
}

pub(super) fn fields<'a, 'b>(
    scene: &'a Scene<'b>,
) -> impl Iterator<Item = &'a crate::scene::Item<'b>> {
    scene
        .items
        .iter()
        .filter(|item| matches!(item.element.content, Content::Field { .. }))
}

fn validate_field(id: &str, value: &str) -> Result<(), FormatError> {
    if value.len() > 256 || !value.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
        return Err(FormatError::render(
            id,
            "stored ZPL text requires at most 256 printable ASCII characters",
        ));
    }
    Ok(())
}

pub(super) fn graphic(
    element: &ir::Element,
    width: u32,
    height: u32,
    pixels: &[u8],
    (page_w, page_h): (u32, u32),
    dpi: Dpi,
) -> Result<Graphic, FormatError> {
    let row_bytes = (width as usize).div_ceil(8);
    let bounds = element.bounds;
    let (x, y) = (bounds.x.dots(dpi), bounds.y.dots(dpi));
    if width != bounds.width.dots(dpi) as u32
        || height != bounds.height.dots(dpi) as u32
        || x < 0
        || y < 0
        || x as u32 + width > page_w
        || y as u32 + height > page_h
        || row_bytes * height as usize > MAX_GRAPHIC_BYTES
        || element.ink != Ink::Black
        || element.reverse
        || element.rotation != Rotation::None
    {
        return Err(FormatError::render(
            &element.id,
            "resident graphic must fit the stock at its exact dot size with no rotation or reverse",
        ));
    }
    let data = Canvas {
        width,
        height,
        gray: pixels.to_vec(),
    }
    .packed();
    Ok(Graphic { row_bytes, data })
}

fn check_name(name: &str, extension: &str) -> Result<(), FormatError> {
    let valid = name
        .split_once(':')
        .and_then(|(drive, object)| Some((drive, object.split_once('.')?)))
        .is_some_and(|(drive, (stem, ext))| {
            matches!(drive, "R" | "E")
                && (1..=8).contains(&stem.len())
                && stem
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
                && ext == extension
        });
    if valid {
        Ok(())
    } else {
        Err(FormatError::render(
            name,
            format!(
                "expected R: or E: and 1–8 uppercase letters or digits followed by .{extension}"
            ),
        ))
    }
}

pub(super) fn missing(name: &str) -> FormatError {
    FormatError::render(name, "required resident asset is missing")
}
