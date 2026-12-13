//! Deterministic, typed data binding. No scripts, I/O, time, or locale inputs.

pub mod gs1;

use ir::{
    ArithmeticOp, DateMask, Expr, Filter, LookupTable, Record, Schema, TableError, Value, ValueType,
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
        let mut operations = 4096;
        display(&self.eval(expression, 0, &mut operations)?)
    }

    pub fn evaluate_boolean(&self, expression: &Expr) -> Result<bool, BindingError> {
        let mut operations = 4096;
        match self.eval(expression, 0, &mut operations)? {
            Value::Boolean(value) => Ok(value),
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
    ) -> Result<Value, BindingError> {
        if depth >= 48 || *operations == 0 {
            return Err(BindingError::Limit);
        }
        *operations -= 1;
        let value = match expression {
            Expr::Literal(text) => Value::Text(text.clone()),
            Expr::Integer(number) => Value::Integer(*number),
            Expr::Field(name) => {
                let value = self.input(name)?;
                if matches!(value, Value::LookupTable(_)) {
                    return Err(BindingError::ScalarRequired);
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
                value.clone()
            }
            Expr::Concat(inputs) => {
                let mut text = String::new();
                for input in inputs {
                    text.push_str(&display(&self.eval(input, depth + 1, operations)?)?);
                    if text.len() > MAX_TEXT {
                        return Err(BindingError::Limit);
                    }
                }
                Value::Text(text)
            }
            Expr::Format { input, filters } => {
                let mut value = self.eval(input, depth + 1, operations)?;
                for filter in filters {
                    *operations = operations.checked_sub(1).ok_or(BindingError::Limit)?;
                    value = apply(value, filter)?;
                    check_size(&value)?;
                }
                value
            }
            Expr::Gs1(fields) => {
                let values = fields
                    .iter()
                    .map(|field| {
                        let value = self.eval(&field.input, depth + 1, operations)?;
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
                let key = self.eval(key, depth + 1, operations)?;
                self.lookup(table, key, column, *column_type)?
            }
            Expr::Arithmetic { op, left, right } => {
                let left = self.eval(left, depth + 1, operations)?;
                let right = self.eval(right, depth + 1, operations)?;
                arithmetic(*op, left, right)?
            }
        };
        check_size(&value)?;
        Ok(value)
    }

    fn lookup(
        &self,
        name: &str,
        key: Value,
        column: &str,
        expected: ValueType,
    ) -> Result<Value, BindingError> {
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
        let Some(row) = table
            .rows
            .iter()
            .find(|row| matches!(row.get(&table.key), Some(Value::Text(value)) if value == &key))
        else {
            return Err(BindingError::LookupKey {
                table: name.to_owned(),
                key,
            });
        };
        row.get(column).cloned().ok_or_else(invalid_column)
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

fn display(value: &Value) -> Result<String, BindingError> {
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
                DateMask::Compact => date.replace('-', ""),
                DateMask::DayFirst => format!("{}/{}/{}", &date[8..], &date[5..7], &date[..4]),
                DateMask::Short => date[2..].replace('-', ""),
            }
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
