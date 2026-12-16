use std::{borrow::Cow, collections::BTreeSet};

use ir::{Record, Schema, TableError, Value};

use super::diagnostic;
use crate::{Diagnostic, Location, Severity, Stage};

/// Keep the original record for checks. Exclusions affect only the compiler's
/// input, and never exempt a value or a table from validation.
pub(super) struct Inputs<'a> {
    pub original: Option<&'a Record>,
    pub excluded: Vec<String>,
    pub invalid: BTreeSet<&'a str>,
    valid: bool,
}

impl<'a> Inputs<'a> {
    pub fn validate(
        original: Option<&'a Record>,
        schema: Option<&Schema>,
        exclusions: &[String],
        pointer: &str,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Self {
        let mut inputs = Self {
            original,
            excluded: Vec::new(),
            invalid: BTreeSet::new(),
            valid: false,
        };
        let Some(record) = original else {
            diagnostics.push(diagnostic(
                "invalid_input",
                Severity::Error,
                Stage::Validation,
                pointer,
            ));
            return inputs;
        };
        let before = diagnostics.len();
        let mut excluded = BTreeSet::new();
        for (index, name) in exclusions.iter().enumerate() {
            if schema.is_some_and(|s| s.contains_key(name)) {
                let case = pointer.strip_suffix("/data").unwrap_or(pointer);
                let mut item = diagnostic(
                    "declared_input_excluded",
                    Severity::Error,
                    Stage::Validation,
                    format!("{case}/exclude_from_binding/{index}"),
                );
                item.location.field = Some(name.clone());
                diagnostics.push(item);
            } else if record.contains_key(name) {
                excluded.insert(name.as_str());
                inputs.excluded.push(name.clone());
            }
        }
        for (name, value) in record {
            let mut location = Location::default();
            let problem = match value {
                Value::LookupTable(table) => table.validate().err().map(|error| {
                    location.table = Some(name.clone());
                    match error {
                        TableError::Schema => (),
                        TableError::EmptyKey { row }
                        | TableError::Shape { row }
                        | TableError::Duplicate { row, .. } => location.source_row = Some(row),
                        TableError::Cell { row, column, .. } => {
                            location.source_row = Some(row);
                            location.column = Some(column);
                        }
                    }
                    "invalid_table"
                }),
                _ if !value.valid() => Some("invalid_input"),
                _ => None,
            }
            .or_else(|| {
                // A blocked partial import cannot prove that a field is extra.
                let declaration = schema?.get(name);
                match declaration {
                    Some(var) if var.kind != value.kind() => Some("invalid_input_type"),
                    None if !excluded.contains(name.as_str()) => Some("unexpected_input"),
                    _ => None,
                }
            });
            if let Some(code) = problem {
                inputs.invalid.insert(name);
                if location.table.is_none() {
                    location.field = Some(name.clone());
                }
                let member = name.replace('~', "~0").replace('/', "~1");
                let mut item = diagnostic(
                    code,
                    Severity::Error,
                    Stage::Validation,
                    format!("{pointer}/{member}"),
                );
                item.location = location;
                diagnostics.push(item);
            }
        }
        inputs.valid = diagnostics.len() == before;
        inputs
    }

    pub fn valid(&self) -> bool {
        self.valid
    }

    pub fn for_binding(&self) -> Option<Cow<'a, Record>> {
        let mut record = Cow::Borrowed(self.original.filter(|_| self.valid)?);
        for name in &self.excluded {
            record.to_mut().remove(name);
        }
        Some(record)
    }
}
