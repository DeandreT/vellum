use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::{Expr, Length, Schema, Unit, ValueType};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecimalOp {
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecimalCase {
    pub op: DecimalOp,
    pub threshold: String,
    pub value: String,
}

/// Split unsigned decimal text into unmodified whole and fractional digits.
/// A single dot or comma is a decimal mark, never a grouping separator.
pub fn decimal_digits(digits: &str) -> Option<(&str, &str)> {
    if digits.len() > 128 {
        return None;
    }
    let (whole, fraction) = match digits.split_once(['.', ',']) {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (digits, ""),
    };
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((whole, fraction))
}

// Compare normalized digit strings, never a rounded binary float.
fn decimal(text: &str) -> Option<(bool, usize, &str, &str)> {
    if text.len() > 128 {
        return None;
    }
    let (whole, fraction) = decimal_digits(text.strip_prefix(['+', '-']).unwrap_or(text))?;
    let whole = whole.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    let negative = text.starts_with('-') && !(whole.is_empty() && fraction.is_empty());
    Some((!negative, whole.len(), whole, fraction))
}

impl DecimalCase {
    pub fn select<'a>(input: &str, cases: &'a [Self], fallback: &'a str) -> Option<&'a str> {
        let number = decimal(input)?;
        if !(1..=128).contains(&cases.len()) {
            return None;
        }
        let mut selected = None;
        for case in cases {
            let threshold = decimal(&case.threshold)?;
            let order = match (number.0, threshold.0) {
                (false, false) => threshold.cmp(&number),
                _ => number.cmp(&threshold),
            };
            let matches = match case.op {
                DecimalOp::Lt => order == Ordering::Less,
                DecimalOp::Le => order != Ordering::Greater,
                DecimalOp::Gt => order == Ordering::Greater,
                DecimalOp::Ge => order != Ordering::Less,
            };
            if matches && selected.is_none() {
                selected = Some(case.value.as_str());
            }
        }
        Some(selected.unwrap_or(fallback))
    }
}

/// Absolute design coordinates before stock offsets. Omitted axes retain
/// their static bounds. Only literal millimetre results may be selected.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<Expr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<Expr>,
}

impl Position {
    pub fn expressions(&self) -> impl Iterator<Item = &Expr> {
        self.x.iter().chain(&self.y)
    }

    pub fn coordinate(text: &str) -> Option<Length> {
        decimal(text)?;
        Length::new(text.parse().ok()?, Unit::Mm).ok()
    }

    pub(crate) fn valid(&self, schema: &Schema) -> bool {
        (self.x.is_some() || self.y.is_some())
            && self
                .expressions()
                .all(|expr| expr.valid_cases(schema, |v| Self::coordinate(v).is_some()))
    }
}

impl Expr {
    pub(crate) fn valid_cases(&self, schema: &Schema, output: impl Fn(&str) -> bool) -> bool {
        let Self::DecimalCases {
            field,
            cases,
            fallback,
        } = self
        else {
            return false;
        };
        schema.get(field).is_some_and(|v| v.kind == ValueType::Text)
            && DecimalCase::select("0", cases, fallback).is_some()
            && output(fallback)
            && cases.iter().all(|case| output(&case.value))
    }

    pub(crate) fn valid_decisions(&self, schema: &Schema) -> bool {
        match self {
            Self::DecimalCases { .. } => self.valid_cases(schema, |v| v.len() <= 16_384),
            Self::TextEquals { field, value } => {
                matches!(value.as_str(), "0" | "1")
                    && schema.get(field).is_some_and(|v| v.kind == ValueType::Text)
            }
            Self::Present(name) => schema.get(name).is_some_and(|v| v.kind == ValueType::Text),
            Self::Concat(parts) => parts.iter().all(|part| part.valid_decisions(schema)),
            Self::Format { input, .. } | Self::Lookup { key: input, .. } => {
                input.valid_decisions(schema)
            }
            Self::Gs1(parts) => parts.iter().all(|part| part.input.valid_decisions(schema)),
            Self::Arithmetic { left, right, .. } => {
                left.valid_decisions(schema) && right.valid_decisions(schema)
            }
            _ => true,
        }
    }
}
