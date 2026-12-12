use ir::{
    BarcodeStyle, Bounds, Content, Element, Expr, Length, Point, ShapeStyle, Symbology, TextStyle,
    Unit, ValueType, Variable,
};

use super::{Studio, StudioError};

pub const VARIABLE_TYPES: [ValueType; 6] = [
    ValueType::Text,
    ValueType::Integer,
    ValueType::Decimal,
    ValueType::Boolean,
    ValueType::Date,
    ValueType::LookupTable,
];

pub const fn variable_type_title(kind: ValueType) -> &'static str {
    match kind {
        ValueType::Text => "Text",
        ValueType::Integer => "Integer",
        ValueType::Decimal => "Decimal",
        ValueType::Boolean => "Boolean",
        ValueType::Date => "Date",
        ValueType::LookupTable => "Lookup table",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertKind {
    Text,
    Barcode,
    Rectangle,
    Line,
}

impl InsertKind {
    pub const ALL: [Self; 4] = [Self::Text, Self::Barcode, Self::Rectangle, Self::Line];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Barcode => "barcode",
            Self::Rectangle => "rectangle",
            Self::Line => "line",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Barcode => "Code 128",
            Self::Rectangle => "Rectangle",
            Self::Line => "Line",
        }
    }
}

pub fn stock_length(field: &str, raw: &str, unit: Unit) -> Result<Length, StudioError> {
    let length = raw
        .trim()
        .parse::<f64>()
        .ok()
        .and_then(|value| Length::new(value, unit).ok())
        .filter(|length| *length > Length::ZERO)
        .ok_or_else(|| StudioError::Input {
            field: field.into(),
            expected: "a positive physical length up to 100000 mm",
        })?;
    Ok(length)
}

impl Studio {
    pub fn insert(&mut self, kind: InsertKind) -> Result<(), StudioError> {
        let template = self.editor.template();
        let (width, height) = template.stock.page_size();
        let mm = |value| Length::new(value, Unit::Mm);
        let w = width.mm();
        let h = height.mm();
        let mut bounds = Bounds {
            x: mm(w * 0.05)?,
            y: mm(h * 0.12)?,
            width: mm((w * 0.90).min(100.0))?,
            height: mm((h * 0.25).min(16.0))?,
        };
        let content = match kind {
            InsertKind::Text => Content::Text {
                text: "Label text".into(),
                style: TextStyle {
                    size: mm((h * 0.12).min(4.0))?,
                    align: Default::default(),
                    bold: false,
                },
            },
            InsertKind::Barcode => {
                let symbology = Symbology::Code128;
                let payload = "000000";
                bounds.y = mm(h * 0.52)?;
                bounds.height = mm((h * 0.33).min(24.0))?;
                Content::Barcode {
                    value: Expr::Literal(payload.into()),
                    style: BarcodeStyle {
                        symbology,
                        module: formats::fit_barcode_module_width(
                            symbology,
                            payload,
                            bounds.width,
                            mm(0.375)?,
                            self.dpi,
                        )?,
                        human_readable: false,
                    },
                }
            }
            InsertKind::Rectangle => Content::Rectangle {
                style: ShapeStyle {
                    fill: false,
                    stroke: mm((w.min(h) * 0.02).min(0.5))?,
                },
            },
            InsertKind::Line => {
                bounds.y = mm(h * 0.43)?;
                bounds.height = mm((h * 0.02).min(0.5))?;
                Content::Line {
                    end: Point {
                        x: bounds.width,
                        y: Length::ZERO,
                    },
                    stroke: bounds.height,
                }
            }
        };
        let mut id = kind.id().to_owned();
        let mut suffix = 2;
        while template.elements.iter().any(|element| element.id == id) {
            id = format!("{}-{suffix}", kind.id());
            suffix += 1;
        }
        self.editor.insert(Element {
            id,
            name: kind.title().into(),
            bounds,
            content,
            rotation: Default::default(),
            ink: Default::default(),
            reverse: false,
        })?;
        Ok(())
    }

    pub fn add_variable(&mut self, raw: &str, kind: ValueType) -> Result<(), StudioError> {
        let name = raw.trim();
        if name.is_empty() {
            return Err(StudioError::Input {
                field: "Field name".into(),
                expected: "a non-empty name",
            });
        }
        self.editor.add_variable(
            name,
            Variable {
                kind,
                default: None,
            },
        )?;
        Ok(())
    }

    pub(super) fn bind_field(&mut self, raw: &str) -> Result<(), StudioError> {
        let mut selected = self.selected().ok_or(StudioError::NoSelection)?.clone();
        let name = if self.editor.template().variables.contains_key(raw) {
            raw
        } else {
            raw.trim()
        };
        if self
            .editor
            .template()
            .variables
            .get(name)
            .is_some_and(|field| field.kind == ValueType::LookupTable)
        {
            return Err(StudioError::Input {
                field: "Source field".into(),
                expected: "a scalar variable; select a column in Binding expression for a lookup",
            });
        }
        let value = Expr::Field(name.into());
        selected.content = match selected.content {
            Content::Text { style, .. }
            | Content::Field {
                value: Expr::Field(_),
                style,
            } => Content::Field { value, style },
            Content::Barcode {
                value: Expr::Literal(_) | Expr::Field(_),
                style,
            } if style.symbology != Symbology::Gs1128 => Content::Barcode { value, style },
            _ => {
                return Err(StudioError::Input {
                    field: "Source field".into(),
                    expected: "a text layer or barcode with a fixed value or direct field",
                });
            }
        };
        if self.selected() != Some(&selected) {
            self.editor.replace(selected)?;
        }
        Ok(())
    }
}
