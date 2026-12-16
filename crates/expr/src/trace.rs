use ir::{BindingPath, BindingRole, Filter, Value};

use crate::BindingError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueSource {
    Sample,
    Default,
    Literal,
}

/// One actual read, in evaluation order. No key or input value is retained.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputUse {
    pub binding: BindingPath,
    pub role: BindingRole,
    pub source: ValueSource,
    /// One-based index in the supplying table, not the displayed row.
    pub source_row: Option<usize>,
    pub filters: Vec<Filter>,
    /// A blank operand must not take credit for nonblank surrounding literals.
    pub blank: bool,
}

/// Optional, per-expression observer. Row scope identifies the enclosing row;
/// lookups always record the row actually selected, even in that same table.
pub struct BindingTrace<'a> {
    row: Option<(&'a str, usize)>,
    pub inputs: Vec<InputUse>,
    remaining: usize,
}

impl<'a> BindingTrace<'a> {
    pub fn new(row: Option<(&'a str, usize)>) -> Self {
        Self {
            row,
            inputs: Vec::new(),
            remaining: 8 * 1024 * 1024,
        }
    }

    fn charge(&mut self, bytes: usize) -> Result<(), BindingError> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or(BindingError::Limit)?;
        Ok(())
    }

    pub(super) fn field(
        &mut self,
        name: &str,
        role: BindingRole,
        supplied: bool,
        value: &Value,
    ) -> Result<(), BindingError> {
        self.charge(name.len())?;
        self.inputs.push(InputUse {
            binding: BindingPath::Field(name.into()),
            role,
            source: if supplied {
                ValueSource::Sample
            } else {
                ValueSource::Default
            },
            source_row: None,
            filters: Vec::new(),
            blank: blank(value),
        });
        Ok(())
    }

    pub(super) fn cell(
        &mut self,
        selected: Option<(&str, usize)>,
        column: &str,
        role: BindingRole,
        value: &Value,
    ) -> Result<(), BindingError> {
        let (table, index) = selected.or(self.row).ok_or(BindingError::RowScope)?;
        self.charge(table.len().saturating_add(column.len()))?;
        self.inputs.push(InputUse {
            binding: BindingPath::Column {
                table: table.into(),
                column: column.into(),
            },
            role,
            source: ValueSource::Sample,
            source_row: Some(index),
            filters: Vec::new(),
            blank: blank(value),
        });
        Ok(())
    }

    pub(super) fn filtered(
        &mut self,
        first: usize,
        role: BindingRole,
        filters: &[Filter],
        value: &Value,
    ) -> Result<(), BindingError> {
        self.charge((self.inputs.len() - first).saturating_mul(std::mem::size_of_val(filters)))?;
        let empty = blank(value);
        for input in &mut self.inputs[first..] {
            if input.role == role {
                input.filters.extend_from_slice(filters);
                input.blank |= empty;
            }
        }
        Ok(())
    }
}

fn blank(value: &Value) -> bool {
    matches!(value, Value::Text(s) if s.trim().is_empty())
}
