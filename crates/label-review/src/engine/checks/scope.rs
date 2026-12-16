use std::collections::{BTreeMap, BTreeSet};

use formats::{
    Evidenced,
    evidence::{Evidence, Fidelity, Outcome, ValueSource},
};
use ir::{BindingPath, BindingRole, Bounds, Content, Length, Value};

use super::{Decision, Inputs, Prepared, Sample};
use crate::{Binding, Requirement, Role};

/// Structural references are used only to find *gaps* in observations. A known
/// design with no such layer is different from an uninstrumented renderer.
pub(super) struct Design<'a> {
    layers: &'a [crate::Layer],
    repeats: BTreeMap<&'a str, &'a str>,
    empty: BTreeSet<&'a str>,
    page: Option<Bounds>,
}

impl<'a> Design<'a> {
    pub fn new(source: &'a Prepared<'_>, inputs: &Inputs<'_>) -> Self {
        let template = source.ready();
        let mut design = Self {
            layers: &source.layers,
            repeats: BTreeMap::new(),
            empty: BTreeSet::new(),
            page: template.map(|template| {
                let (width, height) = template.stock.page_size();
                Bounds {
                    x: Length::ZERO,
                    y: Length::ZERO,
                    width,
                    height,
                }
            }),
        };
        for element in template.into_iter().flat_map(|t| &t.elements) {
            if let Content::RepeatRows { layout } = &element.content {
                design.repeats.insert(&element.id, &layout.table);
                if let Some(Value::LookupTable(table)) =
                    inputs.original.and_then(|r| r.get(&layout.table))
                    && table.rows.is_empty()
                {
                    design.empty.insert(&element.id);
                }
            }
        }
        design
    }
}

pub(super) struct Scope<'a> {
    rows: BTreeMap<Option<usize>, Vec<&'a Evidence>>,
    page: Option<Bounds>,
    uncertainty: Option<&'static str>,
    empty_repeat: bool,
}

impl<'a> Scope<'a> {
    pub fn new(design: &Design<'_>, target: &'a Evidenced, requirement: &Requirement) -> Self {
        let element = |id: &str| {
            requirement
                .element_id
                .as_deref()
                .is_none_or(|name| name == id)
        };
        let channel = |channel| requirement.channel.is_none_or(|c| c == channel);
        let mut rows = BTreeMap::<_, Vec<_>>::new();
        let mut seen = BTreeSet::new();
        for entry in &target.evidence {
            let id = entry.element_id.as_str();
            if entry.role != BindingRole::Value
                || !element(id)
                || !entry.channel.is_some_and(|c| channel(c.into()))
                || !entry
                    .binding
                    .as_ref()
                    .is_some_and(|path| same(path, &requirement.binding))
            {
                continue;
            }
            seen.insert(id);
            // A lookup in a repeating region can select a DIFFERENT row, even
            // of the same table. Attribute the claim to its intended original
            // row and then check the actual read. Never compare compacted indices.
            let row = match &requirement.binding {
                Binding::Column { table, .. }
                    if design.repeats.get(id) == Some(&table.as_str()) =>
                {
                    entry.repeat_row.or(entry.source_row)
                }
                _ => entry.source_row,
            };
            rows.entry(row).or_default().push(entry);
        }
        let mut uncertainty = target
            .opaque_artwork
            .iter()
            .any(|art| {
                element(&art.element_id)
                    && requirement
                        .region_mm
                        .is_none_or(|r| intersects(r, art.bounds))
            })
            .then_some("opaque_artwork");
        let mut empty_repeat = false;
        for layer in design.layers {
            let id = layer.element_id.as_str();
            if element(id)
                && !seen.contains(id)
                && layer.bindings.iter().any(|usage| {
                    usage.role == Role::Value
                        && usage.binding == requirement.binding
                        && usage.channel.is_some_and(channel)
                })
            {
                if design.empty.contains(id) {
                    empty_repeat = true;
                } else {
                    uncertainty = Some("missing_instrumentation");
                }
            }
        }
        Self {
            rows,
            page: design.page,
            uncertainty,
            empty_repeat,
        }
    }

    pub fn emitted(
        &self,
        requirement: &Requirement,
        row: Option<usize>,
        wanted: &str,
    ) -> Decision<'a> {
        let mut matched = None;
        let mut unknown = None;
        let mut missing = Decision::fail("required_output_missing");
        for &entry in self.rows.get(&row).into_iter().flatten() {
            match entry.outcome {
                Outcome::Hidden | Outcome::Filtered | Outcome::Omitted => {
                    missing = missing.at(entry);
                    missing.reason = Some(match entry.outcome {
                        Outcome::Hidden => "hidden",
                        Outcome::Filtered => "row_filtered",
                        _ => "omitted",
                    });
                    continue;
                }
                Outcome::Emitted | Outcome::Unknown => (),
            }
            let Some(bounds) = entry
                .bounds
                .filter(|b| b.width > Length::ZERO && b.height > Length::ZERO)
            else {
                unknown = Some(Decision::unknown("missing_bounds").at(entry));
                continue;
            };
            if let Some(region) = requirement.region_mm {
                if !intersects(region, bounds) {
                    missing = missing.at(entry);
                    missing.reason = Some("outside_region");
                    continue;
                }
                if !contains(region, bounds) {
                    return Decision::fail("outside_region").at(entry);
                }
            }
            if self.page.is_some_and(|page| !contains(page, bounds)) {
                return Decision::fail("clipped").at(entry);
            }
            if entry.source_row != row {
                return Decision::fail("row_mismatch").at(entry);
            }
            if entry.source != ValueSource::Sample {
                return Decision::fail("defaulted_input").at(entry);
            }
            match entry.fidelity {
                Fidelity::Clipped => return Decision::fail("clipped").at(entry),
                Fidelity::Occluded => return Decision::fail("occluded").at(entry),
                Fidelity::Substituted => return Decision::fail("substituted").at(entry),
                Fidelity::Exact | Fidelity::Uncertain => (),
            }
            if entry.outcome == Outcome::Unknown {
                unknown = Some(Decision::unknown("uncertain_visibility").at(entry));
                continue;
            }
            match entry.value() {
                None => unknown = Some(Decision::unknown("missing_value").at(entry)),
                Some(text) if text.trim().is_empty() => {
                    return Decision::fail("blank_output").at(entry);
                }
                Some(text) if text != wanted => return Decision::fail("value_mismatch").at(entry),
                Some(_) if entry.fidelity == Fidelity::Uncertain => {
                    unknown = Some(Decision::unknown("uncertain_visibility").at(entry));
                }
                Some(_) => matched = Some(Decision::pass("emitted").at(entry)),
            }
        }
        // A separately confirmed exact output does not need a logo to be
        // interpretable. An unobserved candidate for this binding is different.
        if self.uncertainty == Some("missing_instrumentation") {
            return Decision::unknown("missing_instrumentation");
        }
        unknown
            .or(matched)
            .or_else(|| self.uncertainty.map(Decision::unknown))
            .unwrap_or(missing)
    }

    /// One scope-wide assertion: no sample comparison and no requirement that
    /// the emitted value came from a supplied input. Defaults count as output.
    pub fn absent(&self, requirement: &Requirement, samples: &[Sample<'_>]) -> Decision<'a> {
        let mut uncertainty = self.uncertainty;
        let mut filtered = false;
        let mut selected = false;
        for &entry in self.rows.values().flatten() {
            if entry.outcome == Outcome::Filtered {
                filtered = true;
                continue;
            }
            selected = true;
            if matches!(entry.outcome, Outcome::Hidden | Outcome::Omitted) {
                continue;
            }
            if let Some(region) = requirement.region_mm {
                let Some(bounds) = entry.bounds else {
                    uncertainty = Some("missing_bounds");
                    continue;
                };
                if !intersects(region, bounds) {
                    continue;
                }
            }
            if entry.outcome == Outcome::Emitted {
                return Decision::fail("unexpected_output").at(entry);
            }
            uncertainty = Some("uncertain_visibility");
        }
        if let Some(reason) = uncertainty {
            return Decision::unknown(reason);
        }
        if let Some(reason) = samples.iter().find_map(|sample| sample.value.err()) {
            return Decision::unknown(reason);
        }
        if self.empty_repeat || (filtered && !selected) {
            return Decision::unknown(if filtered {
                "row_filtered"
            } else {
                "empty_table"
            });
        }
        Decision::pass("absent")
    }
}

fn same(path: &BindingPath, binding: &Binding) -> bool {
    match (path, binding) {
        (BindingPath::Field(name), Binding::Field { field }) => name == field,
        (
            BindingPath::Column { table, column },
            Binding::Column {
                table: t,
                column: c,
            },
        ) => table == t && column == c,
        _ => false,
    }
}

// IR lengths are integral nanometres. Allow only floating-point addition noise
// (half a nanometre) when comparing their millimetre representations.
const EPSILON_MM: f64 = 0.000_000_5;

fn contains(outer: Bounds, inner: Bounds) -> bool {
    outer.x <= inner.x
        && outer.y <= inner.y
        && outer.x.mm() + outer.width.mm() + EPSILON_MM >= inner.x.mm() + inner.width.mm()
        && outer.y.mm() + outer.height.mm() + EPSILON_MM >= inner.y.mm() + inner.height.mm()
}

fn intersects(a: Bounds, b: Bounds) -> bool {
    a.x.mm() + EPSILON_MM < b.x.mm() + b.width.mm()
        && b.x.mm() + EPSILON_MM < a.x.mm() + a.width.mm()
        && a.y.mm() + EPSILON_MM < b.y.mm() + b.height.mm()
        && b.y.mm() + EPSILON_MM < a.y.mm() + a.height.mm()
}
