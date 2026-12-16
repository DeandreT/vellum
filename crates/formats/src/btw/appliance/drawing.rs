use super::*;
use crate::ingest::{bounds, mm, point};
use face::Face;
use ir::{Align, Content, Ink, Length, PathOp, Position, ShapeStyle};

pub(super) mod television;

pub(super) struct Object {
    pub name: String,
    pub layer: [u8; 16],
    x: f64,
    y: f64,
    anchor: u8,
    parts: Vec<Part>,
}

struct Part {
    content: Content,
    ink: Ink,
    width: f64,
    height: f64,
    dx: f64,
    dy: f64,
    condition: Option<Expr>,
    replacement: bool,
}
impl Part {
    fn new(content: Content, width: f64, height: f64) -> Self {
        Self {
            content,
            ink: Ink::Black,
            width,
            height,
            dx: 0.,
            dy: 0.,
            condition: None,
            replacement: false,
        }
    }
}

fn shifted(mut y: Expr, dy: f64) -> Result<Expr> {
    let Expr::DecimalCases {
        cases, fallback, ..
    } = &mut y
    else {
        return Err(invalid());
    };
    for value in cases.iter_mut().map(|c| &mut c.value).chain([fallback]) {
        let mm = Position::coordinate(value).ok_or_else(invalid)?.mm() + dy;
        *value = format!("{mm:.6}");
    }
    Ok(y)
}

impl Object {
    pub(super) fn opaque_frame(&self) -> Option<[u64; 4]> {
        let [part] = self.parts.as_slice() else {
            return None;
        };
        if self.anchor != 4
            || part.condition.is_some()
            || !matches!(&part.content, Content::RgbRaster { .. })
        {
            return None;
        }
        Some([self.x, self.y, part.width, part.height].map(f64::to_bits))
    }

    pub(super) fn verify_anchor(&self, x: f64, y: f64) -> Result<()> {
        // Both the record X and the open/end reset Y must quantize to
        // the saved anchor. Neither cached values nor pixel DPI set units.
        if !anchor_matches(self.x, x) || !anchor_matches(self.y, y) {
            return Err(unsupported(
                &self.name,
                "The object coordinates do not corroborate millimetre placement. Check the document units.",
            ));
        }
        Ok(())
    }

    pub(super) fn add(
        self,
        b: &mut Builder,
        visibility: Option<Expr>,
        movement: Option<rules::Move>,
    ) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        for part in self.parts {
            require(part.condition.is_none() || visibility.is_none())?;
            let dx = part.dx - part.width * f64::from(self.anchor % 3) / 2.;
            let dy = part.dy - part.height * f64::from(self.anchor / 3) / 2.;
            let x = movement.as_ref().map_or(self.x, |m| m.x);
            let el = b.push(
                bounds(x + dx, self.y + dy, part.width, part.height)?,
                part.content,
            );
            el.name.clone_from(&self.name);
            el.ink = part.ink;
            el.show_when = part.condition.or_else(|| visibility.clone());
            if let Some(m) = &movement {
                el.position = Some(Position {
                    x: None,
                    y: Some(shifted(m.y.clone(), dy - m.offset)?),
                });
            }
            ids.push(el.id.clone());
        }
        Ok(ids)
    }
}

fn anchor_matches(saved: f64, mm: f64) -> bool {
    // Both inputs are quantized to at most six fractional mm digits.
    let nm = |v: f64| (v * 1_000_000.).round() as i64;
    nm(mm).div_euclid(nm(MIL)) == nm(saved).div_euclid(nm(MIL))
}

#[cfg(test)]
#[test]
fn matched_anchor_quantizes_once() {
    assert!(anchor_matches(1300. * MIL, 33.04));
    assert!(!anchor_matches(1301. * MIL, 33.04));
    assert!(!anchor_matches(1300. * MIL, 1.3));
}

pub(super) fn read(
    r: &mut Reader<'_>,
    b: &mut Builder,
    a: &mut Archive,
    class: &[u8],
    fonts: &FontMap,
) -> Result<Object> {
    let x = r.mils()?;
    let y = r.mils()?;
    r.expect(&[0; 8])?;
    let rotation = r.dword()?;
    r.string()?; // editor selection
    require(
        r.string()?.is_empty()
            && r.string()?.is_empty()
            && r.dword()? == 0
            && r.string()?.is_empty(),
    )?;
    r.expect(&[0, 1])?;
    let anchor = r.byte()?;
    require(anchor <= 8 && (rotation == 0 || (class == b"ShapeData" && rotation == 2)))?;
    r.take(21)?;
    let name = label(r)?;
    let layer = r.take(16)?.try_into().map_err(|_| invalid())?;
    r.expect(&[255, 255])?;
    let mut obj = Object {
        name,
        layer,
        x,
        y,
        anchor,
        parts: Vec::new(),
    };
    match class {
        b"ShapeData" => obj.parts.push(arrow(r, rotation)?),
        b"LineData" => {
            let length = r.mils()?;
            let (x1, y1, x2, y2) = (r.mils()?, r.mils()?, r.mils()?, r.mils()?);
            r.dword()?;
            let stroke = r.mils()?;
            require(stroke > 0. && length > 0. && y1 == y2 && (x2 - x1 - length).abs() < 1e-6)?;
            r.take(37)?;
            obj.x = x1;
            obj.y = y1;
            obj.anchor = 0;
            obj.parts.push(Part::new(
                Content::Line {
                    end: point(length, 0.)?,
                    stroke: mm(stroke)?,
                },
                length,
                stroke,
            ));
        }
        b"PictureData" | b"TextData" => {
            require(r.byte()? <= 1)?;
            r.string()?;
            require(r.dword()? == 0)?;
            let n = r.word()?;
            if class == b"PictureData" {
                require(n == 1)?;
                obj.parts.push(picture(r, b, a, &obj.name)?);
            } else {
                obj.parts = text(r, b, a, &obj, n, fonts)?;
            }
            // Nested background box, not another printable element.
            r.string()?;
            require(
                r.string()?.is_empty()
                    && r.string()?.is_empty()
                    && r.dword()? == 0
                    && r.string()?.is_empty(),
            )?;
            r.expect(&[0, 1])?;
            r.take(22)?;
            r.string()?;
            r.take(16)?;
            r.expect(&[255, 255, 0, 0, 0, 0, 255, 255])?;
        }
        _ => {
            return Err(unsupported(
                &obj.name,
                "Convert this object to a supported editable shape or embedded image.",
            ));
        }
    }
    r.expect(&[255, 255])?;
    Ok(obj)
}

fn picture(r: &mut Reader<'_>, b: &mut Builder, a: &mut Archive, name: &str) -> Result<Part> {
    require(r.word()? == a.screen && r.string()?.is_empty())?;
    a.allocate(1)?;
    require(a.options(r)? == data::Presentation::Text)?;
    r.string()?;
    r.take(74)?;
    let intrinsic = (r.dword()?, r.dword()?);
    require(r.dword()? == u32::MAX && r.dword()? == 1)?;
    r.string()?; // historical path, not a resource
    require(r.string()? == "jpg")?;
    for _ in 0..3 {
        require(r.string()?.is_empty())?;
    }
    let mode = r.dword()?;
    require(r.dword()? == 1 && r.dword()? == 0)?;
    let units = (r.dword()?, r.dword()?);
    let height = r.dword()?;
    let width = r.dword()?;
    let scale = r.dword()?;
    r.expect(&[0, 1, 0, 0, 0, 0, 0, 0, 0])?;
    for class in [b"ImageHandle".as_slice(), b"ImageHandleRef"] {
        require(a.class(r)? == class)?;
        a.allocate(1)?;
    }
    require(r.dword()? == 1 && r.byte()? == 0)?;
    r.string()?;
    require(r.string()? == "jpg")?;
    let bytes = r.blob()?;
    let (content, px, py) = jpeg_color(bytes, b, name)?;
    let (w, h) = image_extent(
        bytes,
        (px, py),
        intrinsic,
        mode,
        units,
        (width, height),
        scale,
    )?;
    if !matches!(&content, Content::RgbRaster { .. }) {
        b.migration_blocker(
            DYNAMIC_LAYOUT,
            name,
            "Preserve the original color artwork before printing.",
        );
    }
    r.take(42)?;
    Ok(Part::new(content, w, h))
}

// The APP0 density describes the embedded resource, not its frame on
// the label. The archive stores both, in opposite axis order.
fn image_extent(
    bytes: &[u8],
    pixels: (u32, u32),
    intrinsic: (u32, u32),
    mode: u32,
    units: (u32, u32),
    frame: (u32, u32),
    scale: u32,
) -> Result<(f64, f64)> {
    let mut r = Reader(bytes);
    r.expect(b"\xff\xd8\xff\xe0")?;
    let length = r.word()?.swap_bytes();
    require(length >= 16 && usize::from(length) <= r.0.len() + 2)?;
    r.expect(b"JFIF\0\x01")?;
    r.byte()?;
    require(r.byte()? == 1)?;
    for (px, mils) in [(pixels.0, intrinsic.0), (pixels.1, intrinsic.1)] {
        let dpi = u64::from(r.word()?.swap_bytes());
        // Native extents are quantized to whole mils.
        require(
            dpi > 0 && mils > 0 && (u64::from(mils) * dpi).abs_diff(u64::from(px) * 1000) <= dpi,
        )?;
    }
    require(scale > 0 && frame.0 > 0 && frame.1 > 0)?;
    let (w, h) = match (mode, units) {
        (0, (0, 0)) => frame,
        (2, (1, 1)) => intrinsic,
        _ => {
            return Err(unsupported(
                "Artwork",
                "Choose intrinsic sizing or a fixed picture frame.",
            ));
        }
    };
    Ok((f64::from(w) * MIL, f64::from(h) * MIL))
}

#[cfg(test)]
#[test]
fn frame_can_override_embedded_density() {
    let header = b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01\x01\x01\0\xc8\0\xc8\0\0";
    let extent =
        |mode, units, size| image_extent(header, (400, 600), size, mode, units, (1000, 1500), 1000);
    assert_eq!(
        extent(0, (0, 0), (2000, 3000)).unwrap(),
        (1000. * MIL, 1500. * MIL)
    );
    assert_eq!(
        extent(2, (1, 1), (2000, 3000)).unwrap(),
        (2000. * MIL, 3000. * MIL)
    );
    assert!(extent(2, (1, 1), (1000, 1500)).is_err());
    assert!(extent(0, (1, 1), (2000, 3000)).is_err());
}

fn arrow(r: &mut Reader<'_>, rotation: u32) -> Result<Part> {
    require(r.string()? == "Arrow" && r.dword()? == 2 && r.string()? == "ArrowHeight")?;
    let fraction = f64::from(f32::from_bits(r.dword()?));
    require(
        fraction > 0.
            && fraction < 1.
            && r.string()? == "Thickness"
            && r.dword()? == 1f32.to_bits(),
    )?;
    let (h, w) = (r.mils()?, r.mils()?);
    require(h > 0. && w > 0.)?;
    // Both accepted orientations yield a left tip. The second has
    // compensating transforms; these flags do not select outline vs fill.
    require(matches!(
        (rotation, r.take(7)?),
        (0, [0, 0, 0, 0, 0, 0, 0]) | (2, [1, 0, 0, 0, 0, 1, 0])
    ))?;
    r.dword()?; // stored pen width, no separate outline
    r.expect(&[0; 16])?;
    require(r.dword()? == 1f32.to_bits() && r.dword()? == 1f32.to_bits())?;
    require(r.dword()? == 1)?;
    for _ in 0..2 {
        require(r.dword()? == 1 && r.dword()? == 255 && r.byte()? == 0)?;
    }
    let mut path = Vec::new();
    for (x, y) in [
        (0., h / 2.),
        (fraction * w, 0.),
        (w, 0.),
        (w, h),
        (fraction * w, h),
    ] {
        let to = point(x, y)?;
        path.push(if path.is_empty() {
            PathOp::Move { to }
        } else {
            PathOp::Line { to }
        });
    }
    path.push(PathOp::Close);
    let style = ShapeStyle {
        fill: true,
        stroke: Length::ZERO,
    };
    Ok(Part::new(Content::Vector { path, style }, w, h))
}

fn text(
    r: &mut Reader<'_>,
    b: &mut Builder,
    a: &mut Archive,
    obj: &Object,
    n: u16,
    fonts: &FontMap,
) -> Result<Vec<Part>> {
    require(matches!(n, 1 | 3))?;
    let mut runs = Vec::new();
    for _ in 0..n {
        let mut peek = *r;
        let expr = if peek.word()? & 0x8000 != 0 {
            require(n == 1 && a.class(r)? == b"ScriptDs" && r.string()?.is_empty())?;
            a.allocate(1)?;
            require(a.options(r)? == data::Presentation::Text)?;
            let expr = rules::text(&a.calculation(r)?, &a.fields).map_err(|_| {
                unsupported(
                    &obj.name,
                    "Replace this inline calculation with complete numeric intervals.",
                )
            })?;
            require(r.string()?.is_empty())?;
            expr
        } else {
            let (key, expr) = a.sources.get(&r.word()?).ok_or_else(invalid)?;
            require(r.string()? == *key)?;
            expr.clone()
        };
        require(r.word()? == u16::from(n > 1))?;
        let face = if n > 1 {
            Some(Face::read(Reader(r.take(155)?), b, &obj.name, fonts)?)
        } else {
            None
        };
        runs.push((expr, face));
    }
    // The final styled run includes the first terminator word. Plain
    // references have no face record, so that word is still outstanding.
    if n == 1 {
        r.expect(&[255; 2])?;
    }
    r.expect(&[255; 6])?;
    let settings = r.take(307)?;
    let mut record = Reader(settings);
    require(record.dword()? == 0)?;
    record.take(122)?;
    if n > 1 {
        return scale(runs, obj.anchor);
    }
    let mut face = Face::read(record, b, &obj.name, fonts)?;
    if face.replacement() && !television::known_settings(settings) {
        b.migration_blocker(
            DYNAMIC_LAYOUT,
            &obj.name,
            "The single-line fitting or face settings differ from the verified layout.",
        );
    }
    let (value, _) = runs.pop().ok_or_else(invalid)?;
    let stock = b.template.stock.width.mm();
    let available = match obj.anchor % 3 {
        0 => stock - obj.x,
        1 => {
            face.style.align = Align::Center;
            2. * obj.x.min(stock - obj.x)
        }
        _ => {
            face.style.align = Align::Right;
            obj.x
        }
    };
    let (width, height) = match &value {
        Expr::DecimalCases {
            cases, fallback, ..
        } => {
            let (mut w, mut h) = (0_f64, 0_f64);
            for text in cases.iter().map(|c| &c.value).chain([fallback]) {
                let m = face.measure(text)?;
                w = w.max(m.width);
                h = h.max(m.height);
            }
            require(w > 0. && h > 0.)?;
            (w, h)
        }
        _ => {
            if let Some(digits) = television::digits(obj, &face) {
                let m = face.measure(digits)?;
                (m.width, m.height)
            } else {
                (available, face.measure("0123456789,")?.height)
            }
        }
    };
    let mut part = Part::new(face.content(value), width, height);
    part.ink = face.ink;
    part.replacement = face.replacement();
    Ok(vec![part])
}

// Each run has its own point size and weight. Preserve those rather than
// concatenating the strings under a single style. Only one state is visible.
type Run = (Expr, Option<Face>);
fn scale(runs: Vec<Run>, anchor: u8) -> Result<Vec<Part>> {
    require(anchor == 0)?;
    let mut parts = Vec::new();
    let Expr::DecimalCases {
        field,
        cases,
        fallback,
    } = &runs[0].0
    else {
        return Err(invalid());
    };
    require(cases.len() <= 16)?;
    for index in 0..=cases.len() {
        let mut x = 0.;
        let mut baseline: f64 = 0.;
        let start = parts.len();
        for (expr, face) in &runs {
            let Expr::DecimalCases {
                field: key,
                cases: edges,
                fallback: last,
            } = expr
            else {
                return Err(invalid());
            };
            require(
                key == field
                    && edges.len() == cases.len()
                    && edges
                        .iter()
                        .zip(cases)
                        .all(|(a, b)| a.op == b.op && a.threshold == b.threshold),
            )?;
            let text = edges.get(index).map_or(last, |e| &e.value);
            if text.is_empty() {
                continue;
            }
            let face = face.as_ref().ok_or_else(invalid)?;
            let m = face.measure(text)?;
            let mut part = Part::new(face.content(Expr::Literal(text.clone())), m.width, m.height);
            let mut condition = cases.clone();
            for (i, c) in condition.iter_mut().enumerate() {
                c.value = (i == index).to_string();
            }
            part.condition = Some(Expr::DecimalCases {
                field: field.clone(),
                cases: condition,
                fallback: (index == cases.len()).to_string(),
            });
            part.ink = face.ink;
            part.dx = x + m.bearing;
            part.dy = -m.baseline;
            x += m.advance;
            baseline = baseline.max(m.baseline);
            parts.push(part);
        }
        for part in &mut parts[start..] {
            part.dy += baseline;
        }
    }
    require(!parts.is_empty() && !fallback.contains('\n'))?;
    Ok(parts)
}
