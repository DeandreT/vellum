use std::collections::BTreeSet;

use expr::BindingError;
use formats::{
    CompileOptions, EvidenceBudget, EvidenceError, Evidenced, FormatError, OutputFormat,
    evidence::{self, Fidelity},
};
use ir::{Dpi, Record, Template};

use super::diagnostic;
use crate::{
    Diagnostic, Evidence, Location, Outcome, OutputMode, OutputReceipt, ReviewError, Severity,
    Stage, TargetFormat, ValueSource,
};

/// Domain failures have no partial scene or output. A budget or cancellation
/// failure, on the other hand, aborts the whole operation, not just this case.
pub(super) fn compile(
    budget: &EvidenceBudget<'_>,
    template: &Template,
    record: &Record,
    target: TargetFormat,
    dpi: Dpi,
    pointer: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<Evidenced>, ReviewError> {
    // Fail closed even if a future entry point bypasses source preparation.
    if super::fonts::has_links(template) {
        return Err(ReviewError::InvalidRequest("/source"));
    }
    let format = match target {
        TargetFormat::Png => OutputFormat::Png,
        TargetFormat::Zpl => OutputFormat::Zpl,
    };
    let error = match budget.compile(template, record, format, CompileOptions { dpi }) {
        Ok(rendered) => return Ok(Some(rendered)),
        Err(EvidenceError::Cancelled) => return Err(ReviewError::Cancelled),
        Err(EvidenceError::Capacity) => return Err(ReviewError::LimitExceeded("render")),
        Err(EvidenceError::UnsupportedTarget) => return Err(ReviewError::InvalidRequest("target")),
        Err(EvidenceError::Format(error)) => error,
    };
    // Error messages may include values, keys, font names or command text. Only
    // copy typed binding names and element IDs that belong to this design.
    let mut location = Location::default();
    let (code, stage, element) = match error {
        FormatError::Binding { element, source } => {
            let code = match source {
                BindingError::Limit => return Err(ReviewError::LimitExceeded("binding")),
                BindingError::Missing(field) => {
                    location.field = Some(field);
                    "missing_input"
                }
                BindingError::LookupKey { table, .. } => {
                    location.table = Some(table);
                    "lookup_row_missing"
                }
                BindingError::LookupColumn { table, column, .. } => {
                    location.table = Some(table);
                    location.column = Some(column);
                    "invalid_column"
                }
                BindingError::Invalid(field) | BindingError::Type { field, .. } => {
                    location.field = Some(field);
                    "invalid_input"
                }
                _ => "binding_failed",
            };
            (code, Stage::Binding, Some(element))
        }
        FormatError::Barcode { element, .. } => ("invalid_barcode", Stage::Render, Some(element)),
        FormatError::Render { location, .. } => ("render_failed", Stage::Render, Some(location)),
        _ => ("render_failed", Stage::Render, None),
    };
    location.element_id = element.filter(|id| template.elements.iter().any(|e| e.id == *id));
    let mut item = diagnostic(code, Severity::Error, stage, pointer);
    item.location = location;
    diagnostics.push(item);
    Ok(None)
}

pub(super) fn receipt(target: &Evidenced) -> Result<OutputReceipt, ReviewError> {
    let mode = match target.mode {
        evidence::OutputMode::Png => OutputMode::Png,
        evidence::OutputMode::Native => OutputMode::Native,
        evidence::OutputMode::Raster => OutputMode::Raster,
    };
    OutputReceipt::from_bytes(&target.compiled.bytes, mode)
}

pub(super) fn diagnostics(
    template: &Template,
    target: &Evidenced,
    pointer: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let ids: BTreeSet<_> = template.elements.iter().map(|el| el.id.as_str()).collect();
    // Preserve the one-to-one correspondence with target diagnostic indices.
    for issue in &target.compiled.diagnostics {
        let severity = match issue.severity {
            formats::Severity::Info => Severity::Info,
            formats::Severity::Warning => Severity::Warning,
            formats::Severity::Unsupported => Severity::Error,
        };
        let stage = match issue.code.as_str() {
            "font_used" | "font_substitution" | "font_unavailable" | "text_shrunk"
            | "row_hidden" | "outside_stock" => Stage::Layout,
            _ => Stage::Export,
        };
        let mut item = diagnostic(&issue.code, severity, stage, pointer);
        if ids.contains(issue.location.as_str()) {
            item.location.element_id = Some(issue.location.clone());
        }
        diagnostics.push(item);
    }
}

/// Project observations onto the public contract without retaining comparison
/// strings, even for literals. Source findings can precede compiler diagnostics.
pub(super) fn report(
    template: &Template,
    target: &Evidenced,
    pointer: &str,
    findings: &mut Vec<Diagnostic>,
) -> Vec<Evidence> {
    let offset = findings.len();
    diagnostics(template, target, pointer, findings);
    target
        .evidence
        .iter()
        .map(|entry| {
            let mut item = Evidence {
                binding: entry.binding.clone().map(Into::into),
                role: entry.role.into(),
                source: match entry.source {
                    evidence::ValueSource::Sample => ValueSource::Sample,
                    evidence::ValueSource::Default => ValueSource::Default,
                    evidence::ValueSource::Literal => ValueSource::Literal,
                },
                outcome: match entry.outcome {
                    evidence::Outcome::Emitted => Outcome::Emitted,
                    evidence::Outcome::Hidden => Outcome::Hidden,
                    evidence::Outcome::Filtered => Outcome::Filtered,
                    evidence::Outcome::Omitted => Outcome::Omitted,
                    evidence::Outcome::Unknown => Outcome::Unknown,
                },
                element_id: entry.element_id.clone(),
                channel: entry.channel.map(Into::into),
                source_row: entry.source_row,
                output_row: entry.output_row,
                bounds_mm: entry
                    .bounds
                    .filter(|b| b.width > ir::Length::ZERO && b.height > ir::Length::ZERO),
                diagnostic_indices: entry
                    .diagnostic_indices
                    .iter()
                    .map(|i| offset + i)
                    .collect(),
            };
            let issue = match (item.outcome, entry.fidelity) {
                (Outcome::Filtered, _) => Some(("row_filtered", Severity::Info)),
                (Outcome::Emitted, Fidelity::Clipped) => Some(("clipped", Severity::Error)),
                (Outcome::Emitted, Fidelity::Occluded) => Some(("occluded", Severity::Error)),
                (Outcome::Emitted, Fidelity::Substituted) => Some(("substituted", Severity::Error)),
                (Outcome::Unknown, _) | (Outcome::Emitted, Fidelity::Uncertain) => {
                    Some(("evidence_unavailable", Severity::Warning))
                }
                _ => None,
            };
            if let Some((code, severity)) = issue {
                let mut detail = diagnostic(code, severity, Stage::Render, pointer);
                detail.location = Location {
                    element_id: Some(item.element_id.clone()),
                    channel: item.channel,
                    source_row: item.source_row,
                    output_row: item.output_row,
                    ..item
                        .binding
                        .as_ref()
                        .map(Location::from)
                        .unwrap_or_default()
                };
                item.diagnostic_indices.push(findings.len());
                findings.push(detail);
            }
            item
        })
        .collect()
}
