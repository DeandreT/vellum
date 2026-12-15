use ir::{
    Bounds, Content, Element, Ink, Length, PathOp, Point, Rotation, ShapeStyle, Stock, Template,
    TextStyle, Unit,
};

use crate::{Diagnostic, FormatError, Imported, InputFormat, Severity, scene::estimate_width};

pub(crate) fn mm(value: f64) -> Result<Length, FormatError> {
    Ok(Length::new(value, Unit::Mm)?)
}

pub(crate) fn point(x: f64, y: f64) -> Result<Point, FormatError> {
    Ok(Point {
        x: mm(x)?,
        y: mm(y)?,
    })
}

pub(crate) fn bounds(x: f64, y: f64, width: f64, height: f64) -> Result<Bounds, FormatError> {
    Ok(Bounds {
        x: mm(x)?,
        y: mm(y)?,
        width: mm(width)?,
        height: mm(height)?,
    })
}

pub(crate) fn text_width(text: &str, size: f64) -> f64 {
    text.lines()
        .map(|line| estimate_width(&line.replace('\t', "    "), size))
        .fold(size, f64::max)
}

pub(crate) fn text_style(size: f64) -> Result<TextStyle, FormatError> {
    Ok(TextStyle {
        size: mm(size)?,
        align: Default::default(),
        bold: false,
    })
}

pub(crate) struct Builder {
    pub format: InputFormat,
    pub template: Template,
    pub diagnostics: Vec<Diagnostic>,
    retained_pixels: u64,
}

impl Builder {
    pub fn new(
        format: InputFormat,
        name: &str,
        width: f64,
        height: f64,
    ) -> Result<Self, FormatError> {
        let template = Template::new(
            name,
            Stock {
                width: mm(width)?,
                height: mm(height)?,
                margins: Default::default(),
                orientation: Default::default(),
                gap: Length::ZERO,
            },
        );
        Ok(Self {
            format,
            template,
            diagnostics: Vec::new(),
            retained_pixels: 0,
        })
    }

    /// Reserve space before expanding a compressed or packed image.
    pub fn reserve_raster(
        &mut self,
        pixels: u64,
        location: impl ToString,
    ) -> Result<(), FormatError> {
        let remaining = ir::MAX_RETAINED_PIXELS as u64 - self.retained_pixels;
        if pixels > remaining {
            return Err(self.error(location, "total decoded raster pixel limit exceeded"));
        }
        self.retained_pixels += pixels;
        Ok(())
    }

    pub fn push(&mut self, bounds: Bounds, content: Content) -> &mut Element {
        let id = format!("element-{}", self.template.elements.len() + 1);
        self.template.elements.push(Element {
            id,
            show_when: None,
            position: None,
            name: String::new(),
            bounds,
            content,
            rotation: Rotation::None,
            ink: Ink::Black,
            reverse: false,
        });
        let index = self.template.elements.len() - 1;
        &mut self.template.elements[index]
    }

    pub fn path(
        &mut self,
        mut path: Vec<PathOp>,
        style: ShapeStyle,
    ) -> Result<&mut Element, FormatError> {
        let mut limits = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        let mut visit = |p: &mut Point| {
            limits[0] = limits[0].min(p.x.mm());
            limits[1] = limits[1].min(p.y.mm());
            limits[2] = limits[2].max(p.x.mm());
            limits[3] = limits[3].max(p.y.mm());
            Ok(())
        };
        visit_path(&mut path, &mut visit)?;
        let [x, y, r, b] = limits;
        visit_path(&mut path, &mut |p| {
            *p = point(p.x.mm() - x, p.y.mm() - y)?;
            Ok(())
        })?;
        let bounds = bounds(x, y, (r - x).max(0.001), (b - y).max(0.001))?;
        Ok(self.push(bounds, Content::Vector { path, style }))
    }

    pub fn warn(&mut self, code: &str, location: impl ToString, message: impl ToString) {
        self.diagnostics
            .push(Diagnostic::warning(code, location, message));
    }

    pub fn unsupported(&mut self, location: impl ToString, message: impl ToString) {
        self.diagnostics
            .push(Diagnostic::unsupported(location, message));
    }

    pub fn migration_blocker(
        &mut self,
        code: &str,
        location: impl ToString,
        message: impl ToString,
    ) {
        self.diagnostics.push(Diagnostic::new(
            Severity::Unsupported,
            code,
            location,
            message,
        ));
    }

    pub fn require_counter_mapping(&mut self, location: impl ToString) {
        self.migration_blocker(
            crate::migration::COUNTER_STATE,
            location,
            "Continuing counters require explicit live-state mapping. A saved start value is not the next live value.",
        );
    }

    pub fn error(&self, location: impl ToString, message: impl ToString) -> FormatError {
        FormatError::parse(self.format, location, message)
    }

    pub fn finish(self) -> Imported {
        Imported {
            template: self.template,
            diagnostics: self.diagnostics,
        }
    }
}

fn visit_path(
    path: &mut [PathOp],
    visit: &mut impl FnMut(&mut Point) -> Result<(), FormatError>,
) -> Result<(), FormatError> {
    for op in path {
        match op {
            PathOp::Move { to } | PathOp::Line { to } => visit(to)?,
            PathOp::Cubic {
                control1,
                control2,
                to,
            } => {
                visit(control1)?;
                visit(control2)?;
                visit(to)?;
            }
            PathOp::Close => (),
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Affine {
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    pub fn apply(self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    pub fn concat(self, rhs: Self) -> Self {
        let (e, f) = self.apply(rhs.e, rhs.f);
        Self {
            a: self.a * rhs.a + self.c * rhs.b,
            b: self.b * rhs.a + self.d * rhs.b,
            c: self.a * rhs.c + self.c * rhs.d,
            d: self.b * rhs.c + self.d * rhs.d,
            e,
            f,
        }
    }

    pub fn rotation(self) -> Option<Rotation> {
        let near_zero = |n: f64| n.abs() < 0.000_000_1;
        match (self.a, self.b, self.c, self.d) {
            (a, b, c, d) if near_zero(b) && near_zero(c) && a > 0.0 && d > 0.0 => {
                Some(Rotation::None)
            }
            (a, b, c, d) if near_zero(a) && near_zero(d) && b > 0.0 && c < 0.0 => {
                Some(Rotation::Degree90)
            }
            (a, b, c, d) if near_zero(b) && near_zero(c) && a < 0.0 && d < 0.0 => {
                Some(Rotation::Degree180)
            }
            (a, b, c, d) if near_zero(a) && near_zero(d) && b < 0.0 && c > 0.0 => {
                Some(Rotation::Degree270)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_repeated_raster_expansion_before_allocating() {
        let mut builder = Builder::new(InputFormat::Pdf, "test", 50.0, 50.0).unwrap();
        let pixels = ir::MAX_RETAINED_PIXELS as u64;
        builder.reserve_raster(pixels / 2, "first").unwrap();
        builder.reserve_raster(pixels / 2, "second").unwrap();
        let error = builder.reserve_raster(1, "third").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("total decoded raster pixel limit")
        );
    }
}
