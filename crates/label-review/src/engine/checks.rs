//! Compare the original samples with private observations from the selected
//! exporter. Neither design declarations nor adapter claims count as emission.

mod scope;

use formats::{Evidenced, evidence::Evidence};
use ir::Value;

use super::{Inputs, Prepared, diagnostic};
use crate::{
    Binding, Check, CheckResult, Diagnostic, Location, Requirement, ReviewContext, ReviewError,
    Severity, Stage, Verdict, VerificationCase, VerificationSuite,
};
use scope::{Design, Scope};

/// Scalar cardinality and references are checked by the wire contract. A table's
/// cardinality is known only for a decodable case; bad data remains case-local.
pub(super) fn validate_expected(suite: &VerificationSuite) -> Result<(), ReviewError> {
    for case in &suite.cases {
        let Some(record) = case.data.record() else {
            continue;
        };
        for requirement in &suite.requirements {
            if let Binding::Column { table, .. } = &requirement.binding
                && let Some(values) = case.expected.get(&requirement.id)
                && let Some(Value::LookupTable(rows)) = record.get(table)
                && values.len() != rows.rows.len()
                && rows.validate().is_ok()
            {
                return Err(ReviewError::InvalidRequest("/suite/cases/expected"));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Sample<'a> {
    row: Option<usize>,
    value: Result<&'a Value, &'static str>,
}

fn samples<'a>(binding: &Binding, source: &Prepared<'_>, inputs: &Inputs<'a>) -> Vec<Sample<'a>> {
    let one = |value| vec![Sample { row: None, value }];
    let Some(record) = inputs.original else {
        return one(Err("invalid_input"));
    };
    let scalar = |value: Option<&'a Value>| match value {
        None => Err("missing_input"),
        Some(Value::LookupTable(_)) => Err("invalid_input"),
        Some(Value::Text(text)) if text.trim().is_empty() => Err("blank_input"),
        Some(value) => Ok(value),
    };
    match binding {
        Binding::Field { field } => {
            if inputs.invalid.contains(field.as_str()) {
                return one(Err("invalid_input"));
            }
            if !record.contains_key(field)
                && source
                    .input_schema()
                    .and_then(|s| s.get(field))
                    .is_some_and(|v| v.default.is_some())
            {
                return one(Err("defaulted_input"));
            }
            one(scalar(record.get(field)))
        }
        Binding::Column { table, column } => match record.get(table) {
            None => one(Err("missing_input")),
            Some(Value::LookupTable(data)) if data.rows.is_empty() => one(Err("empty_table")),
            Some(Value::LookupTable(data)) => {
                let invalid = inputs.invalid.contains(table.as_str());
                data.rows
                    .iter()
                    .enumerate()
                    .map(|(i, row)| Sample {
                        row: Some(i + 1),
                        value: if invalid {
                            Err("invalid_input")
                        } else {
                            scalar(row.get(column))
                        },
                    })
                    .collect()
            }
            _ => one(Err("invalid_input")),
        },
    }
}

#[derive(Clone, Copy)]
struct Decision<'a> {
    verdict: Verdict,
    code: &'static str,
    reason: Option<&'static str>,
    observed: Option<&'a Evidence>,
}

impl<'a> Decision<'a> {
    fn pass(code: &'static str) -> Self {
        Self {
            verdict: Verdict::Pass,
            code,
            reason: None,
            observed: None,
        }
    }

    fn fail(code: &'static str) -> Self {
        Self {
            verdict: Verdict::Fail,
            ..Self::pass(code)
        }
    }

    fn unknown(reason: &'static str) -> Self {
        Self {
            verdict: Verdict::Inconclusive,
            reason: Some(reason),
            ..Self::pass("evidence_unavailable")
        }
    }

    fn at(mut self, observed: &'a Evidence) -> Self {
        self.observed = Some(observed);
        self
    }
}

pub(super) fn evaluate(
    source: &Prepared<'_>,
    suite: &VerificationSuite,
    case: &VerificationCase,
    inputs: &Inputs<'_>,
    rendered: Option<&Evidenced>,
    diagnostics: &mut Vec<Diagnostic>,
    context: &ReviewContext<'_>,
) -> Result<Vec<CheckResult>, ReviewError> {
    let mut checks = Vec::new();
    let mut element_bytes = 0usize;
    let design = Design::new(source, inputs);
    for (number, requirement) in suite.requirements.iter().enumerate() {
        if !requirement.applies_to(&case.id) {
            continue;
        }
        context.checkpoint()?;
        let samples = samples(&requirement.binding, source, inputs);
        let scope = rendered
            .filter(|_| requirement.check != Check::Provided)
            .map(|target| Scope::new(&design, target, requirement));
        let inactive = source
            .fragments
            .iter()
            .find(|f| f.state == crate::FragmentState::Inactive && explains(f, requirement));
        let mut append = |row, decision: Decision<'_>| -> Result<(), ReviewError> {
            let mut location = Location {
                source_row: row,
                element_id: requirement.element_id.clone(),
                channel: requirement.channel,
                ..Location::from(&requirement.binding)
            };
            if let Some(entry) = decision.observed {
                // IR IDs are not length-limited like suite selectors. Bound the
                // fan-out before cloning one for every row and requirement.
                element_bytes = element_bytes.saturating_add(entry.element_id.len());
                if element_bytes > crate::MAX_RESPONSE_BYTES {
                    return Err(ReviewError::LimitExceeded("response_bytes"));
                }
                location.element_id = Some(entry.element_id.clone());
                location.output_row = entry.output_row;
                location.channel = entry.channel.map(Into::into);
                location.source_row = row.or(entry.source_row);
            }
            let mut reason = decision.reason;
            if decision.code == "required_output_missing"
                && decision.observed.is_none()
                && let Some(fragment) = inactive
            {
                reason = Some("inactive_source");
                location.fragment_id = Some(fragment.id.clone());
                location.span = Some(fragment.span);
            }
            if decision.verdict != Verdict::Pass {
                let severity = if decision.verdict == Verdict::Fail {
                    Severity::Error
                } else {
                    Severity::Warning
                };
                let mut item = diagnostic(
                    decision.code,
                    severity,
                    Stage::Verification,
                    format!("/suite/requirements/{number}"),
                );
                item.location = location.clone();
                item.location.requirement_id = Some(requirement.id.clone());
                diagnostics.push(item);
            }
            checks.push(CheckResult {
                requirement_id: requirement.id.clone(),
                verdict: decision.verdict,
                code: decision.code.into(),
                location,
                reason: reason.map(str::to_owned),
            });
            Ok(())
        };
        let unobserved = if source.blocker.is_some() {
            "source_blocked"
        } else {
            "render_failed"
        };
        if requirement.check == Check::Absent {
            let result = scope
                .as_ref()
                .map_or(Decision::unknown(unobserved), |scope| {
                    scope.absent(requirement, &samples)
                });
            append(None, result)?;
            continue;
        }
        let expected = case.expected.get(&requirement.id);
        for (index, sample) in samples.iter().enumerate() {
            let decision = match (requirement.check, scope.as_ref(), sample.value) {
                (Check::Provided, _, Ok(_)) => Decision::pass("provided"),
                (Check::Provided, _, Err(code)) => Decision::fail(code),
                // A bad record or render already fails the case. It cannot
                // establish what the exporter would have emitted.
                (_, None, _) => Decision::unknown(unobserved),
                (_, Some(_), Err(code)) => Decision::fail(code),
                (_, Some(scope), Ok(value)) => {
                    let display;
                    let wanted = if let Some(text) = expected.and_then(|values| values.get(index)) {
                        text.as_str()
                    } else {
                        display = expr::display(value).map_err(|_| ReviewError::Serialization)?;
                        &display
                    };
                    scope.emitted(requirement, sample.row, wanted)
                }
            };
            append(sample.row, decision)?;
        }
    }
    Ok(checks)
}

fn explains(fragment: &crate::SourceFragment, requirement: &Requirement) -> bool {
    let matches_element = requirement
        .element_id
        .as_ref()
        .is_some_and(|id| *id == fragment.id || fragment.element_ids.contains(id));
    if requirement.element_id.is_some() && !matches_element {
        return false;
    }
    (matches_element && fragment.bindings.is_empty())
        || fragment.bindings.iter().any(|usage| {
            usage.binding == requirement.binding
                && usage.role == crate::Role::Value
                && (usage.channel.is_none() || usage.channel == requirement.channel)
        })
}
