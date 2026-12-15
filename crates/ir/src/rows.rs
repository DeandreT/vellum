use serde::{Deserialize, Serialize};

use crate::{Element, Expr, Invalid, Length, Template, TypographyStyle, ValueType};

pub const REPEATING_ROWS_SCHEMA_VERSION: u16 = 3;
const MAX_COLUMNS: usize = 16;

/// A fixed region that renders one template row per visible source record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RowsLayout {
    pub table: String,
    pub row_height: Length,
    /// Horizontal inset from each column's grid line to the cell text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_inset: Option<Length>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_when: Option<Expr>,
    pub columns: Vec<RowColumn>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RowColumn {
    pub x: Length,
    pub width: Length,
    pub value: Expr,
    pub style: TypographyStyle,
}

impl RowsLayout {
    pub(crate) fn expressions(&self) -> impl Iterator<Item = &Expr> {
        self.show_when
            .iter()
            .chain(self.columns.iter().map(|column| &column.value))
    }

    pub(crate) fn validate(&self, template: &Template, element: &Element) -> Result<(), Invalid> {
        let invalid = |reason| Invalid::RepeatingRows {
            element: element.id.clone(),
            reason,
        };
        if template.schema_version < REPEATING_ROWS_SCHEMA_VERSION {
            return Err(invalid("this layout requires schema version 3"));
        }
        if template
            .variables
            .get(&self.table)
            .map(|variable| variable.kind)
            != Some(ValueType::LookupTable)
        {
            return Err(invalid("the source must be a declared lookup table"));
        }
        let bounds = element.bounds;
        if self.row_height <= Length::ZERO || self.row_height > bounds.height {
            return Err(invalid(
                "a row must have positive height and fit its region",
            ));
        }
        if self.columns.is_empty() || self.columns.len() > MAX_COLUMNS {
            return Err(invalid("declare 1–16 columns"));
        }
        if let Some(inset) = self.grid_inset
            && (inset <= Length::ZERO
                || self.columns.iter().any(|c| {
                    c.x < inset
                        || c.x.mm() + c.width.mm() + inset.mm() > bounds.width.mm() + 0.000_000_5
                }))
        {
            return Err(invalid("grid insets must fit the row region"));
        }
        let mut right = 0.0;
        for column in &self.columns {
            const SLACK_MM: f64 = 0.000_000_5;
            let left = column.x.mm();
            if column.x < Length::ZERO || left + SLACK_MM < right || column.width <= Length::ZERO {
                return Err(invalid(
                    "columns must have positive width and run left to right without overlap",
                ));
            }
            right = left + column.width.mm();
            if right > bounds.width.mm() + SLACK_MM || !column.style.valid() {
                return Err(invalid("each styled column must fit its region"));
            }
        }
        Ok(())
    }
}
