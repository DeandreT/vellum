//! Deterministic, typed data binding. No scripts, I/O, time, or locale inputs.

pub mod gs1;

use ir::{Expr, Filter, Record, Schema, Value, ValueType};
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
            if !value.valid() {
                return Err(BindingError::Invalid(name.clone()));
            }
        }
        Ok(Self { schema, record })
    }

    pub fn evaluate(&self, expression: &Expr) -> Result<String, BindingError> {
        let mut operations = 4096;
        self.eval(expression, 0, &mut operations)
            .map(|value| display(&value))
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
            Expr::Field(name) => {
                let definition = self
                    .schema
                    .get(name)
                    .ok_or_else(|| BindingError::Unknown(name.clone()))?;
                self.record
                    .get(name)
                    .or(definition.default.as_ref())
                    .cloned()
                    .ok_or_else(|| BindingError::Missing(name.clone()))?
            }
            Expr::Concat(inputs) => {
                let mut text = String::new();
                for input in inputs {
                    text.push_str(&display(&self.eval(input, depth + 1, operations)?));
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
                        Ok((field.ai.clone(), display(&value)))
                    })
                    .collect::<Result<_, BindingError>>()?;
                Value::Text(Gs1Data::new(values)?.hri())
            }
        };
        check_size(&value)?;
        Ok(value)
    }
}

fn check_size(value: &Value) -> Result<(), BindingError> {
    if matches!(value, Value::Text(text) if text.len() > MAX_TEXT) {
        return Err(BindingError::Limit);
    }
    Ok(())
}

fn display(value: &Value) -> String {
    match value {
        Value::Text(v) | Value::Date(v) => v.clone(),
        Value::Boolean(v) => v.to_string(),
        Value::Integer(v) => v.to_string(),
        Value::Decimal(v) => v.to_string(),
    }
}

fn apply(value: Value, filter: &Filter) -> Result<Value, BindingError> {
    let invalid = || BindingError::Filter(filter.clone());
    let result = match filter {
        Filter::Trim => display(&value).trim().to_owned(),
        Filter::Upper => display(&value).to_uppercase(),
        Filter::Lower => display(&value).to_lowercase(),
        Filter::ZeroPad { width } => {
            let text = display(&value);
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
        Filter::DateYyMmDd => match value {
            Value::Date(date) if Value::Date(date.clone()).valid() => date[2..].replace('-', ""),
            _ => return Err(invalid()),
        },
        Filter::Gs1CheckDigit => {
            let mut text = display(&value);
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
