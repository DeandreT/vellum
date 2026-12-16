//! Deterministic, typed data binding. No scripts, I/O, time, or locale inputs.

pub mod gs1;
mod trace;

pub use trace::{BindingTrace, InputUse, ValueSource};

use ir::{
    ArithmeticOp, BindingRole, DateMask, Expr, Filter, LookupTable, Record, Schema, TableError,
    Value, ValueType,
};
use thiserror::Error;

use gs1::{Gs1Data, Gs1Error, check_digit};

const MAX_TEXT: usize = 1_000_000;

#[derive(Debug, Error)]
pub enum BindingError {
    #[error("missing variable {0}")]
    Missing(String),
    #[error("unknown variable {0}")]
    Unknown(String),
    #[error("variable {field} expects {expected:?}, got {actual:?}")]
    Type {
        field: String,
        expected: ValueType,
        actual: ValueType,
    },
    #[error("invalid value for variable {0}")]
    Invalid(String),
    #[error("invalid lookup table {table}: {source}")]
    Table {
        table: String,
        #[source]
        source: TableError,
    },
    #[error("lookup {0} requires a table variable and a text key")]
    LookupType(String),
    #[error("lookup table {table} has no row with key {key:?}")]
    LookupKey { table: String, key: String },
    #[error("lookup table {table} must declare column {column} as {expected:?}")]
    LookupColumn {
        table: String,
        column: String,
        expected: ValueType,
    },
    #[error("a lookup table must be used through a lookup expression")]
    ScalarRequired,
    #[error("a row field is only available inside a repeating row")]
    RowScope,
    #[error("the row visibility condition must return a boolean")]
    RowCondition,
    #[error("integer arithmetic requires two integer operands")]
    ArithmeticType,
    #[error("integer arithmetic overflow")]
    ArithmeticOverflow,
    #[error("invalid input to filter {0:?}")]
    Filter(Filter),
    #[error("expression depth, operation count or text size exceeded")]
    Limit,
    #[error(transparent)]
    Gs1(#[from] Gs1Error),
}

pub struct Bindings<'a> {
    schema: &'a Schema,
    record: &'a Record,
    row: Option<&'a Record>,
}

impl<'a> Bindings<'a> {
    pub fn new(schema: &'a Schema, record: &'a Record) -> Result<Self, BindingError> {
        for (name, value) in record {
            let variable = schema
                .get(name)
                .ok_or_else(|| BindingError::Unknown(name.clone()))?;
            if value.kind() != variable.kind {
                return Err(BindingError::Type {
                    field: name.clone(),
                    expected: variable.kind,
                    actual: value.kind(),
                });
            }
            match value {
                Value::LookupTable(table) => {
                    table.validate().map_err(|source| BindingError::Table {
                        table: name.clone(),
                        source,
                    })?;
                }
                _ if !value.valid() => return Err(BindingError::Invalid(name.clone())),
                _ => (),
            }
        }
        Ok(Self {
            schema,
            record,
            row: None,
        })
    }

    pub fn evaluate(&self, expression: &Expr) -> Result<String, BindingError> {
        self.evaluate_with_trace(expression, BindingRole::Value, None)
    }

    pub fn evaluate_with_trace(
        &self,
        expression: &Expr,
        role: BindingRole,
        trace: Option<&mut BindingTrace<'_>>,
    ) -> Result<String, BindingError> {
        let mut operations = 4096;
        display(&self.eval(expression, 0, &mut operations, role, trace)?)
    }

    /// Keep required inputs, filters and expression limits active without
    /// assembling an absent symbol's data into a printable GS1 message.
    pub fn validate_hidden_payload(
        &self,
        expression: &Expr,
        symbology: Option<ir::Symbology>,
    ) -> Result<(), BindingError> {
        self.validate_hidden_payload_with_trace(expression, symbology, None)
    }

    pub fn validate_hidden_payload_with_trace(
        &self,
        expression: &Expr,
        symbology: Option<ir::Symbology>,
        mut trace: Option<&mut BindingTrace<'_>>,
    ) -> Result<(), BindingError> {
        if let Expr::Gs1(fields) = expression {
            let mut operations = 4095;
            if fields.len() > operations {
                return Err(BindingError::Limit);
            }
            Gs1Data::validate_identifiers(
                fields,
                matches!(
                    symbology,
                    Some(ir::Symbology::Gs1DataMatrix | ir::Symbology::Gs1DataMatrixSquare(_))
                ),
            )?;
            for field in fields {
                self.eval(
                    &field.input,
                    1,
                    &mut operations,
                    BindingRole::Value,
                    trace.as_deref_mut(),
                )?;
            }
        } else {
            self.evaluate_with_trace(expression, BindingRole::Value, trace)?;
        }
        Ok(())
    }

    pub fn evaluate_boolean(&self, expression: &Expr) -> Result<bool, BindingError> {
        self.evaluate_boolean_with_trace(expression, None)
    }

    pub fn evaluate_boolean_with_trace(
        &self,
        expression: &Expr,
        trace: Option<&mut BindingTrace<'_>>,
    ) -> Result<bool, BindingError> {
        let mut operations = 4096;
        match self.eval(
            expression,
            0,
            &mut operations,
            BindingRole::Condition,
            trace,
        )? {
            Value::Boolean(value) => Ok(value),
            Value::Text(value) if matches!(expression, Expr::DecimalCases { .. }) => {
                value.parse().map_err(|_| BindingError::RowCondition)
            }
            _ => Err(BindingError::RowCondition),
        }
    }

    pub fn table(&self, name: &str) -> Result<&'a LookupTable, BindingError> {
        match self.input(name)? {
            Value::LookupTable(table) => Ok(table),
            _ => Err(BindingError::LookupType(name.to_owned())),
        }
    }

    pub fn in_row(&self, row: &'a Record) -> Self {
        Self {
            row: Some(row),
            ..*self
        }
    }

    /// Origin without evaluating an expression (for a filtered-out row).
    pub fn input_source(&self, name: &str) -> Option<ValueSource> {
        if self.record.contains_key(name) {
            Some(ValueSource::Sample)
        } else {
            self.schema
                .get(name)?
                .default
                .as_ref()
                .map(|_| ValueSource::Default)
        }
    }

    fn input(&self, name: &str) -> Result<&'a Value, BindingError> {
        let definition = self
            .schema
            .get(name)
            .ok_or_else(|| BindingError::Unknown(name.to_owned()))?;
        self.record
            .get(name)
            .or(definition.default.as_ref())
            .ok_or_else(|| BindingError::Missing(name.to_owned()))
    }

    fn eval(
        &self,
        expression: &Expr,
        depth: usize,
        operations: &mut usize,
        role: BindingRole,
        mut trace: Option<&mut BindingTrace<'_>>,
    ) -> Result<Value, BindingError> {
        if depth >= 48 || *operations == 0 {
            return Err(BindingError::Limit);
        }
        *operations -= 1;
        let value = match expression {
            Expr::Literal(text) => Value::Text(text.clone()),
            Expr::Integer(number) => Value::Integer(*number),
            Expr::Present(name) => Value::Boolean(!self.text(name, role, trace)?.is_empty()),
            Expr::TextEquals { field, value } => {
                let input = self.text(field, role, trace)?;
                if !matches!(input, "0" | "1") || !matches!(value.as_str(), "0" | "1") {
                    return Err(BindingError::Invalid(field.clone()));
                }
                Value::Boolean(input == value)
            }
            Expr::DecimalCases {
                field,
                cases,
                fallback,
            } => {
                *operations = operations
                    .checked_sub(cases.len())
                    .ok_or(BindingError::Limit)?;
                let selected =
                    ir::DecimalCase::select(self.text(field, role, trace)?, cases, fallback)
                        .ok_or_else(|| BindingError::Invalid(field.clone()))?;
                Value::Text(selected.to_owned())
            }
            Expr::Field(name) => {
                let value = self.input(name)?;
                if matches!(value, Value::LookupTable(_)) {
                    return Err(BindingError::ScalarRequired);
                }
                if let Some(observer) = trace {
                    observer.field(name, role, self.record.contains_key(name), value)?;
                }
                value.clone()
            }
            Expr::RowField {
                column,
                column_type,
            } => {
                let row = self.row.ok_or(BindingError::RowScope)?;
                let value = row
                    .get(column)
                    .ok_or_else(|| BindingError::Missing(column.clone()))?;
                if value.kind() != *column_type {
                    return Err(BindingError::Type {
                        field: column.clone(),
                        expected: *column_type,
                        actual: value.kind(),
                    });
                }
                if let Some(observer) = trace {
                    observer.cell(None, column, role, value)?;
                }
                value.clone()
            }
            Expr::Concat(inputs) => {
                let mut text = String::new();
                for input in inputs {
                    let value =
                        self.eval(input, depth + 1, operations, role, trace.as_deref_mut())?;
                    text.push_str(&display(&value)?);
                    if text.len() > MAX_TEXT {
                        return Err(BindingError::Limit);
                    }
                }
                Value::Text(text)
            }
            Expr::Format { input, filters } => {
                let first = trace.as_ref().map_or(0, |t| t.inputs.len());
                let mut value =
                    self.eval(input, depth + 1, operations, role, trace.as_deref_mut())?;
                for filter in filters {
                    *operations = operations.checked_sub(1).ok_or(BindingError::Limit)?;
                    value = apply(value, filter)?;
                    check_size(&value)?;
                }
                if let Some(observer) = trace {
                    observer.filtered(first, role, filters, &value)?;
                }
                value
            }
            Expr::Gs1(fields) => {
                let values = fields
                    .iter()
                    .map(|field| {
                        let value = self.eval(
                            &field.input,
                            depth + 1,
                            operations,
                            role,
                            trace.as_deref_mut(),
                        )?;
                        Ok((field.ai.clone(), display(&value)?))
                    })
                    .collect::<Result<_, BindingError>>()?;
                Value::Text(Gs1Data::new(values)?.hri())
            }
            Expr::Lookup {
                table,
                key,
                column,
                column_type,
            } => {
                let key = self.eval(
                    key,
                    depth + 1,
                    operations,
                    BindingRole::Selector,
                    trace.as_deref_mut(),
                )?;
                let (index, value) = self.lookup(table, key, column, *column_type)?;
                if let Some(observer) = trace {
                    observer.cell(Some((table, index)), column, role, &value)?;
                }
                value
            }
            Expr::Arithmetic { op, left, right } => {
                let left = self.eval(left, depth + 1, operations, role, trace.as_deref_mut())?;
                let right = self.eval(right, depth + 1, operations, role, trace)?;
                arithmetic(*op, left, right)?
            }
        };
        check_size(&value)?;
        Ok(value)
    }

    fn text(
        &self,
        field: &str,
        role: BindingRole,
        trace: Option<&mut BindingTrace<'_>>,
    ) -> Result<&str, BindingError> {
        let value = self.input(field)?;
        check_size(value)?;
        if let Some(observer) = trace {
            observer.field(
                field,
                role.decision(),
                self.record.contains_key(field),
                value,
            )?;
        }
        match value {
            Value::Text(text) => Ok(text),
            _ => Err(BindingError::Type {
                field: field.into(),
                expected: ValueType::Text,
                actual: value.kind(),
            }),
        }
    }

    fn lookup(
        &self,
        name: &str,
        key: Value,
        column: &str,
        expected: ValueType,
    ) -> Result<(usize, Value), BindingError> {
        let table = self.table(name)?;
        let Value::Text(key) = key else {
            return Err(BindingError::LookupType(name.to_owned()));
        };
        let invalid_column = || BindingError::LookupColumn {
            table: name.to_owned(),
            column: column.to_owned(),
            expected,
        };
        if table.columns.get(column) != Some(&expected) {
            return Err(invalid_column());
        }
        let Some((index, row)) = table.rows.iter().enumerate().find(
            |(_, row)| matches!(row.get(&table.key), Some(Value::Text(value)) if value == &key),
        ) else {
            return Err(BindingError::LookupKey {
                table: name.to_owned(),
                key,
            });
        };
        Ok((
            index + 1,
            row.get(column).cloned().ok_or_else(invalid_column)?,
        ))
    }
}

fn arithmetic(op: ArithmeticOp, left: Value, right: Value) -> Result<Value, BindingError> {
    let (Value::Integer(left), Value::Integer(right)) = (left, right) else {
        return Err(BindingError::ArithmeticType);
    };
    let result = match op {
        ArithmeticOp::Add => left.checked_add(right),
        ArithmeticOp::Subtract => left.checked_sub(right),
        ArithmeticOp::Multiply => left.checked_mul(right),
    };
    result
        .map(Value::Integer)
        .ok_or(BindingError::ArithmeticOverflow)
}

fn check_size(value: &Value) -> Result<(), BindingError> {
    if matches!(value, Value::Text(text) if text.len() > MAX_TEXT) {
        return Err(BindingError::Limit);
    }
    Ok(())
}

/// Scalar display used by plain text bindings, before any explicit filters.
pub fn display(value: &Value) -> Result<String, BindingError> {
    Ok(match value {
        Value::Text(v) | Value::Date(v) => v.clone(),
        Value::Boolean(v) => v.to_string(),
        Value::Integer(v) => v.to_string(),
        Value::Decimal(v) => v.to_string(),
        Value::LookupTable(_) => return Err(BindingError::ScalarRequired),
    })
}

fn apply(value: Value, filter: &Filter) -> Result<Value, BindingError> {
    let invalid = || BindingError::Filter(filter.clone());
    let result = match filter {
        Filter::Trim => display(&value)?.trim().to_owned(),
        Filter::Upper => display(&value)?.to_uppercase(),
        Filter::Lower => display(&value)?.to_lowercase(),
        Filter::ZeroPad { width } => {
            let text = display(&value)?;
            if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            format!("{text:0>width$}", width = usize::from(*width))
        }
        Filter::DutchFixed { places } if *places <= 1 => {
            let Value::Text(text) = value else {
                return Err(invalid());
            };
            let (whole, fraction) = ir::decimal_digits(&text).ok_or_else(invalid)?;
            let exact = fraction.trim_end_matches('0');
            if (whole.len() > 1 && whole.starts_with('0')) || exact.len() > usize::from(*places) {
                return Err(invalid());
            }
            if *places == 0 {
                whole.to_owned()
            } else {
                format!("{whole},{exact:0<1}")
            }
        }
        Filter::Decimal { places } if *places <= 12 => {
            let places = usize::from(*places);
            match value {
                Value::Integer(v) if places == 0 => v.to_string(),
                Value::Integer(v) => format!("{v}.{:0<places$}", ""),
                Value::Decimal(v) => format!("{v:.places$}"),
                _ => return Err(invalid()),
            }
        }
        Filter::IntegerRange { min, max } => match value {
            Value::Integer(number) if (*min..=*max).contains(&number) => return Ok(value),
            _ => return Err(invalid()),
        },
        Filter::AddYears { years } => {
            let Value::Date(date) = &value else {
                return Err(invalid());
            };
            if !value.valid() {
                return Err(invalid());
            }
            let year = date[..4].parse::<i32>().map_err(|_| invalid())?;
            let next = year.checked_add(*years).ok_or_else(invalid)?;
            let shifted = Value::Date(format!("{next:04}{}", &date[4..]));
            return shifted.valid().then_some(shifted).ok_or_else(invalid);
        }
        Filter::DateYyMmDd | Filter::DateMask { .. } => {
            let Value::Date(date) = value else {
                return Err(invalid());
            };
            if !Value::Date(date.clone()).valid() {
                return Err(invalid());
            }
            let mask = match filter {
                Filter::DateMask { mask } => *mask,
                _ => DateMask::Short,
            };
            match mask {
                DateMask::Iso => date,
                DateMask::YearDayMonth => format!("{}-{}-{}", &date[..4], &date[8..], &date[5..7]),
                DateMask::Compact => date.replace('-', ""),
                DateMask::DayFirst => format!("{}/{}/{}", &date[8..], &date[5..7], &date[..4]),
                DateMask::Short => date[2..].replace('-', ""),
            }
        }
        Filter::Mod43CheckDigit => {
            const ALPHABET: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-. $/+%";
            let mut text = display(&value)?;
            if text.is_empty() {
                return Err(invalid());
            }
            let sum = text
                .chars()
                .try_fold(0, |sum, ch| {
                    ALPHABET.find(ch).map(|index| (sum + index) % 43)
                })
                .ok_or_else(invalid)?;
            text.push(char::from(ALPHABET.as_bytes()[sum]));
            text
        }
        Filter::Gs1CheckDigit => {
            let mut text = display(&value)?;
            text.push(char::from(b'0' + check_digit(&text).ok_or_else(invalid)?));
            text
        }
        _ => return Err(invalid()),
    };
    Ok(Value::Text(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ir::{AiField, Variable};

    #[test]
    fn binds_types_and_validates_dates_before_formatting() {
        let schema = Schema::from([(
            "expiry".into(),
            Variable {
                kind: ValueType::Date,
                default: None,
            },
        )]);
        let data = Record::from([("expiry".into(), Value::Date("2028-02-29".into()))]);
        let expr = Expr::Gs1(vec![AiField {
            ai: "17".into(),
            input: Expr::Format {
                input: Box::new(Expr::Field("expiry".into())),
                filters: vec![Filter::DateYyMmDd],
            },
        }]);
        assert_eq!(
            Bindings::new(&schema, &data)
                .unwrap()
                .evaluate(&expr)
                .unwrap(),
            "(17)280229"
        );
        let empty = Record::new();
        assert!(matches!(
            Bindings::new(&schema, &empty).unwrap().evaluate(&expr),
            Err(BindingError::Missing(_))
        ));
        let bad = Record::from([("expiry".into(), Value::Date("2027-02-29".into()))]);
        assert!(matches!(
            Bindings::new(&schema, &bad),
            Err(BindingError::Invalid(_))
        ));
    }
}
