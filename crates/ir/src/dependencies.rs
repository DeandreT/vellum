//! Structural references for inspection. Unlike `visit_fields`, this retains row
//! scope and distinguishes control inputs from possible output values.
use crate::{Content, Element, Expr, ValueType};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BindingPath {
    Field(String),
    Column { table: String, column: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BindingRole {
    Value,
    Selector,
    Condition,
    Position,
}

impl BindingRole {
    /// Decisions select a result. Their inputs aren't the selected value.
    pub const fn decision(self) -> Self {
        match self {
            Self::Value => Self::Selector,
            other => other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BindingChannel {
    Text,
    Barcode,
    Caption,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingDependency {
    pub binding: BindingPath,
    pub role: BindingRole,
    pub channel: Option<BindingChannel>,
    pub column_type: Option<ValueType>,
    /// A lookup result, even into the current table, isn't a direct row read.
    pub is_row_field: bool,
}

impl Expr {
    /// Visit in evaluation order; a row reference needs its enclosing table.
    /// Control references have no output channel, even inside a value expression.
    pub fn visit_dependencies(
        &self,
        row_table: Option<&str>,
        role: BindingRole,
        channel: Option<BindingChannel>,
        visit: &mut impl FnMut(BindingDependency),
    ) {
        let output = |role| {
            if role == BindingRole::Value {
                channel
            } else {
                None
            }
        };
        let field = |name: &str, role| BindingDependency {
            binding: BindingPath::Field(name.into()),
            role,
            channel: output(role),
            column_type: None,
            is_row_field: false,
        };
        let cell = |table: &str, column: &str, kind, is_row_field| BindingDependency {
            binding: BindingPath::Column {
                table: table.into(),
                column: column.into(),
            },
            role,
            channel: output(role),
            column_type: Some(kind),
            is_row_field,
        };
        match self {
            Self::Literal(_) | Self::Integer(_) => {}
            Self::Field(name) => visit(field(name, role)),
            Self::Present(name)
            | Self::DecimalCases { field: name, .. }
            | Self::TextEquals { field: name, .. } => visit(field(name, role.decision())),
            Self::RowField {
                column,
                column_type,
            } => {
                if let Some(table) = row_table {
                    visit(cell(table, column, *column_type, true));
                }
            }
            Self::Lookup {
                table,
                key,
                column,
                column_type,
            } => {
                key.visit_dependencies(row_table, BindingRole::Selector, None, visit);
                visit(cell(table, column, *column_type, false));
            }
            Self::Format { input, .. } => input.visit_dependencies(row_table, role, channel, visit),
            Self::Concat(parts) => {
                for part in parts {
                    part.visit_dependencies(row_table, role, channel, visit);
                }
            }
            Self::Gs1(parts) => {
                for part in parts {
                    part.input
                        .visit_dependencies(row_table, role, channel, visit);
                }
            }
            Self::Arithmetic { left, right, .. } => {
                left.visit_dependencies(row_table, role, channel, visit);
                right.visit_dependencies(row_table, role, channel, visit);
            }
        }
    }
}

impl Element {
    /// Ordered occurrences, not a deduplicated list or evidence of actual emission.
    pub fn dependencies(&self) -> Vec<BindingDependency> {
        use BindingChannel::{Barcode, Caption, Text};
        use BindingRole::{Condition, Position, Value};
        let mut references = Vec::new();
        let mut add = |dependency| references.push(dependency);
        if let Some(condition) = &self.show_when {
            condition.visit_dependencies(None, Condition, None, &mut add);
        }
        if let Some(position) = &self.position {
            for axis in position.expressions() {
                axis.visit_dependencies(None, Position, None, &mut add);
            }
        }
        match &self.content {
            Content::RepeatRows { layout } => {
                let table = Some(layout.table.as_str());
                if let Some(condition) = &layout.show_when {
                    condition.visit_dependencies(table, Condition, None, &mut add);
                }
                for column in &layout.columns {
                    column
                        .value
                        .visit_dependencies(table, Value, Some(Text), &mut add);
                }
            }
            Content::Barcode { value, style } => {
                value.visit_dependencies(None, Value, Some(Barcode), &mut add);
                if style.human_readable {
                    value.visit_dependencies(None, Value, Some(Caption), &mut |dependency| {
                        if dependency.role == Value {
                            add(dependency);
                        }
                    });
                }
            }
            Content::Field { value, .. } | Content::ShapedText { value, .. } => {
                value.visit_dependencies(None, Value, Some(Text), &mut add);
            }
            _ => {}
        }
        references
    }
}
