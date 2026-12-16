use std::{borrow::Cow, collections::BTreeMap};

use ir::{Sha256Digest, Template};

use super::{diagnostic, stock, thermal};
use crate::{
    Binding, BindingUse, Diagnostic, FragmentState, Identity, Layer, Location, ReviewContext,
    ReviewError, Severity, Source, SourceFragment, Stage, StockProvenance, TranslationDocument,
    TranslationIssue, TranslationV1, Verdict, canonical_sha256,
};

/// Keep recovered structure for inspection even when it cannot safely be rendered.
/// `None` for a blocker means that all interpretation gates passed.
pub(super) struct Prepared<'a> {
    pub template: Option<Cow<'a, Template>>,
    schema_complete: bool,
    pub layers: Vec<Layer>,
    pub identity: Identity,
    pub diagnostics: Vec<Diagnostic>,
    pub fragments: &'a [SourceFragment],
    pub blocker: Option<Verdict>,
}

impl<'a> Prepared<'a> {
    pub fn new(
        source: &'a Source,
        identity: Identity,
        context: &'a ReviewContext<'_>,
    ) -> Result<Self, ReviewError> {
        context.checkpoint()?;
        let mut prepared = Self {
            template: None,
            schema_complete: false,
            layers: Vec::new(),
            identity,
            diagnostics: Vec::new(),
            fragments: &[],
            blocker: None,
        };
        prepared.template = match source {
            Source::Template { template } => Some(Cow::Borrowed(template.as_ref())),
            Source::Package { package } => {
                let template = package
                    .verify()
                    .map_err(|_| ReviewError::InvalidRequest("/source/package"))?;
                // Same compact, whole-package bytes used by api::pin_revision.
                prepared.identity.package_sha256 = Some(canonical_sha256(package)?);
                Some(Cow::Owned(template))
            }
            Source::StoredVersion(pin) => {
                let snapshot = context.resolved(pin)?;
                prepared.identity.package_sha256 = Some(pin.package_sha256.clone());
                Some(Cow::Borrowed(snapshot.template()))
            }
            Source::Thermal(stream) => {
                thermal::import(stream, "/source", &mut prepared, context)?.map(Cow::Owned)
            }
            Source::Translation { translation } => {
                // Request validation has already recomputed the compact typed
                // document digest. Only the document supplies executable content.
                prepared.fragments = &translation.fragments;
                match &translation.document {
                    TranslationDocument::Template { template } => {
                        Some(Cow::Borrowed(template.as_ref()))
                    }
                    TranslationDocument::Thermal(stream) => thermal::import(
                        stream,
                        "/source/translation/document",
                        &mut prepared,
                        context,
                    )?
                    .map(Cow::Owned),
                }
            }
        };
        context.checkpoint()?;
        if let Some(template) = prepared.template.as_deref() {
            // Only the importer can have blocked the document at this point.
            // Its partial recovery may omit fields. Later translation blockers
            // prevent rendering but do not invalidate a complete document schema.
            prepared.schema_complete = prepared.blocker.is_none();
            prepared.layers = layers(template, context)?;
            let provenance = prepared
                .identity
                .stock
                .get_or_insert_with(|| StockProvenance {
                    effective_mm: Some(stock(template)),
                    ..Default::default()
                });
            // Never identify the importer's guessed 4x6 canvas as a normalized design.
            if provenance.effective_mm.is_some() {
                let bytes = template
                    .canonical_json()
                    .map_err(|_| ReviewError::InvalidRequest("/source"))?;
                prepared.identity.template_sha256 = Some(Sha256Digest::of(&bytes));
            }
            // Apply the same portability gate to native IR, reopened packages
            // and both raw and translated imports. Keep structural inspection.
            if let Some(issue) =
                super::fonts::finding(source, template, prepared.identity.strict, context)?
            {
                if issue.severity == Severity::Error {
                    prepared.block(Verdict::Inconclusive);
                }
                prepared.diagnostics.push(issue);
            }
        }
        if let Source::Translation { translation } = source {
            prepared.translation(translation, context)?;
        }
        Ok(prepared)
    }

    pub fn input_schema(&self) -> Option<&ir::Schema> {
        self.template
            .as_deref()
            .filter(|_| self.schema_complete)
            .map(|t| &t.variables)
    }

    pub fn ready(&self) -> Option<&Template> {
        self.template.as_deref().filter(|_| self.blocker.is_none())
    }

    pub fn block(&mut self, severity: Verdict) {
        self.blocker = Some(self.blocker.map_or(severity, |prior| prior.max(severity)));
    }

    fn translation(
        &mut self,
        translation: &TranslationV1,
        context: &ReviewContext<'_>,
    ) -> Result<(), ReviewError> {
        if self.template.is_some() {
            validate_references(&self.layers, self.fragments, context)?;
        }
        if let (Some(decoded), Some(reported)) = (
            &self.identity.thermal_sha256,
            &translation.metadata.stream_sha256,
        ) && decoded != reported
        {
            // Preserve the two hashes separately. Descriptive metadata cannot
            // replace the document or attest to the bytes from the adapter.
            self.diagnostics.push(diagnostic(
                "reported_stream_mismatch",
                Severity::Warning,
                Stage::Translation,
                "/source/translation/metadata/stream_sha256",
            ));
        }
        for (index, &issue) in translation.diagnostics.iter().enumerate() {
            context.checkpoint()?;
            let pointer = format!("/source/translation/diagnostics/{index}");
            self.translation_issue(issue, pointer, None);
        }
        // One source ID can fan out to a long list of findings. Refuse a
        // provably oversized report before allocating all of those copies.
        let mut remaining = crate::MAX_RESPONSE_BYTES;
        for (index, fragment) in translation.fragments.iter().enumerate() {
            context.checkpoint()?;
            remaining = remaining
                .checked_sub(fragment.id.len().saturating_mul(fragment.diagnostics.len()))
                .ok_or(ReviewError::LimitExceeded("response_bytes"))?;
            let pointer = format!("/source/translation/fragments/{index}");
            if fragment.state != FragmentState::Active {
                let (code, severity) = if fragment.state == FragmentState::Inactive {
                    ("inactive_source", Severity::Info)
                } else {
                    self.block(Verdict::Inconclusive);
                    ("unsupported_construct", Severity::Error)
                };
                let mut item = diagnostic(
                    code,
                    severity,
                    Stage::Translation,
                    format!("{pointer}/state"),
                );
                item.location = fragment_location(fragment);
                self.diagnostics.push(item);
            }
            for (i, &issue) in fragment.diagnostics.iter().enumerate() {
                context.checkpoint()?;
                self.translation_issue(issue, format!("{pointer}/diagnostics/{i}"), Some(fragment));
            }
        }
        Ok(())
    }

    fn translation_issue(
        &mut self,
        issue: TranslationIssue,
        pointer: String,
        fragment: Option<&SourceFragment>,
    ) {
        use TranslationIssue::*;
        let (code, verdict) = match issue {
            UnsupportedConstruct => ("unsupported_construct", Verdict::Inconclusive),
            MissingStock => ("missing_stock", Verdict::Inconclusive),
            StockConflict => ("stock_conflict", Verdict::Fail),
            UnusedToken => ("unused_token", Verdict::Fail),
            UnresolvedBinding => ("unresolved_binding", Verdict::Inconclusive),
            Approximation => ("approximation", Verdict::Inconclusive),
        };
        let severity = if fragment.is_some_and(|f| f.state == FragmentState::Inactive) {
            Severity::Info
        } else if issue == Approximation && !self.identity.strict {
            Severity::Warning
        } else {
            self.block(verdict);
            Severity::Error
        };
        let mut item = diagnostic(code, severity, Stage::Translation, pointer);
        if let Some(fragment) = fragment {
            item.location = fragment_location(fragment);
        }
        self.diagnostics.push(item);
    }
}

fn fragment_location(fragment: &SourceFragment) -> Location {
    Location {
        fragment_id: Some(fragment.id.clone()),
        span: Some(fragment.span),
        ..Default::default()
    }
}

/// Resolve once, in paint order, for inspection, adapter reference validation
/// and detecting missing instrumentation. ReviewBinding uses ReviewName even
/// when the older template IR would permit an unaddressable variable name.
fn layers(template: &Template, context: &ReviewContext<'_>) -> Result<Vec<Layer>, ReviewError> {
    let name = |s: &str| {
        !s.trim().is_empty() && s.chars().count() <= 256 && !s.chars().any(char::is_control)
    };
    let invalid = ReviewError::InvalidRequest("/source");
    // Check the table name before expanding its per-cell dependencies.
    if template.variables.keys().any(|key| !name(key)) {
        return Err(invalid);
    }
    let mut layers = Vec::with_capacity(template.elements.len());
    for element in &template.elements {
        context.checkpoint()?;
        let mut layer = Layer::from(element);
        layer.bounds_mm = template
            .placed_bounds(element.bounds)
            .map_err(|_| invalid)?;
        if let ir::Content::RepeatRows { layout } = &element.content {
            layer.conditional = layout.show_when.is_some();
        }
        if layer.bindings.iter().any(|usage| match &usage.binding {
            Binding::Field { field } => !name(field),
            Binding::Column { table, column } => !name(table) || !name(column),
        }) {
            return Err(invalid);
        }
        layers.push(layer);
    }
    Ok(layers)
}

/// Check adapter claims against the recovered design, not against case values. In
/// particular a declared table, a selector or a literal is not a mapped value.
fn validate_references(
    layers: &[Layer],
    fragments: &[SourceFragment],
    context: &ReviewContext<'_>,
) -> Result<(), ReviewError> {
    let elements: BTreeMap<_, _> = layers
        .iter()
        .map(|layer| (layer.element_id.as_str(), layer.bindings.as_slice()))
        .collect();
    let invalid = ReviewError::InvalidRequest("/source/translation/fragments");
    for fragment in fragments
        .iter()
        .filter(|f| f.state == FragmentState::Active)
    {
        if fragment
            .element_ids
            .iter()
            .any(|id| !elements.contains_key(id.as_str()))
        {
            return Err(invalid);
        }
        for claim in &fragment.bindings {
            context.checkpoint()?;
            let matches = |uses: &[BindingUse]| {
                uses.iter().any(|usage| {
                    claim.binding == usage.binding
                        && claim.role == usage.role
                        && (claim.channel.is_none() || claim.channel == usage.channel)
                        && (claim.column_type.is_none() || claim.column_type == usage.column_type)
                        && (!claim.is_row_field || usage.is_row_field)
                })
            };
            let resolved = if fragment.element_ids.is_empty() {
                elements.values().copied().any(matches)
            } else {
                fragment
                    .element_ids
                    .iter()
                    .any(|id| matches(elements[id.as_str()]))
            };
            if !resolved {
                return Err(invalid);
            }
        }
    }
    Ok(())
}
