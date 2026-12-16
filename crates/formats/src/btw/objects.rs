use super::*;
use crate::{
    ingest::{bounds, mm, point, text_style, text_width},
    migration::{EXTERNAL_MERGE, REQUIRED_FONT},
    raster::read_png,
};
use ir::{BarcodeStyle, Content, Expr, Rotation, Symbology, ValueType, Variable};

pub(super) const GUID: &[u8] = b"\x8b\xe6\x9c\xe2\x82\xd6\x2b\x46\x96\x35\x19\xdc\x91\xa0\x38\xff";

pub(super) struct Position {
    pub(super) name: String,
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) rotation: Rotation,
    pub(super) anchor: u8,
}

impl Position {
    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self> {
        let (x, y) = (r.mils()?, r.mils()?);
        r.expect(&[0; 8])?;
        let rotation = match r.dword()? {
            0 => Rotation::None,
            1 => Rotation::Degree270,
            2 => Rotation::Degree180,
            3 => Rotation::Degree90,
            _ => return Err(invalid()),
        };
        r.string()?; // editor selection path
        require(r.string()?.is_empty() && r.byte()? == 1 && r.string()?.is_empty())?;
        if r.dword()? != 0 || !r.string()?.is_empty() {
            return Err(FormatError::parse(
                InputFormat::Btw,
                "visibility",
                "Conditional printing requires a supported layer condition. Review the original visibility rule.",
            ));
        }
        r.expect(&[0, 1])?;
        let anchor = r.byte()?;
        require(anchor <= 8)?;
        r.take(21)?;
        let name = r.string()?;
        r.expect(GUID)?;
        Ok(Self {
            name,
            x,
            y,
            rotation,
            anchor,
        })
    }

    fn add(&self, b: &mut Builder, w: f64, h: f64, content: Content) -> Result<()> {
        let dx = w * f64::from(self.anchor % 3) / 2.;
        let dy = h * f64::from(self.anchor / 3) / 2.;
        let (dx, dy) = match self.rotation {
            Rotation::None => (dx, dy),
            Rotation::Degree90 => (-dy, dx),
            Rotation::Degree180 => (-dx, -dy),
            Rotation::Degree270 => (dy, -dx),
        };
        let element = b.push(bounds(self.x - dx, self.y - dy, w, h)?, content);
        element.name.clone_from(&self.name);
        element.rotation = self.rotation;
        Ok(())
    }
}

pub(super) fn read(
    r: &mut Reader<'_>,
    b: &mut Builder,
    fonts: &FontMap,
    order: &[u16],
) -> Result<()> {
    // A repeated class tag indexes the archive's shared class/object table.
    // The first instance immediately follows its class in that table.
    let mut text_tag = None;
    let mut ids = order.to_vec();
    ids.sort_unstable();
    for &id in &ids {
        let class = if r.0.starts_with(&[255, 255]) {
            let class = r.class()?;
            if class == b"TextData" {
                require(text_tag.is_none())?;
                text_tag = Some(0x8000 | (id - 1));
            }
            class
        } else {
            require(Some(r.word()?) == text_tag)?;
            b"TextData"
        };
        let mut pos = Position::read(r)?;
        r.expect(&[0, 255, 255])?;
        if class == b"LineData" {
            line(r, b, pos)?;
        } else {
            require(r.byte()? <= 1)?;
            r.string()?;
            r.expect(&[0, 0, 0, 0, 1, 0])?; // one source only
            let matrix = class == b"BcDatamatrixData";
            if matrix {
                require(r.class()? == b"InputFileDs")?;
            } else {
                r.expect(&[3, 128])?; // embedded data
            }
            let linear = matches!(class, b"BcUPCAData" | b"BcC128Data");
            let value = source(r, linear)?;
            match class {
                b"TextData" => text(r, b, fonts, &pos, value)?,
                b"PictureData" => picture(r, b, &pos)?,
                b"BcDatamatrixData" => data_matrix(r, b, &mut pos, value)?,
                b"BcUPCAData" | b"BcC128Data" => {
                    linear_code(r, b, &mut pos, value, class == b"BcUPCAData")?
                }
                _ => return Err(invalid()),
            }
        }
        r.expect(&[255, 255])?;
    }
    let mut elements = std::mem::take(&mut b.template.elements)
        .into_iter()
        .map(Some)
        .collect::<Vec<_>>();
    for id in order {
        let index = ids.binary_search(id).map_err(|_| invalid())?;
        b.template
            .elements
            .push(elements[index].take().ok_or_else(invalid)?);
    }
    Ok(())
}

pub(super) fn source(r: &mut Reader<'_>, linear: bool) -> Result<String> {
    // Restrict serialization to the inactive, single-value source layout.
    require(
        r.string()?.is_empty() && r.dword()? == 0 && r.string()?.is_empty() && r.dword()? == 1,
    )?;
    require(r.string()? == "1" && r.string()? == "999999" && r.string()? == "1")?;
    if r.dword()? != 0 {
        return Err(FormatError::parse(
            InputFormat::Btw,
            "serialization",
            "A saved counter is not a verified live value. Reconcile the next number before migrating this design.",
        ));
    }
    require(r.dword()? == 1)?;
    r.expect(&[0; 24])?;
    require(r.dword()? == 1)?;
    // The linear variant includes an additional prompt-options record.
    r.take(if linear { 462 } else { 450 })?;
    r.empty_event("OnProcessData")?;
    r.empty_event("OnPostSerialize")?;
    r.empty_event("Functions and Subs")?;
    r.take(if linear { 555 } else { 521 })?;
    require(r.string()? == "(???) ???-????" && r.string()?.is_empty())?;
    r.expect(&[255; 4])?;
    r.string()
}

fn errors(r: &mut Reader<'_>) -> Result<()> {
    let xml = r.string()?;
    require(xml.starts_with("<ErrorHandling>") && xml.ends_with("</ErrorHandling>\n"))
}

fn duplicate(r: &mut Reader<'_>, value: &str) -> Result<()> {
    require(r.byte()? == 1)?;
    let copy = r.string()?;
    require(copy.is_empty() || copy == value)?;
    Ok(())
}

pub(super) struct Face {
    pub(super) family: String,
    pub(super) style: ir::TextStyle,
    wrap: Option<f64>,
}

pub(super) fn face(r: &mut Reader<'_>, copy: Option<&str>) -> Result<Face> {
    if let Some(value) = copy {
        duplicate(r, value)?;
    }
    r.expect(b"\xff\xff\xff\xfe\xff\0\0\0")?;
    r.expect(&[255; 8])?;
    let mut style_record = Reader(r.take(528)?);
    let paragraph = style_record.dword()?;
    require(paragraph <= 1)?;
    style_record.take(8)?;
    let wrap = style_record.mils()?;
    style_record.take(74)?;
    let size = -f64::from(style_record.dword()? as i32) * 25.4 / 1440.;
    require(size > 0.)?;
    style_record.expect(&[0; 12])?;
    let mut style = text_style(size)?;
    style.bold = match style_record.dword()? {
        400 => false,
        700 => true,
        _ => return Err(invalid()),
    };
    style_record.expect(&[0; 3])?;
    style_record.take(5)?;
    let face = utf16(style_record.take(64)?)?;
    let family = face.split('\0').next().ok_or_else(invalid)?;
    require(!family.trim().is_empty())?;
    errors(r)?;
    Ok(Face {
        family: family.into(),
        style,
        wrap: (paragraph == 1 && wrap > 0.).then_some(wrap),
    })
}

fn text(
    r: &mut Reader<'_>,
    b: &mut Builder,
    fonts: &FontMap,
    pos: &Position,
    value: String,
) -> Result<()> {
    let Face {
        family,
        mut style,
        wrap,
    } = face(r, Some(&value))?;
    let size = style.size.mm();
    let mut text = value.replace("\r\n", "\n").replace('\r', "\n");
    let key = super::face_key(fonts, &family, style.bold);
    b.font_use(
        &pos.name,
        &family,
        if style.bold { 700 } else { 400 },
        false,
        fonts.get(key),
        false,
    );
    if matches!(fonts.get(key), Some(crate::FontTarget::Embedded(_))) {
        let font = embedded_font(b, fonts, key)?;
        let height = text.split('\n').count() as f64 * size * 1.2;
        let width = wrap.unwrap_or_else(|| text_width(&text, size));
        return pos.add(
            b,
            width,
            height,
            Content::ShapedText {
                value: Expr::Literal(text),
                style: ir::TypographyStyle {
                    size: style.size,
                    align: style.align,
                    direction: ir::TextDirection::Auto,
                    overflow: ir::TextOverflow::Shrink,
                    font,
                    fallback: vec![],
                },
            },
        );
    }
    if fonts.contains_key(key) {
        b.warn(
            "migration_font_mapped",
            &pos.name,
            format!("Mapped {family:?} to monospace. Review wrapping and spacing."),
        );
    } else {
        b.migration_blocker(
            REQUIRED_FONT,
            &pos.name,
            format!("Use Advanced mapping or --font-map to map {family:?} to \"monospace\" or an embedded outline font."),
        );
    }
    if let Some(wrap) = wrap {
        // The built-in face is fixed width. Preserve manual breaks and wrap
        // at spaces only, leaving an unbroken identifier intact.
        // Permit up to a fifth reduction for the substituted face before
        // adding line breaks. Never split a value in the middle of a word.
        let limit = (wrap / (0.62 * size * 0.8)).floor() as usize;
        let mut column = 0;
        let mut space = None;
        let mut wrapped = String::new();
        for ch in text.chars() {
            if ch == ' ' {
                space = Some((wrapped.len(), column));
            }
            wrapped.push(ch);
            column += 1;
            if ch == '\n' {
                column = 0;
                space = None;
            } else if column > limit
                && let Some((offset, at)) = space.take()
            {
                wrapped.replace_range(offset..=offset, "\n");
                column -= at + 1;
            }
        }
        text = wrapped;
        let measured = text_width(&text, size);
        if measured > wrap {
            style.size = mm(size * (wrap / measured).max(0.8))?;
            b.warn(
                "btw_text_fit",
                &pos.name,
                "Substituted type reduced to fit the source paragraph.",
            );
        }
    }
    let size = style.size.mm();
    let w = text_width(&text, size);
    let h = text.split('\n').count() as f64 * size * 1.2;
    pos.add(b, w, h, Content::Text { text, style })
}

fn picture(r: &mut Reader<'_>, b: &mut Builder, pos: &Position) -> Result<()> {
    require(r.byte()? == 0)?;
    r.take(89)?;
    r.string()?; // source path; never dereference
    require(r.string()? == "png")?;
    r.take(32)?;
    let (h, w) = (r.mils()?, r.mils()?);
    require(r.dword()? == 1000 && r.byte()? <= 1)?;
    errors(r)?;
    require(r.dword()? == 0 && r.class()? == b"ImageHandle" && r.class()? == b"ImageHandleRef")?;
    require(r.dword()? == 1 && r.byte()? == 0)?;
    r.string()?;
    require(r.string()? == "png")?;
    let image = read_png(r.blob()?, b, &pos.name)?;
    r.take(148)?;
    pos.add(b, w, h, image)
}

fn line(r: &mut Reader<'_>, b: &mut Builder, mut pos: Position) -> Result<()> {
    let length = r.mils()?;
    let (x1, y1, x2, y2) = (r.mils()?, r.mils()?, r.mils()?, r.mils()?);
    r.take(4)?;
    let stroke = r.mils()?;
    require(x1 == x2 && (y2 - y1 - length).abs() < 0.000001 && length > 0. && stroke > 0.)?;
    r.take(37)?;
    errors(r)?;
    pos.x = x1;
    pos.y = y1;
    pos.rotation = Rotation::None;
    pos.anchor = 0;
    b.warn("btw_line_ink", &pos.name, "Divider converted to black ink.");
    pos.add(
        b,
        stroke,
        length,
        Content::Line {
            end: point(0., length)?,
            stroke: mm(stroke)?,
        },
    )
}

// Caption options and the enclosing barcode each carry a separate error policy.
fn barcode_options(r: &mut Reader<'_>, offset: usize) -> Result<()> {
    r.take(offset - 6)?;
    errors(r)?;
    r.take(1431)?;
    errors(r)?;
    r.expect(&[1, 0, 1, 0, 0, 0, 0, 255, 255, 255, 255])
}

fn data_matrix(
    r: &mut Reader<'_>,
    b: &mut Builder,
    pos: &mut Position,
    table: String,
) -> Result<()> {
    require(!table.is_empty() && r.string()? == table)?;
    let field = r.string()?;
    require(!field.trim().is_empty() && r.string()?.is_empty())?;
    let delimiters = (r.string()?, r.string()?);
    require(
        matches!(
            (delimiters.0.as_str(), delimiters.1.as_str()),
            ("", "") | ("[", "]")
        ) && r.string()?.is_empty(),
    )?;
    require(r.byte()? == 0 && r.byte()? <= 1)?;
    r.expect(&[255, 255, 1])?;
    r.string()?; // saved example, not a default
    r.expect(&[1, 255, 255, 255, 254, 255, 0])?;
    let font = r.word()?;
    match font {
        0 => {
            r.expect(&[255; 8])?;
        }
        1 => {
            r.take(202)?;
        }
        _ => return Err(invalid()),
    }
    let module = r.mils()? / 100.;
    require(module > 0. && r.word()? == 0)?;
    r.take(14)?;
    let short = r.0.get(1927..1930) == Some(WIDE);
    barcode_options(r, if short { 1933 } else { 2295 })?;
    r.expect(&[0, 0, 0, 0, 0, 0, 255, 255, 26, 0, 0, 0, 0, 252, 255, 0, 0])?;
    let (cols, rows) = (r.word()?, r.word()?);
    let symbology = Symbology::DataMatrixSquare(cols);
    require(cols == rows && pos.anchor == 0 && pos.rotation == Rotation::None)?;
    if !Symbology::valid_square_grid(cols) {
        return Err(unsupported(
            &pos.name,
            "Unsupported square ECC200 grid. Check the saved row and column counts.",
        ));
    }
    r.take(12)?;
    require(
        b.template
            .variables
            .insert(
                field.clone(),
                Variable {
                    kind: ValueType::Text,
                    default: None,
                },
            )
            .is_none(),
    )?;
    b.migration_blocker(
        EXTERNAL_MERGE,
        &pos.name,
        format!("Map external field {field:?} to a local record key. Supply data for each label."),
    );
    b.warn("btw_matrix",&pos.name,format!("Preserved the saved {cols}×{rows} ECC200 grid. Larger records must fit this grid; verify capacity and quiet zones on each output device."));
    pos.x -= module;
    pos.y -= module;
    let edge = f64::from(cols + 2) * device_extent(module);
    pos.add(
        b,
        edge,
        edge,
        Content::Barcode {
            value: Expr::Field(field),
            style: BarcodeStyle {
                symbology,
                module: mm(module)?,
                human_readable: false,
            },
        },
    )
}

// Leave room for dot rounding on thermal printers without shifting the ink.
fn device_extent(module: f64) -> f64 {
    [203., 300., 600.].into_iter().fold(module, |max, dpi| {
        max.max((module * dpi / 25.4).round() * 25.4 / dpi)
    })
}

fn linear_code(
    r: &mut Reader<'_>,
    b: &mut Builder,
    pos: &mut Position,
    mut value: String,
    upc: bool,
) -> Result<()> {
    duplicate(r, &value)?;
    r.expect(b"\xff\xff\xff\xfe\xff\0\0\0")?;
    r.expect(&[255; 8])?;
    let module = r.mils()? / 100.;
    require(module > 0. && r.word()? == 0 && pos.anchor == 0 && pos.rotation == Rotation::None)?;
    let height = r.mils()?;
    barcode_options(r, 1969 - 26)?;
    let symbology = if upc {
        r.take(16)?;
        r.expect(&[255, 255])?;
        require(value.len() == 11)?;
        value.push(char::from(
            b'0' + expr::gs1::check_digit(&value).ok_or_else(invalid)?,
        ));
        Symbology::Upca
    } else {
        r.take(8)?;
        Symbology::Code128
    };
    let modules = barcode::encode(symbology, &value).map_err(|_| invalid())?;
    let [_, right, _, left] = modules.quiet();
    pos.x -= left as f64 * module;
    let width = (modules.width() + left + right) as f64 * device_extent(module);
    b.warn(
        "btw_caption",
        &pos.name,
        "Review the generated human-readable barcode caption and spacing.",
    );
    pos.add(
        b,
        width,
        height + 3.25,
        Content::Barcode {
            value: Expr::Literal(value),
            style: BarcodeStyle {
                symbology,
                module: mm(module)?,
                human_readable: true,
            },
        },
    )
}
