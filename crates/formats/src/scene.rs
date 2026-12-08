use barcode::{Modules, encode};
use expr::Bindings;
use ir::{Align, Content, Dpi, Element, Record, Rotation, Symbology, Template, TextStyle, Unit};

use crate::{Diagnostic, FormatError, OutputFormat};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub(crate) enum Resolved {
    Text(String, TextStyle),
    Barcode { value: String, modules: Modules },
    Other,
}

pub(crate) struct Item<'a> {
    pub element: &'a Element,
    pub resolved: Resolved,
}

pub(crate) struct Scene<'a> {
    pub template: &'a Template,
    pub items: Vec<Item<'a>>,
    pub diagnostics: Vec<Diagnostic>,
    pub width: f64,
    pub height: f64,
}

impl<'a> Scene<'a> {
    pub fn new(
        template: &'a Template,
        record: &Record,
        format: OutputFormat,
    ) -> Result<Self, FormatError> {
        template.validate()?;
        let bindings =
            Bindings::new(&template.variables, record).map_err(|source| FormatError::Binding {
                element: "record".into(),
                source,
            })?;
        let (width, height) = template.stock.page_size();
        let mut scene = Self {
            template,
            items: Vec::new(),
            diagnostics: Vec::new(),
            width: width.mm(),
            height: height.mm(),
        };
        for element in &template.elements {
            let bind = |expression| {
                bindings
                    .evaluate(expression)
                    .map_err(|source| FormatError::Binding {
                        element: element.id.clone(),
                        source,
                    })
            };
            let resolved = match &element.content {
                Content::Text { text, style } => Resolved::Text(text.clone(), *style),
                Content::Field { value, style } => Resolved::Text(bind(value)?, *style),
                Content::Barcode { value, style } => {
                    let value = bind(value)?;
                    let modules =
                        encode(style.symbology, &value).map_err(|source| FormatError::Barcode {
                            element: element.id.clone(),
                            source,
                        })?;
                    Resolved::Barcode { value, modules }
                }
                _ => Resolved::Other,
            };
            let outside = outside_page(element, scene.width, scene.height);
            if outside {
                scene.diagnostics.push(Diagnostic::warning(
                    "outside_stock",
                    &element.id,
                    "Element bounds extend outside the stock.",
                ));
            }
            if matches!(resolved, Resolved::Barcode { .. }) && outside {
                // An imported stock can carry approximate text bounds, but never print a clipped code.
                return Err(FormatError::render(
                    &element.id,
                    "barcode bounds cross the stock edge",
                ));
            }
            if let Resolved::Text(ref text, _) = resolved
                && text
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t')
            {
                return Err(FormatError::render(
                    &element.id,
                    "text contains unsupported control characters",
                ));
            }
            scene.items.push(Item { element, resolved });
        }
        if template.stock.gap.mm() > 0.0 && matches!(format, OutputFormat::Zpl | OutputFormat::Cpcl)
        {
            scene.diagnostics.push(Diagnostic::warning(
                "printer_stock",
                "stock",
                "Configure label gap on the device; this target does not encode the gap.",
            ));
        }
        Ok(scene)
    }
}

fn outside_page(element: &Element, width: f64, height: f64) -> bool {
    let bounds = element.bounds;
    let (x, y, w, h) = (
        bounds.x.mm(),
        bounds.y.mm(),
        bounds.width.mm(),
        bounds.height.mm(),
    );
    let (l, t, r, b) = match element.rotation {
        Rotation::None => (x, y, x + w, y + h),
        Rotation::Degree90 => (x - h, y, x, y + w),
        Rotation::Degree180 => (x - w, y - h, x, y),
        Rotation::Degree270 => (x, y - w, x + h, y),
    };
    let slack = 0.000_01;
    l < -slack || t < -slack || r > width + slack || b > height + slack
}

pub(crate) struct BarcodeLayout<'a> {
    pub black: Vec<Rect>,
    pub mask: Rect,
    pub caption: Option<(&'a str, f64, f64, f64)>,
}

impl Item<'_> {
    pub fn barcode(&self, dpi: Option<Dpi>) -> Result<BarcodeLayout<'_>, FormatError> {
        let Resolved::Barcode { modules, .. } = &self.resolved else {
            return Err(FormatError::render(&self.element.id, "not a barcode"));
        };
        let Content::Barcode { style, .. } = &self.element.content else {
            return Err(FormatError::render(
                &self.element.id,
                "missing barcode style",
            ));
        };
        let mut module = style.module.mm();
        if let Some(dpi) = dpi {
            let dots = style.module.dots(dpi);
            if dots < 1 {
                return Err(FormatError::render(
                    &self.element.id,
                    "barcode module is smaller than one target dot",
                ));
            }
            module = 25.4 * f64::from(dots) / f64::from(dpi.get());
        }
        let [top, right, bottom, left] = modules.quiet().map(|n| n as f64 * module);
        let bounds = self.element.bounds;
        let width = modules.width() as f64 * module + left + right;
        let linear = modules.height() == 1;
        let hri_size = if style.human_readable { 2.5 } else { 0.0 };
        let hri_space = hri_size * 1.3;
        let bearer = if style.symbology == Symbology::Itf14 {
            module * 4.0
        } else {
            0.0
        };
        let bar_height = if linear {
            bounds.height.mm() - hri_space - 2.0 * bearer
        } else {
            module
        };
        let height = if linear {
            bounds.height.mm()
        } else {
            modules.height() as f64 * module + top + bottom + hri_space
        };
        // Imports round dots into nanometres. Allow that rounding at exactly fitting edges.
        let slack = 0.000_01;
        if width > bounds.width.mm() + slack
            || height > bounds.height.mm() + slack
            || bar_height <= 0.0
        {
            return Err(FormatError::render(
                &self.element.id,
                format!(
                    "barcode and quiet zones require at least {width:.3} mm width and enough room for bars/caption at the selected module size"
                ),
            ));
        }
        let mut black: Vec<_> = modules
            .dark_runs()
            .map(|run| Rect {
                x: left + run.x as f64 * module,
                y: top + run.y as f64 * module + bearer,
                w: run.width as f64 * module,
                h: bar_height,
            })
            .collect();
        if bearer > 0.0 {
            let w = width - left - right;
            black.extend([
                Rect {
                    x: left,
                    y: 0.0,
                    w,
                    h: bearer,
                },
                Rect {
                    x: left,
                    y: bearer + bar_height,
                    w,
                    h: bearer,
                },
            ]);
        }
        let caption = if style.human_readable {
            let value = modules.human_readable();
            let text_width = estimate_width(value, hri_size);
            if text_width > bounds.width.mm() {
                return Err(FormatError::render(
                    &self.element.id,
                    "barcode caption would exceed its bounds",
                ));
            }
            Some((
                value,
                ((width - text_width) / 2.0).max(0.0),
                height - 0.3,
                hri_size,
            ))
        } else {
            None
        };
        Ok(BarcodeLayout {
            black,
            mask: Rect {
                x: 0.0,
                y: 0.0,
                w: width,
                h: height,
            },
            caption,
        })
    }
}

pub(crate) fn estimate_width(text: &str, size: f64) -> f64 {
    text.chars().count() as f64 * size * 0.62
}

pub(crate) fn text_lines(
    text: &str,
    style: TextStyle,
    width: f64,
) -> impl Iterator<Item = (String, f64, f64)> + '_ {
    text.split('\n').enumerate().map(move |(index, line)| {
        let line = line.replace('\t', "    ");
        let space = width - estimate_width(&line, style.size.mm());
        let x = match style.align {
            Align::Left => 0.0,
            Align::Center => space / 2.0,
            Align::Right => space,
        };
        (line, x, style.size.mm() * (1.0 + index as f64 * 1.2))
    })
}

pub(crate) fn dot_scale(dpi: Dpi) -> f64 {
    ir::Length::new(1.0, Unit::In)
        .map_or(25.4, ir::Length::mm)
        .recip()
        * f64::from(dpi.get())
}
