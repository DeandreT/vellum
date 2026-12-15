use ir::{Content, Element, Length, RowColumn, RowsLayout, Unit};

use super::{Property, StudioError};

pub(super) fn properties(fields: &mut Vec<(Property, String)>, layout: &RowsLayout) {
    fields.extend([
        (Property::RepeatTable, layout.table.clone()),
        (Property::RepeatHeight, layout.row_height.mm().to_string()),
    ]);
    let predicate = layout
        .show_when
        .as_ref()
        .and_then(|value| serde_json::to_string(value).ok());
    fields.push((Property::RepeatCondition, predicate.unwrap_or_default()));
    if let Ok(columns) = serde_json::to_string(&layout.columns) {
        fields.push((Property::RepeatColumns, columns));
    }
}

pub(super) fn edit(
    element: &mut Element,
    property: Property,
    input: &str,
) -> Result<(), StudioError> {
    let invalid = |expected| StudioError::Input {
        field: property.title().into(),
        expected,
    };
    let text = input.trim();
    if property == Property::RepeatTable
        && let Content::ShapedText { value, style } = &element.content
    {
        if !text.is_empty() {
            element.content = Content::RepeatRows {
                layout: RowsLayout {
                    table: text.into(),
                    row_height: element.bounds.height,
                    grid_inset: None,
                    show_when: None,
                    columns: vec![RowColumn {
                        x: Length::ZERO,
                        width: element.bounds.width,
                        value: value.clone(),
                        style: style.clone(),
                    }],
                },
            };
        }
        return Ok(());
    }
    let Content::RepeatRows { layout } = &mut element.content else {
        return Err(invalid("a repeating rows layer"));
    };
    match property {
        Property::RepeatTable => layout.table = text.into(),
        Property::RepeatHeight => {
            let mm = text
                .parse()
                .map_err(|_| invalid("a physical length in mm"))?;
            layout.row_height = Length::new(mm, Unit::Mm)?;
        }
        Property::RepeatCondition if text.is_empty() => layout.show_when = None,
        Property::RepeatCondition => layout.show_when = Some(serde_json::from_str(text)?),
        Property::RepeatColumns => layout.columns = serde_json::from_str(text)?,
        _ => return Err(invalid("a repeating rows property")),
    }
    Ok(())
}
