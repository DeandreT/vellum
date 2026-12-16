use std::{collections::BTreeMap, ops::Range, sync::Arc};

use expr::{BindingTrace, Bindings, InputUse};
use ir::{Bounds, Content, Dpi, Element, Ink, Length, RowsLayout, Symbology, Unit};
use tiny_skia::Pixmap;

use super::{
    Artwork, BindingChannel, BindingPath, BindingRole, Evidence, EvidenceBudget, Fidelity, Outcome,
    OutputMode, Stop, ValueSource,
    coverage::{Mask, Target, outline_area, union},
    paint::{Paint, art_area},
};
use crate::{
    Diagnostic, FormatError, OutputFormat,
    scene::{Item, Rect, Resolved, estimate_width, text_lines},
    typography::Contour,
};

/// A channel is only a candidate until the selected exporter confirms it.
struct Candidate<'a> {
    id: &'a str,
    channel: Option<BindingChannel>,
    repeat_row: Option<usize>,
    output_row: Option<usize>,
    region: Option<Rect>,
    glyphs: Range<usize>,
    diagnostics: Range<usize>,
    uncertain_binding: bool,
    outcome: Outcome,
    text: Option<&'a str>,
}

impl<'a> Candidate<'a> {
    fn new(id: &'a str, outcome: Outcome) -> Self {
        Self {
            id,
            channel: None,
            repeat_row: None,
            output_row: None,
            region: None,
            glyphs: 0..0,
            diagnostics: 0..0,
            uncertain_binding: false,
            outcome,
            text: None,
        }
    }
}

pub(crate) struct CellOutput<'a> {
    pub original: usize,
    pub shown: usize,
    pub text: &'a str,
    pub placed: Bounds,
    pub first_glyph: usize,
    pub glyphs: &'a [Contour],
    pub diagnostics: Range<usize>,
}

pub(crate) struct Trace<'a> {
    budget: &'a EvidenceBudget<'a>,
    dpi: Dpi,
    mode: OutputMode,
    stock: (f64, f64),
    evidence: Vec<Evidence>,
    opaque: Vec<Artwork>,
    pending: BTreeMap<String, Vec<Target>>,
    paints: Vec<Paint>,
    remaining: usize,
}

impl<'a> Trace<'a> {
    pub(super) fn new(
        budget: &'a EvidenceBudget<'a>,
        dpi: Dpi,
        format: OutputFormat,
        stock: (f64, f64),
    ) -> Self {
        Self {
            budget,
            dpi,
            mode: if format == OutputFormat::Png {
                OutputMode::Png
            } else {
                OutputMode::Native
            },
            stock,
            evidence: Vec::new(),
            opaque: Vec::new(),
            pending: BTreeMap::new(),
            paints: Vec::new(),
            remaining: 32 * 1024 * 1024,
        }
    }

    fn charge(&mut self, bytes: usize) -> Result<(), FormatError> {
        self.check()?;
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or_else(|| self.budget.interrupt(Stop::Capacity))?;
        Ok(())
    }

    fn record(
        &mut self,
        candidate: Candidate<'_>,
        inputs: Vec<InputUse>,
    ) -> Result<(), FormatError> {
        use BindingRole::Value;
        let text: Option<Arc<str>> = match candidate.text {
            Some(s) if candidate.outcome == Outcome::Unknown && !s.trim().is_empty() => {
                // Both text paths expand tabs before layout. Never alter the
                // logical encoded data when preparing a comparison string.
                if candidate.channel == Some(BindingChannel::Text) && s.contains('\t') {
                    self.charge(s.len().saturating_mul(4))?;
                    Some(Arc::from(s.replace('\t', "    ")))
                } else {
                    self.charge(s.len())?;
                    Some(Arc::from(s))
                }
            }
            _ => None,
        };
        let first = self.evidence.len();
        let literal = candidate.channel.is_some()
            && !inputs
                .iter()
                .any(|input| input.role == Value && (!input.blank || text.is_none()));
        for input in inputs.into_iter().map(Some).chain(literal.then_some(None)) {
            let role = input.as_ref().map_or(Value, |input| input.role);
            let (binding, source, source_row, filters, blank) = match input {
                Some(input) => (
                    Some(input.binding),
                    input.source,
                    input.source_row,
                    input.filters,
                    input.blank,
                ),
                None => (None, ValueSource::Literal, None, Vec::new(), false),
            };
            let names = match &binding {
                None => 0,
                Some(BindingPath::Field(name)) => name.len(),
                Some(BindingPath::Column { table, column }) => table.len() + column.len(),
            };
            self.charge(
                320 + names
                    + candidate.id.len()
                    + std::mem::size_of_val(filters.as_slice())
                    + candidate.diagnostics.len() * size_of::<usize>(),
            )?;
            let channel = if role == Value {
                candidate.channel
            } else {
                None
            };
            let mut outcome = candidate.outcome;
            if outcome == Outcome::Unknown && (channel.is_none() || text.is_none() || blank) {
                outcome = Outcome::Omitted;
            }
            let comparable =
                outcome == Outcome::Unknown && !(candidate.uncertain_binding && binding.is_some());
            self.evidence.push(Evidence {
                element_id: candidate.id.into(),
                binding,
                role,
                channel,
                source,
                source_row,
                repeat_row: candidate.repeat_row,
                output_row: candidate.output_row,
                filters,
                outcome,
                fidelity: if outcome == Outcome::Unknown {
                    Fidelity::Uncertain
                } else {
                    Fidelity::Exact
                },
                bounds: None,
                diagnostic_indices: if channel.is_some() {
                    candidate.diagnostics.clone().collect()
                } else {
                    Vec::new()
                },
                value: if comparable { text.clone() } else { None },
            });
        }
        if let (Some(channel), Some(area), Some(_)) = (candidate.channel, candidate.region, text) {
            // Check representability before converting the window to dot coordinates.
            bounds(area).map_err(|_| self.budget.interrupt(Stop::Capacity))?;
            self.charge(candidate.id.len() + size_of::<Target>())?;
            self.pending
                .entry(candidate.id.into())
                .or_default()
                .push(Target {
                    entries: first..self.evidence.len(),
                    channel,
                    glyphs: candidate.glyphs,
                    area,
                });
        }
        Ok(())
    }

    pub(crate) fn row_condition(
        &mut self,
        id: &str,
        original: usize,
        shown: Option<usize>,
        reads: BindingTrace<'_>,
    ) -> Result<(), FormatError> {
        let state = if shown.is_some() {
            Outcome::Omitted
        } else {
            Outcome::Filtered
        };
        let mut candidate = Candidate::new(id, state);
        candidate.repeat_row = Some(original);
        candidate.output_row = shown;
        self.record(candidate, reads.inputs)
    }

    /// Keep dependencies for a skipped cell, without evaluating it or pretending
    /// to know which row a skipped lookup would have selected.
    pub(crate) fn filtered(
        &mut self,
        id: &str,
        layout: &RowsLayout,
        original: usize,
        bindings: &Bindings<'_>,
    ) -> Result<(), FormatError> {
        for cell in &layout.columns {
            let mut failure = Ok(());
            cell.value.visit_dependencies(
                Some(&layout.table),
                BindingRole::Value,
                Some(BindingChannel::Text),
                &mut |dependency| {
                    if failure.is_err() {
                        return;
                    }
                    let source = match &dependency.binding {
                        BindingPath::Field(name) => bindings.input_source(name),
                        BindingPath::Column { table, .. } => bindings.input_source(table),
                    };
                    let Some(source) = source else { return };
                    let mut candidate = Candidate::new(id, Outcome::Filtered);
                    candidate.channel = dependency.channel;
                    candidate.repeat_row = Some(original);
                    failure = self.record(
                        candidate,
                        vec![InputUse {
                            binding: dependency.binding,
                            role: dependency.role,
                            source,
                            source_row: dependency.is_row_field.then_some(original),
                            filters: Vec::new(),
                            blank: false,
                        }],
                    );
                },
            );
            failure?;
        }
        Ok(())
    }

    pub(crate) fn cell(
        &mut self,
        element: &Element,
        reads: BindingTrace<'_>,
        output: CellOutput<'_>,
    ) -> Result<(), FormatError> {
        let mut candidate = Candidate::new(&element.id, Outcome::Unknown);
        candidate.channel = Some(BindingChannel::Text);
        candidate.repeat_row = Some(output.original);
        candidate.output_row = Some(output.shown);
        candidate.region =
            outline_area(output.glyphs).map(|r| r.on_page(element.rotation, output.placed));
        candidate.glyphs = output.first_glyph..output.first_glyph + output.glyphs.len();
        candidate.diagnostics = output.diagnostics;
        candidate.text = Some(output.text);
        self.record(candidate, reads.inputs)
    }

    pub(crate) fn layer(
        &mut self,
        item: &Item<'_>,
        visible: bool,
        reads: BindingTrace<'_>,
        outlined_text: Option<&str>,
        first_glyph: usize,
    ) -> Result<(), FormatError> {
        let element = item.element;
        let state = if visible {
            Outcome::Unknown
        } else {
            Outcome::Hidden
        };
        let mut candidate = Candidate::new(&element.id, state);
        match &element.content {
            Content::RepeatRows { .. } => return Ok(()), // Already captured per cell.
            Content::Barcode { style, .. } => {
                candidate.channel = Some(BindingChannel::Barcode);
                let mut caption = Candidate::new(&element.id, state);
                caption.channel = Some(BindingChannel::Caption);
                // Digital Link encodes the entire URI but captions only the
                // decoded GS1 fields. The encoder exposes no per-operand span
                // map. In particular, a host binding cannot take credit for a
                // GTIN caption. Keep the potential channel unknown either way.
                caption.uncertain_binding = style.symbology == Symbology::Gs1DigitalLinkQr;
                if visible && let Resolved::Barcode { value, modules } = &item.resolved {
                    let layout = item.barcode(Some(self.dpi))?;
                    candidate.region = Some(item.on_page(layout.symbol_area()));
                    candidate.text = Some(match style.symbology {
                        // The selected encoder can supply the final check digit.
                        Symbology::Itf14 | Symbology::Ean13 | Symbology::Ean8 | Symbology::Upca => {
                            modules.human_readable()
                        }
                        _ => value,
                    });
                    if let Some((text, x, baseline, size)) = layout.caption {
                        caption.text = Some(text);
                        caption.region = Some(item.on_page(Rect {
                            x,
                            y: baseline - size,
                            w: estimate_width(text, size),
                            h: size,
                        }));
                    }
                }
                let caption_inputs = style.human_readable.then(|| {
                    reads
                        .inputs
                        .iter()
                        .filter(|input| input.role == BindingRole::Value)
                        .cloned()
                        .collect()
                });
                self.record(candidate, reads.inputs)?;
                if let Some(inputs) = caption_inputs {
                    self.record(caption, inputs)?;
                }
                return Ok(());
            }
            Content::Text { .. } | Content::Field { .. } => {
                candidate.channel = Some(BindingChannel::Text);
                if let Resolved::Text(text, style) = &item.resolved {
                    candidate.text = Some(text);
                    let size = style.size.mm();
                    let overhang = if style.bold { size * 0.21 / 8. } else { 0. };
                    candidate.region = text_lines(text, *style, item.bounds.width.mm())
                        .filter(|(line, _, _)| !line.trim().is_empty())
                        .map(|(line, x, y)| {
                            item.on_page(Rect {
                                x,
                                y: y - size,
                                w: estimate_width(&line, size) + overhang,
                                h: size,
                            })
                        })
                        .reduce(union);
                }
            }
            Content::ShapedText { .. } | Content::RichText { .. } => {
                candidate.channel = Some(BindingChannel::Text);
                candidate.text = outlined_text;
                if let Resolved::ShapedText(outline) = &item.resolved {
                    candidate.glyphs = first_glyph..outline.len();
                    candidate.region =
                        outline_area(&outline[first_glyph..]).map(|area| item.on_page(area));
                }
            }
            Content::Raster { .. } | Content::RgbRaster { .. } | Content::Vector { .. }
                if visible =>
            {
                self.opaque.push(Artwork {
                    element_id: element.id.clone(),
                    bounds: bounds(art_area(item))?,
                });
            }
            _ => {}
        }
        self.record(candidate, reads.inputs)
    }

    pub(crate) fn budget(&self) -> &EvidenceBudget<'_> {
        self.budget
    }

    pub(crate) fn check(&self) -> Result<(), FormatError> {
        self.budget.check()
    }

    pub(crate) fn artifact_fits(&self, bytes: usize) -> bool {
        bytes <= self.budget.max_artifact
    }

    pub(crate) fn check_artifact(&self, bytes: usize) -> Result<(), FormatError> {
        self.check()?;
        if !self.artifact_fits(bytes) {
            return Err(self.budget.interrupt(Stop::Capacity));
        }
        Ok(())
    }

    pub(crate) fn extra_pass(&self, width: u32, height: u32) -> Result<(), FormatError> {
        self.budget.raster(width, height)
    }

    pub(crate) fn raster(&mut self, width: u32, height: u32) -> Result<(), FormatError> {
        self.extra_pass(width, height)?;
        if self.mode == OutputMode::Native {
            self.mode = OutputMode::Raster;
        }
        Ok(())
    }

    /// Only nonempty commands in the final native stream reach this path.
    pub(crate) fn native(&mut self, item: &Item<'_>) -> Result<(), FormatError> {
        self.check()?;
        if let Some(targets) = self.pending.remove(&item.element.id) {
            for target in targets {
                self.paints
                    .push(Paint::native(item, target, self.dpi, self.stock));
            }
        } else if matches!(item.resolved, Resolved::Other) {
            self.paints.push(Paint::art(item, Some(self.dpi)));
        }
        Ok(())
    }

    pub(crate) fn decoration(&mut self, area: Rect) -> Result<(), FormatError> {
        self.charge(size_of::<Paint>())?;
        self.paints.push(Paint::decoration(area));
        Ok(())
    }

    fn decorations(&mut self, item: &Item<'_>, paths: &[Contour]) -> Result<(), FormatError> {
        for path in paths {
            if let Some(rect) = outline_area(std::slice::from_ref(path)) {
                self.decoration(item.on_page(rect))?;
            }
        }
        Ok(())
    }

    pub(crate) fn capture(&mut self, item: &Item<'_>, page: &Pixmap) -> Result<(), FormatError> {
        self.check()?;
        if let Some(targets) = self.pending.remove(&item.element.id) {
            // Layout emits ranges in paint order. Underlines before rich glyphs
            // and grid lines after cells can interfere, but never prove output.
            let mut end = 0;
            for target in targets {
                if let Resolved::ShapedText(paths) = &item.resolved {
                    self.decorations(item, &paths[end..target.glyphs.start])?;
                    end = target.glyphs.end;
                }
                let mask = if item.element.ink == Ink::Black && !item.element.reverse {
                    let mask =
                        Mask::capture(self.budget, item, &target, self.dpi, page, self.stock)?;
                    self.charge(mask.retained())?;
                    Some(mask)
                } else {
                    None
                };
                self.paints.push(Paint::raster(target, mask));
            }
            if let Resolved::ShapedText(paths) = &item.resolved {
                self.decorations(item, &paths[end..])?;
            }
        } else if matches!(item.resolved, Resolved::Other)
            || matches!(&item.resolved, Resolved::ShapedText(paths) if !paths.is_empty())
        {
            self.paints.push(Paint::art(item, None));
        }
        Ok(())
    }

    pub(crate) fn final_composite(&mut self, page: &Pixmap) -> Result<(), FormatError> {
        for paint in &mut self.paints {
            paint.final_composite(self.budget, page)?;
        }
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        diagnostics: &[Diagnostic],
    ) -> Result<(OutputMode, Vec<Evidence>, Vec<Artwork>), FormatError> {
        Paint::confirm(&self.paints, self.budget, self.dpi, &mut self.evidence)?;
        self.attribute(diagnostics)?;
        Ok((self.mode, self.evidence, self.opaque))
    }

    fn attribute(&mut self, diagnostics: &[Diagnostic]) -> Result<(), FormatError> {
        let mut layer = BTreeMap::<&str, Vec<usize>>::new();
        let mut typography = BTreeMap::<&str, Vec<usize>>::new();
        let mut device_font = None;
        for (index, issue) in diagnostics.iter().enumerate() {
            let group = match issue.code.as_str() {
                "device_font" => {
                    device_font = Some(index);
                    continue;
                }
                "printer_stock" | "dot_rounding" => continue,
                "font_used" | "font_substitution" | "font_unavailable" | "text_shrunk" => {
                    &mut typography
                }
                _ => &mut layer,
            };
            group.entry(&issue.location).or_default().push(index);
        }
        for entry in &mut self.evidence {
            self.budget.check()?;
            let id = entry.element_id.as_str();
            // A repeated cell already has exactly its own typography range.
            let fonts = if entry.repeat_row.is_none() && entry.channel == Some(BindingChannel::Text)
            {
                typography.get(id)
            } else {
                None
            };
            let issues = layer.get(id).into_iter().chain(fonts).flatten();
            for &index in issues {
                let include = match diagnostics[index].code.as_str() {
                    "row_hidden" => entry.outcome == Outcome::Filtered,
                    "raster_glyph" => matches!(
                        entry.channel,
                        Some(BindingChannel::Caption | BindingChannel::Text)
                    ),
                    "thermal_raster" => entry.value.is_some(),
                    _ => true,
                };
                if include {
                    self.remaining = self
                        .remaining
                        .checked_sub(size_of::<usize>())
                        .ok_or_else(|| self.budget.interrupt(Stop::Capacity))?;
                    entry.diagnostic_indices.push(index);
                }
            }
            if let Some(index) = device_font
                && entry.channel == Some(BindingChannel::Text)
                && entry.value.is_some()
            {
                entry.diagnostic_indices.push(index);
            }
            entry.diagnostic_indices.sort_unstable();
            if entry.value.is_some()
                && entry.bounds.is_some()
                && entry.diagnostic_indices.iter().any(|&index| {
                    matches!(
                        diagnostics[index].code.as_str(),
                        "raster_glyph" | "font_substitution"
                    )
                })
            {
                // A diagnostic cannot turn an otherwise unconfirmed output
                // into an emission. Preserve the exporter's visibility state.
                entry.fidelity = Fidelity::Substituted;
            }
        }
        Ok(())
    }
}

pub(super) fn bounds(region: Rect) -> Result<Bounds, FormatError> {
    Ok(Bounds {
        x: Length::new(region.x, Unit::Mm)?,
        y: Length::new(region.y, Unit::Mm)?,
        width: Length::new(region.w, Unit::Mm)?,
        height: Length::new(region.h, Unit::Mm)?,
    })
}
