use barcode::{Modules, encode};
use expr::{BindingTrace, Bindings};
use ir::{
    Align, BarcodeStyle, BindingRole, Bounds, Content, Dpi, Element, Record, Rotation, Symbology,
    Template, TextStyle,
};

use crate::{Diagnostic, FormatError, OutputFormat, evidence::Trace, rows, typography};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub(crate) fn on_page(self, rotation: Rotation, bounds: Bounds) -> Self {
        let (x, y, w, h) = (self.x, self.y, self.w, self.h);
        let (x, y, w, h) = match rotation {
            Rotation::None => (x, y, w, h),
            Rotation::Degree90 => (-y - h, x, h, w),
            Rotation::Degree180 => (-x - w, -y - h, w, h),
            Rotation::Degree270 => (y, -x - w, h, w),
        };
        Self {
            x: x + bounds.x.mm(),
            y: y + bounds.y.mm(),
            w,
            h,
        }
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }

    pub(crate) fn crosses_page(self, width: f64, height: f64) -> bool {
        let slack = 0.000_01;
        self.x < -slack
            || self.y < -slack
            || self.x + self.w > width + slack
            || self.y + self.h > height + slack
    }
}

pub(crate) enum Resolved {
    Text(String, TextStyle),
    ShapedText(typography::Outline),
    Barcode { value: String, modules: Modules },
    Other,
}

pub(crate) struct Item<'a> {
    pub element: &'a Element,
    pub bounds: Bounds,
    pub resolved: Resolved,
    pub thermal_underlines: Vec<Rect>,
}

pub(crate) struct Scene<'a> {
    pub template: &'a Template,
    pub items: Vec<Item<'a>>,
    pub trace: Option<Trace<'a>>,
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
        Self::from_validated(template, record, format, |_| Ok(()))
    }

    /// Build a scene from a template already validated by the caller.
    pub(crate) fn from_validated(
        template: &'a Template,
        record: &Record,
        format: OutputFormat,
        charge: impl Fn(usize) -> Result<(), FormatError>,
    ) -> Result<Self, FormatError> {
        Self::resolve(template, record, format, charge, None)
    }

    pub(crate) fn resolve(
        template: &'a Template,
        record: &Record,
        format: OutputFormat,
        charge: impl Fn(usize) -> Result<(), FormatError>,
        trace: Option<Trace<'a>>,
    ) -> Result<Self, FormatError> {
        if format.is_thermal() {
            crate::thermal::require_monochrome(template)?;
        }
        let assets = crate::compatibility::resolve(template)?;
        let bindings =
            Bindings::new(&template.variables, record).map_err(|source| FormatError::Binding {
                element: "record".into(),
                source,
            })?;
        if let Some(form) = &template.operator_form {
            for field in &form.fields {
                let name = &field.variable;
                let variable = &template.variables[name];
                if variable.kind == ir::ValueType::Text
                    && variable.default.is_none()
                    && !matches!(record.get(name), Some(ir::Value::Text(text)) if !text.trim().is_empty())
                {
                    return Err(FormatError::Binding {
                        element: "operator form".into(),
                        source: expr::BindingError::Missing(name.clone()),
                    });
                }
            }
        }
        let (width, height) = template.stock.page_size();
        let mut scene = Self {
            template,
            items: Vec::new(),
            trace,
            diagnostics: Vec::new(),
            width: width.mm(),
            height: height.mm(),
        };
        for element in &template.elements {
            charge(element.id.len().saturating_mul(2).saturating_add(256))?;
            let mut reads = scene.trace.as_ref().map(|_| BindingTrace::new(None));
            let visible = match &element.show_when {
                None => true,
                Some(condition) => bindings
                    .evaluate_boolean_with_trace(condition, reads.as_mut())
                    .map_err(|source| {
                        FormatError::contextual_binding(
                            &element.id,
                            source,
                            scene.trace.is_some(),
                            || "layer visibility".into(),
                        )
                    })?,
            };
            let bind = |expression: &ir::Expr, role, trace: Option<&mut BindingTrace<'_>>| {
                bindings
                    .evaluate_with_trace(expression, role, trace)
                    .map_err(|source| FormatError::Binding {
                        element: element.id.clone(),
                        source,
                    })
            };
            let mut bounds = element.bounds;
            if let Some(position) = &element.position {
                for (axis, target) in [(&position.x, &mut bounds.x), (&position.y, &mut bounds.y)] {
                    if let Some(rule) = axis {
                        let axis = bind(rule, BindingRole::Position, reads.as_mut())?;
                        *target = ir::Position::coordinate(&axis).ok_or_else(|| {
                            FormatError::render(&element.id, "invalid dynamic coordinate")
                        })?;
                    }
                }
            }
            let bounds = template.placed_bounds(bounds)?;
            let absent = !visible && matches!(element.show_when, Some(ir::Expr::Present(_)));
            let mut thermal_underlines = Vec::new();
            let mut outlined_text = None;
            let mut first_glyph = 0;
            let resolved = match &element.content {
                Content::Text { text, style } => {
                    charge(text.len())?;
                    Resolved::Text(text.clone(), *style)
                }
                Content::Field {
                    value: value @ ir::Expr::Gs1(_),
                    style,
                } if absent => {
                    bindings
                        .validate_hidden_payload_with_trace(value, None, reads.as_mut())
                        .map_err(|source| FormatError::Binding {
                            element: element.id.clone(),
                            source,
                        })?;
                    Resolved::Text(String::new(), *style)
                }
                Content::Field { value, style } => {
                    let text = bind(value, BindingRole::Value, reads.as_mut())?;
                    charge(text.len())?;
                    Resolved::Text(text, *style)
                }
                Content::ShapedText { value, style } => {
                    let text = bind(value, BindingRole::Value, reads.as_mut())?;
                    let outline = typography::layout(
                        &text,
                        &element.id,
                        element.bounds,
                        style,
                        &assets,
                        &mut scene.diagnostics,
                        &charge,
                    )?;
                    if reads.is_some() {
                        outlined_text = Some(text);
                    }
                    Resolved::ShapedText(outline)
                }
                Content::RichText { spans, style } => {
                    let (mut outline, marks) = typography::rich_layout(
                        spans,
                        &element.id,
                        bounds,
                        style,
                        &assets,
                        &mut scene.diagnostics,
                        &charge,
                    )?;
                    if format.is_thermal() {
                        // The single rich line emits its underline paths before its glyphs.
                        // Only the printer rasterizer replaces them with device-aligned marks.
                        outline.drain(..marks.len());
                        thermal_underlines = marks;
                    } else {
                        // Keep PNG/SVG/PDF paint intact, but an underline alone
                        // is not evidence of the text it decorates.
                        first_glyph = marks.len();
                    }
                    if reads.is_some() {
                        outlined_text = Some(spans.iter().map(|span| span.text.as_str()).collect());
                    }
                    Resolved::ShapedText(outline)
                }
                Content::RepeatRows { layout } => Resolved::ShapedText(rows::layout(
                    element,
                    layout,
                    &assets,
                    &bindings,
                    &mut scene.diagnostics,
                    &charge,
                    scene.trace.as_mut().map(|trace| (trace, bounds)),
                )?),
                Content::Barcode { value, style } if absent => {
                    bindings
                        .validate_hidden_payload_with_trace(
                            value,
                            Some(style.symbology),
                            reads.as_mut(),
                        )
                        .map_err(|source| FormatError::Binding {
                            element: element.id.clone(),
                            source,
                        })?;
                    Resolved::Other
                }
                Content::Barcode { value, style } => {
                    let value = bind(value, BindingRole::Value, reads.as_mut())?;
                    charge(value.len().saturating_mul(32))?;
                    let modules =
                        encode(style.symbology, &value).map_err(|source| FormatError::Barcode {
                            element: element.id.clone(),
                            source,
                        })?;
                    Resolved::Barcode { value, modules }
                }
                _ => Resolved::Other,
            };
            let outside = local_bounds(element)
                .on_page(element.rotation, bounds)
                .crosses_page(scene.width, scene.height);
            if element.position.is_some() {
                let text = match &resolved {
                    Resolved::Text(text, style) => Some((text.as_str(), *style)),
                    _ => None,
                };
                if outside
                    || paint_bounds(element, bounds, text).crosses_page(scene.width, scene.height)
                {
                    return Err(FormatError::render(
                        &element.id,
                        "dynamic layer crosses the stock edge",
                    ));
                }
            }
            if outside && matches!(element.content, Content::RepeatRows { .. }) {
                return Err(FormatError::render(
                    &element.id,
                    "repeating row region crosses the stock edge",
                ));
            }
            if outside {
                scene.diagnostics.push(Diagnostic::warning(
                    "outside_stock",
                    &element.id,
                    "Element bounds extend outside the stock.",
                ));
            }
            if matches!(element.content, Content::Barcode { .. }) && outside {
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
            let item = Item {
                element,
                bounds,
                resolved,
                thermal_underlines,
            };
            if let (Some(trace), Some(reads)) = (&mut scene.trace, reads) {
                trace.layer(&item, visible, reads, outlined_text.as_deref(), first_glyph)?;
            }
            // A hidden layer still undergoes binding, geometry, font and work checks.
            if visible {
                scene.items.push(item);
            }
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

fn local_bounds(el: &Element) -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        w: el.bounds.width.mm(),
        h: el.bounds.height.mm(),
    }
}

pub(crate) fn paint_crosses_page(element: &Element, width: f64, height: f64) -> bool {
    let text = match &element.content {
        Content::Text { text, style } => Some((text.as_str(), *style)),
        _ => None,
    };
    paint_bounds(element, element.bounds, text).crosses_page(width, height)
}

pub(crate) struct BarcodeLayout<'a> {
    pub black: Vec<Rect>,
    pub mask: Rect,
    pub caption: Option<(&'a str, f64, f64, f64)>,
}

impl BarcodeLayout<'_> {
    /// Exclude the optional human-readable band from the machine-readable
    /// channel. Both barcode layout paths reserve 1.3 times the caption size.
    pub(crate) fn symbol_area(&self) -> Rect {
        let band = self.caption.map_or(0.0, |(_, _, _, size)| size * 1.3);
        Rect {
            h: self.mask.h - band,
            ..self.mask
        }
    }
}

impl Item<'_> {
    pub fn on_page(&self, rect: Rect) -> Rect {
        rect.on_page(self.element.rotation, self.bounds)
    }

    pub fn paint_bounds(&self) -> Rect {
        let text = match &self.resolved {
            Resolved::Text(text, style) => Some((text.as_str(), *style)),
            _ => None,
        };
        paint_bounds(self.element, self.bounds, text)
    }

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
        layout_barcode(&self.element.id, self.element.bounds, *style, modules, dpi)
    }
}

fn paint_bounds(el: &Element, bounds: Bounds, text: Option<(&str, TextStyle)>) -> Rect {
    let mut rect = local_bounds(el);
    let stroke = match &el.content {
        Content::Line { end, stroke } => {
            rect.x = end.x.mm().min(0.0);
            rect.y = end.y.mm().min(0.0);
            rect.w = end.x.mm().abs();
            rect.h = end.y.mm().abs();
            stroke.mm()
        }
        Content::Rectangle { style }
        | Content::Ellipse { style }
        | Content::Vector { style, .. } => style.stroke.mm(),
        _ => 0.0,
    };
    if let Some((text, style)) = text {
        for (line, x, baseline) in text_lines(text, style, el.bounds.width.mm()) {
            let right = (rect.x + rect.w).max(x + estimate_width(&line, style.size.mm()));
            rect.x = rect.x.min(x);
            rect.w = right - rect.x;
            rect.h = rect.h.max(baseline);
        }
    }
    rect.x -= stroke / 2.0;
    rect.y -= stroke / 2.0;
    rect.w += stroke;
    rect.h += stroke;
    rect.on_page(el.rotation, bounds)
}

pub(crate) fn layout_barcode<'a>(
    location: &str,
    bounds: Bounds,
    style: BarcodeStyle,
    modules: &'a Modules,
    dpi: Option<Dpi>,
) -> Result<BarcodeLayout<'a>, FormatError> {
    let mut module = style.module.mm();
    if let Some(dpi) = dpi {
        let dots = style.module.dots(dpi);
        if dots < 1 {
            return Err(FormatError::render(
                location,
                "barcode module is smaller than one target dot",
            ));
        }
        module = 25.4 * f64::from(dots) / f64::from(dpi.get());
    }
    if style.symbology == Symbology::UspsIntelligentMail {
        return layout_intelligent_mail(location, bounds, style, modules, dpi, module);
    }
    let [qt, qr, qb, ql] = modules.quiet();
    let [top, right, bottom, left] = [qt, qr, qb, ql].map(|n| n as f64 * module);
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
    let min_bar_height = match style.symbology {
        Symbology::Gs1DataBarOmnidirectional => 33.0 * module,
        Symbology::Gs1DataBarLimited => 10.0 * module,
        Symbology::Gs1DataBarExpanded => 34.0 * module,
        _ => 0.0,
    };
    let height = if linear {
        bounds.height.mm()
    } else {
        modules.height() as f64 * module + top + bottom + hri_space
    };
    // A stored module and its enclosing bounds are independently rounded.
    // Account for up to half a nanometre per module plus the bound itself.
    let longest_axis = (modules.width() + ql + qr).max(modules.height() + qt + qb);
    let slack = (longest_axis as f64 + 1.0) * 0.000_000_5 + f64::EPSILON;
    if width > bounds.width.mm() + slack
        || height > bounds.height.mm() + slack
        || bar_height <= 0.0
        || bar_height + slack < min_bar_height
    {
        return Err(FormatError::render(
            location,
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
    let caption = barcode_caption(
        location,
        modules.human_readable(),
        hri_size,
        width,
        height,
        bounds.width.mm(),
    )?;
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

fn layout_intelligent_mail<'a>(
    location: &str,
    bounds: Bounds,
    style: BarcodeStyle,
    modules: &'a Modules,
    dpi: Option<Dpi>,
    bar_width: f64,
) -> Result<BarcodeLayout<'a>, FormatError> {
    const PITCH: f64 = 25.4 / 22.0;
    const FULL: f64 = 3.683;
    const TRACKER: f64 = 1.27;
    const EXTENSION: f64 = (FULL - TRACKER) / 2.0;
    const SIDE_CLEARANCE: f64 = 3.175;
    const VERTICAL_CLEARANCE: f64 = 0.7112;
    const BAR_WIDTH: std::ops::RangeInclusive<f64> = 0.381..=0.635;
    const TRACKER_HEIGHT: std::ops::RangeInclusive<f64> = 0.9906..=1.4478;

    let scale = dpi.map(dot_scale);
    let nearest = |mm: f64| scale.map_or(mm, |s| (mm * s).round() / s);
    let clearance = |mm: f64| scale.map_or(mm, |s| (mm * s).ceil() / s);
    let sides = clearance(SIDE_CLEARANCE);
    let top = clearance(VERTICAL_CLEARANCE);
    let edges = [0.0, EXTENSION, EXTENSION + TRACKER, FULL].map(nearest);
    let shortest_pitch = scale.map_or(PITCH, |s| (PITCH * s).floor() / s);
    if !BAR_WIDTH.contains(&style.module.mm())
        || !BAR_WIDTH.contains(&bar_width)
        || !TRACKER_HEIGHT.contains(&(edges[2] - edges[1]))
        || shortest_pitch - bar_width < 0.3048
    {
        return Err(FormatError::render(
            location,
            "Intelligent Mail bar width or spacing is outside the profile at the selected resolution",
        ));
    }
    let caption_size = if style.human_readable { 3.53 } else { 0.0 };
    let width = 2.0 * sides + nearest(64.0 * PITCH) + bar_width;
    let height = 2.0 * top + edges[3] + caption_size * 1.3;
    if width > bounds.width.mm() + 0.000_001 || height > bounds.height.mm() + 0.000_001 {
        return Err(FormatError::render(
            location,
            format!("Intelligent Mail barcode and clearances need {width:.3} × {height:.3} mm"),
        ));
    }
    let mut bands = [(1, 2); 65];
    for run in modules.dark_runs() {
        let bar = &mut bands[run.x / 2];
        match run.y {
            0 => bar.0 = 0,
            2 => bar.1 = 3,
            _ => {}
        }
    }
    // Round absolute positions, avoiding accumulated pitch error over 65 bars.
    let black = bands
        .into_iter()
        .enumerate()
        .map(|(index, (start, end))| Rect {
            x: sides + nearest(index as f64 * PITCH),
            y: top + edges[start],
            w: bar_width,
            h: edges[end] - edges[start],
        })
        .collect();
    let caption = barcode_caption(
        location,
        modules.human_readable(),
        caption_size,
        width,
        height,
        bounds.width.mm(),
    )?;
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

fn barcode_caption<'a>(
    location: &str,
    value: &'a str,
    size: f64,
    width: f64,
    height: f64,
    bounds_width: f64,
) -> Result<Option<(&'a str, f64, f64, f64)>, FormatError> {
    if size == 0.0 {
        return Ok(None);
    }
    let text_width = estimate_width(value, size);
    if text_width > bounds_width {
        return Err(FormatError::render(
            location,
            "barcode caption would exceed its bounds",
        ));
    }
    Ok(Some((
        value,
        ((width - text_width) / 2.0).max(0.0),
        height - 0.3,
        size,
    )))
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
    f64::from(dpi.get()) / 25.4
}
