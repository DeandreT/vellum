use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
    Text,
    Integer,
    Decimal,
    Boolean,
    Date,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Value {
    Text(String),
    Integer(i64),
    Decimal(f64),
    Boolean(bool),
    /// Gregorian ISO 8601 calendar date, YYYY-MM-DD.
    Date(String),
}

impl Value {
    pub const fn kind(&self) -> ValueType {
        match self {
            Self::Text(_) => ValueType::Text,
            Self::Integer(_) => ValueType::Integer,
            Self::Decimal(_) => ValueType::Decimal,
            Self::Boolean(_) => ValueType::Boolean,
            Self::Date(_) => ValueType::Date,
        }
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::Decimal(n) => n.is_finite(),
            Self::Date(date) => {
                let bytes = date.as_bytes();
                if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
                    return false;
                }
                let digits = |range: std::ops::Range<usize>| {
                    bytes[range].iter().try_fold(0_u16, |n, b| {
                        b.is_ascii_digit().then(|| n * 10 + u16::from(b - b'0'))
                    })
                };
                matches!((digits(0..4), digits(5..7), digits(8..10)),
                    (Some(y), Some(m), Some(d)) if y > 0 && d > 0 && d <= days_in_month(y, m))
            }
            _ => true,
        }
    }
}

pub fn days_in_month(year: u16, month: u16) -> u16 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        _ => 0,
    }
}

pub type Record = BTreeMap<String, Value>;
pub type Schema = BTreeMap<String, Variable>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variable {
    pub kind: ValueType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Expr {
    Literal(String),
    Field(String),
    Concat(Vec<Expr>),
    Format {
        input: Box<Expr>,
        filters: Vec<Filter>,
    },
    Gs1(Vec<AiField>),
}

impl Expr {
    pub fn visit_fields(&self, visit: &mut impl FnMut(&str)) {
        match self {
            Self::Literal(_) => (),
            Self::Field(name) => visit(name),
            Self::Concat(parts) => {
                for part in parts {
                    part.visit_fields(visit);
                }
            }
            Self::Format { input, .. } => input.visit_fields(visit),
            Self::Gs1(fields) => {
                for field in fields {
                    field.input.visit_fields(visit);
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiField {
    pub ai: String,
    pub input: Expr,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Filter {
    Trim,
    Upper,
    Lower,
    ZeroPad { width: u16 },
    Decimal { places: u8 },
    DateYyMmDd,
    Gs1CheckDigit,
}
