use expr::Bindings;
use ir::{Bounds, Element, Length, RowsLayout, Value};

use crate::{
    Diagnostic, FormatError,
    typography::{self, Curve, MAX_OUTLINE_OPS, Outline},
};

const MAX_VISIBLE_ROWS: usize = 256;
const SLACK_MM: f64 = 0.000_000_5;

pub(crate) fn layout(
    element: &Element,
    layout: &RowsLayout,
    assets: &std::collections::BTreeMap<ir::Sha256Digest, ir::EmbeddedFont>,
    bindings: &Bindings<'_>,
    diagnostics: &mut Vec<Diagnostic>,
    charge: impl Fn(usize) -> Result<(), FormatError>,
) -> Result<Outline, FormatError> {
    let id = &element.id;
    let table = bindings
        .table(&layout.table)
        .map_err(|source| FormatError::Binding {
            element: id.clone(),
            source,
        })?;
    let pitch = layout.row_height.mm();
    let mut outline = Vec::new();
    let mut operations = 0;
    let mut kept = 0;
    let mut hidden = 0;
    let mut first_hidden = None;
    for column in &layout.columns {
        if let ir::Expr::RowField {
            column,
            column_type,
        } = &column.value
            && table.columns.get(column) != Some(column_type)
        {
            return Err(FormatError::render(
                id,
                format!("Table requires column {column:?} of type {column_type:?}."),
            ));
        }
    }
    for (index, row) in table.rows.iter().enumerate() {
        let row_number = index + 1;
        let key = match row.get(&table.key) {
            Some(Value::Text(key)) => key,
            _ => {
                return Err(FormatError::render(
                    id,
                    "repeating table must have a text key",
                ));
            }
        };
        let describe_row = || {
            let short_key: String = key.chars().take(64).collect();
            format!("source row {row_number} ({short_key:?})")
        };
        let row = bindings.in_row(row);
        if let Some(condition) = &layout.show_when {
            let visible = row.evaluate_boolean(condition).map_err(|source| {
                FormatError::render(id, format!("{} visibility: {source}", describe_row()))
            })?;
            if !visible {
                hidden += 1;
                if first_hidden.is_none() {
                    first_hidden = Some(describe_row());
                }
                continue;
            }
        }
        let y = kept as f64 * pitch;
        kept += 1;
        if y + pitch > element.bounds.height.mm() + SLACK_MM || kept > MAX_VISIBLE_ROWS {
            return Err(FormatError::render(
                id,
                format!(
                    "{} exceeds the repeating row region or its {MAX_VISIBLE_ROWS}-row limit",
                    describe_row()
                ),
            ));
        }
        for column in &layout.columns {
            let text = row.evaluate(&column.value).map_err(|source| {
                FormatError::render(id, format!("{}: {source}", describe_row()))
            })?;
            let bounds = Bounds {
                x: Length::ZERO,
                y: Length::ZERO,
                width: column.width,
                height: layout.row_height,
            };
            let mut cell = typography::layout(
                &text,
                id,
                bounds,
                &column.style,
                assets,
                diagnostics,
                &charge,
            )?;
            for glyph in &mut cell {
                operations += glyph.curves.len();
                if operations > MAX_OUTLINE_OPS {
                    return Err(FormatError::render(
                        id,
                        "repeating rows exceed the outline complexity limit",
                    ));
                }
                for curve in &mut glyph.curves {
                    curve.translate(column.x.mm(), y);
                }
            }
            outline.extend(cell);
        }
    }
    if let Some(inset) = layout.grid_inset
        && kept > 0
    {
        // Draw only populated rows. Use filled paths, as for glyph outlines,
        // so print and preview share identical borders and operation limits.
        let width = element.bounds.width.mm();
        let height = kept as f64 * pitch;
        let stroke = 0.15_f64.min(pitch).min(width);
        let mut border = |x: f64, y: f64, w: f64, h: f64| -> Result<(), FormatError> {
            operations += 5;
            if operations > MAX_OUTLINE_OPS {
                return Err(FormatError::render(
                    id,
                    "row grid exceeds outline complexity limit",
                ));
            }
            charge(5 * std::mem::size_of::<Curve>())?;
            outline.push(typography::Contour {
                linked: false,
                curves: vec![
                    Curve::Move(x, y),
                    Curve::Line(x + w, y),
                    Curve::Line(x + w, y + h),
                    Curve::Line(x, y + h),
                    Curve::Close,
                ],
            });
            Ok(())
        };
        for row in 0..=kept {
            border(0., (row as f64 * pitch).min(height - stroke), width, stroke)?;
        }
        for column in &layout.columns {
            border(
                (column.x.mm() - inset.mm()).min(width - stroke),
                0.,
                stroke,
                height,
            )?;
        }
        border(width - stroke, 0., stroke, height)?;
    }
    if let Some(first) = first_hidden {
        diagnostics.push(Diagnostic::info(
            "row_hidden",
            id,
            format!("{hidden} row(s) hidden by the visibility condition; first hidden: {first}."),
        ));
    }
    Ok(outline)
}
