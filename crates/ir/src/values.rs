use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

mod lookup_json;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
    Text,
    Integer,
    Decimal,
    Boolean,
    Date,
    LookupTable,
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
    LookupTable(Box<LookupTable>),
}

impl Value {
    pub const fn kind(&self) -> ValueType {
        match self {
            Self::Text(_) => ValueType::Text,
            Self::Integer(_) => ValueType::Integer,
            Self::Decimal(_) => ValueType::Decimal,
            Self::Boolean(_) => ValueType::Boolean,
            Self::Date(_) => ValueType::Date,
            Self::LookupTable(_) => ValueType::LookupTable,
        }
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::Decimal(n) => n.is_finite(),
            Self::LookupTable(table) => table.validate().is_ok(),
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

/// An external snapshot of scalar rows in source order. The key is a unique,
/// non-empty text column, so numeric-looking identifiers are never coerced.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LookupTable {
    pub key: String,
    #[serde(deserialize_with = "lookup_json::columns")]
    pub columns: BTreeMap<String, ValueType>,
    #[serde(deserialize_with = "lookup_json::rows")]
    pub rows: Vec<Record>,
}

#[derive(Debug, Error)]
pub enum TableError {
    #[error(
        "a lookup table needs at most 10,000 rows and 64 named scalar columns, with a text key column"
    )]
    Schema,
    #[error("row {row} must contain exactly the declared columns")]
    Shape { row: usize },
    #[error("row {row} column {column} must contain a valid {expected:?} value")]
    Cell {
        row: usize,
        column: String,
        expected: ValueType,
    },
    #[error("row {row} has an empty text key")]
    EmptyKey { row: usize },
    #[error("row {row} has duplicate text key {key:?}")]
    Duplicate { row: usize, key: String },
}

impl LookupTable {
    pub fn validate(&self) -> Result<(), TableError> {
        if self.rows.len() > 10_000
            || self.columns.len() > 64
            || self.columns.get(&self.key) != Some(&ValueType::Text)
            || self
                .columns
                .iter()
                .any(|(name, kind)| name.trim().is_empty() || *kind == ValueType::LookupTable)
        {
            return Err(TableError::Schema);
        }
        let mut keys = BTreeSet::new();
        for (index, values) in self.rows.iter().enumerate() {
            let row = index + 1;
            if values.len() != self.columns.len() {
                return Err(TableError::Shape { row });
            }
            for (column, &expected) in &self.columns {
                if !values
                    .get(column)
                    .is_some_and(|value| value.kind() == expected && value.valid())
                {
                    return Err(TableError::Cell {
                        row,
                        column: column.clone(),
                        expected,
                    });
                }
            }
            let Some(Value::Text(key)) = values.get(&self.key) else {
                return Err(TableError::Shape { row });
            };
            if key.is_empty() {
                return Err(TableError::EmptyKey { row });
            }
            if !keys.insert(key) {
                return Err(TableError::Duplicate {
                    row,
                    key: key.clone(),
                });
            }
        }
        Ok(())
    }
}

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
    Integer(i64),
    Field(String),
    /// True for nonempty text, using the field's usual default and requiredness.
    Present(String),
    /// Exact binary text switch, without numeric coercion.
    TextEquals {
        field: String,
        value: String,
    },
    DecimalCases {
        field: String,
        cases: Vec<crate::DecimalCase>,
        fallback: String,
    },
    RowField {
        column: String,
        column_type: ValueType,
    },
    Concat(Vec<Expr>),
    Format {
        input: Box<Expr>,
        filters: Vec<Filter>,
    },
    Gs1(Vec<AiField>),
    Lookup {
        table: String,
        key: Box<Expr>,
        column: String,
        column_type: ValueType,
    },
    Arithmetic {
        op: ArithmeticOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
}

impl Expr {
    pub fn visit_fields(&self, visit: &mut impl FnMut(&str)) {
        match self {
            Self::Literal(_) | Self::Integer(_) | Self::RowField { .. } => (),
            Self::Field(name) | Self::Present(name) => visit(name),
            Self::DecimalCases { field, .. } | Self::TextEquals { field, .. } => visit(field),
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
            Self::Lookup { table, key, .. } => {
                visit(table);
                key.visit_fields(visit);
            }
            Self::Arithmetic { left, right, .. } => {
                left.visit_fields(visit);
                right.visit_fields(visit);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArithmeticOp {
    Add,
    Subtract,
    Multiply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DateMask {
    #[serde(rename = "YYYY-MM-DD")]
    Iso,
    #[serde(rename = "YYYY-DD-MM")]
    YearDayMonth,
    #[serde(rename = "YYYYMMDD")]
    Compact,
    #[serde(rename = "DD/MM/YYYY")]
    DayFirst,
    #[serde(rename = "YYMMDD")]
    Short,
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
    ZeroPad {
        width: u16,
    },
    Decimal {
        places: u8,
    },
    /// Exact unsigned text with zero or one displayed decimal place (LCID 0x0413).
    DutchFixed {
        places: u8,
    },
    IntegerRange {
        min: i64,
        max: i64,
    },
    DateYyMmDd,
    DateMask {
        mask: DateMask,
    },
    Gs1CheckDigit,
    Mod43CheckDigit,
    AddYears {
        years: i32,
    },
}
