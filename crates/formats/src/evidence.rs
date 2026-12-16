//! Opt-in observations from the real binding, layout and target encoding path.
//! Neither input values nor the private comparison strings belong in wire reports.
mod coverage;
mod paint;
mod trace;

use std::{cell::Cell, sync::Arc};

pub use expr::{ValueSource, display};
pub use ir::{BindingChannel, BindingPath, BindingRole};
use ir::{Bounds, Filter, Record, Template};
use thiserror::Error;

use crate::{CompileOptions, Compiled, FormatError, OutputFormat, scene::Scene};
pub(crate) use trace::{CellOutput, Trace};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputMode {
    Png,
    Native,
    Raster,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Emitted,
    Hidden,
    Filtered,
    Omitted,
    Unknown,
}

/// Evidence about the design output, not a claim about physical printing or scanning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fidelity {
    Exact,
    Clipped,
    Occluded,
    Substituted,
    Uncertain,
}

/// One binding occurrence on one output channel, or a non-output control read.
/// Intentionally not Debug or Serialize: compare the whole value locally only.
pub struct Evidence {
    pub element_id: String,
    /// None for literal output. No selector, condition or position is an output.
    pub binding: Option<BindingPath>,
    pub role: BindingRole,
    pub channel: Option<BindingChannel>,
    pub source: ValueSource,
    /// One-based index in the supplying table, including the selected lookup row.
    pub source_row: Option<usize>,
    /// Original row in the repeating region. Can differ from a lookup source row.
    pub repeat_row: Option<usize>,
    /// One-based visible row after compacting the filtered region.
    pub output_row: Option<usize>,
    pub filters: Vec<Filter>,
    pub outcome: Outcome,
    pub fidelity: Fidelity,
    /// Oriented top-left coordinates in physical units, after placement and rotation.
    pub bounds: Option<Bounds>,
    /// Zero-based indices into `compiled.diagnostics`.
    pub diagnostic_indices: Vec<usize>,
    value: Option<Arc<str>>,
}

impl Evidence {
    /// The whole resolved text, symbol content or actual human-readable caption.
    /// None for controls, hidden/omitted outputs or unproven operand attribution.
    /// For a barcode this is the logical encoded payload, not an independent scan.
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }
}

/// Unbound artwork cannot establish the presence or absence of a live binding.
pub struct Artwork {
    pub element_id: String,
    pub bounds: Bounds,
}

pub struct Evidenced {
    pub compiled: Compiled,
    pub mode: OutputMode,
    pub width_px: u32,
    pub height_px: u32,
    pub evidence: Vec<Evidence>,
    pub opaque_artwork: Vec<Artwork>,
    /// Actual raster work in this compile, including fallback. Native-only is zero.
    pub raster_pixels: u64,
}

#[derive(Error)]
pub enum EvidenceError {
    #[error("unsupported evidence target")]
    UnsupportedTarget,
    #[error("rendering capacity exceeded")]
    Capacity,
    #[error("rendering cancelled")]
    Cancelled,
    #[error("label compilation failed")]
    Format(#[from] FormatError),
}

// Legacy errors can contain input text or table keys. Never include them in
// the observer's formatting; callers match the typed cause for safe diagnostics.
impl std::fmt::Debug for EvidenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

#[derive(Clone, Copy)]
enum Stop {
    Capacity,
    Cancelled,
}

/// Share across cases and across the target and design PNG. Charge actual
/// passes before allocation; failure and cancellation are terminal for a budget.
pub struct EvidenceBudget<'a> {
    max_pixels: u64,
    max_artifact: usize,
    cancelled: &'a dyn Fn() -> bool,
    charge_raster: Option<&'a dyn Fn(u32, u32) -> bool>,
    pixels: Cell<u64>,
    stop: Cell<Option<Stop>>,
}

impl<'a> EvidenceBudget<'a> {
    pub fn new(
        max_raster_pixels: u64,
        max_artifact_bytes: usize,
        cancelled: &'a dyn Fn() -> bool,
    ) -> Self {
        Self {
            max_pixels: max_raster_pixels,
            max_artifact: max_artifact_bytes,
            cancelled,
            charge_raster: None,
            pixels: Cell::new(0),
            stop: Cell::new(None),
        }
    }

    /// Optional outer request accounting. Return false to refuse a pass before
    /// its canvas is allocated. Cancellation takes precedence over a refusal.
    pub fn with_raster_charge(mut self, charge: &'a dyn Fn(u32, u32) -> bool) -> Self {
        self.charge_raster = Some(charge);
        self
    }

    pub fn raster_pixels(&self) -> u64 {
        self.pixels.get()
    }

    fn interrupt(&self, reason: Stop) -> FormatError {
        self.stop.set(Some(reason));
        FormatError::render("evidence", "render interrupted")
    }

    pub(crate) fn check(&self) -> Result<(), FormatError> {
        if let Some(reason) = self.stop.get() {
            return Err(self.interrupt(reason));
        }
        if (self.cancelled)() {
            return Err(self.interrupt(Stop::Cancelled));
        }
        Ok(())
    }

    fn raster(&self, width: u32, height: u32) -> Result<(), FormatError> {
        self.check()?;
        let pixels = u64::from(width) * u64::from(height);
        if !(1..=ir::MAX_PIXELS as u64).contains(&pixels) {
            return Err(self.interrupt(Stop::Capacity));
        }
        let total = self
            .pixels
            .get()
            .checked_add(pixels)
            .filter(|n| *n <= self.max_pixels)
            .ok_or_else(|| self.interrupt(Stop::Capacity))?;
        if self
            .charge_raster
            .is_some_and(|charge| !charge(width, height))
        {
            self.check()?;
            return Err(self.interrupt(Stop::Capacity));
        }
        self.pixels.set(total);
        Ok(())
    }

    pub fn compile(
        &self,
        template: &Template,
        data: &Record,
        format: OutputFormat,
        options: CompileOptions,
    ) -> Result<Evidenced, EvidenceError> {
        if !matches!(format, OutputFormat::Png | OutputFormat::Zpl) {
            return Err(EvidenceError::UnsupportedTarget);
        }
        self.render(template, data, format, options)
            .map_err(|error| match self.stop.get() {
                Some(Stop::Capacity) => EvidenceError::Capacity,
                Some(Stop::Cancelled) => EvidenceError::Cancelled,
                None => EvidenceError::Format(error),
            })
    }

    fn render(
        &self,
        template: &Template,
        data: &Record,
        format: OutputFormat,
        options: CompileOptions,
    ) -> Result<Evidenced, FormatError> {
        self.check()?;
        template.validate()?;
        let (w, h) = template.stock.page_size();
        let (width_px, height_px) = crate::raster::dimensions(w.mm(), h.mm(), options.dpi)
            .map_err(|_| self.interrupt(Stop::Capacity))?;
        let before = self.raster_pixels();
        let work = Cell::new(64 * 1024 * 1024_usize);
        let charge = |bytes| {
            self.check()?;
            work.set(
                work.get()
                    .checked_sub(bytes)
                    .ok_or_else(|| self.interrupt(Stop::Capacity))?,
            );
            Ok(())
        };
        let trace = Trace::new(self, options.dpi, format, (w.mm(), h.mm()));
        let mut scene = Scene::resolve(template, data, format, charge, Some(trace))?;
        self.check()?;
        let compiled = crate::compile_scene(&mut scene, format, options)?;
        if compiled.bytes.len() > self.max_artifact {
            return Err(self.interrupt(Stop::Capacity));
        }
        let trace = scene.trace.take().expect("trace enabled");
        let (mode, evidence, opaque_artwork) = trace.finish(&compiled.diagnostics)?;
        self.check()?;
        Ok(Evidenced {
            compiled,
            mode,
            width_px,
            height_px,
            evidence,
            opaque_artwork,
            raster_pixels: self.raster_pixels() - before,
        })
    }
}

/// Resolves fonts just like `compile`, including workstation links when enabled.
/// Callers requiring portable rendering must reject links before compilation.
/// For multi-case work use a shared `EvidenceBudget`.
pub fn compile_with_evidence(
    template: &Template,
    data: &Record,
    format: OutputFormat,
    options: CompileOptions,
) -> Result<Evidenced, EvidenceError> {
    EvidenceBudget::new(u64::MAX, usize::MAX, &|| false).compile(template, data, format, options)
}
