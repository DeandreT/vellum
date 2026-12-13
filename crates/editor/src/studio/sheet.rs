use formats::SheetSelection;
use ir::{Length, Point, Record, SheetCell, SheetPreset, Template, Unit};

use super::{Artifact, Studio, StudioError};

#[derive(Clone, Copy)]
pub enum SheetProperty {
    Width,
    Height,
    Left,
    Top,
    Columns,
    Rows,
    ColumnPitch,
    RowPitch,
}

impl SheetProperty {
    pub const ALL: [Self; 8] = [
        Self::Width,
        Self::Height,
        Self::Left,
        Self::Top,
        Self::Columns,
        Self::Rows,
        Self::ColumnPitch,
        Self::RowPitch,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Width => "Sheet width (mm)",
            Self::Height => "Sheet height (mm)",
            Self::Left => "Left origin (mm)",
            Self::Top => "Top origin (mm)",
            Self::Columns => "Columns",
            Self::Rows => "Rows",
            Self::ColumnPitch => "Column pitch (mm)",
            Self::RowPitch => "Row pitch (mm)",
        }
    }

    pub fn text(self, sheet: SheetPreset) -> String {
        let length = match self {
            Self::Width => sheet.width,
            Self::Height => sheet.height,
            Self::Left => sheet.origin.x,
            Self::Top => sheet.origin.y,
            Self::Columns => return sheet.columns.to_string(),
            Self::Rows => return sheet.rows.to_string(),
            Self::ColumnPitch => sheet.column_pitch,
            Self::RowPitch => sheet.row_pitch,
        };
        length.mm().to_string()
    }
}

pub fn parse_selection(start: &str, used: &str) -> Result<SheetSelection, StudioError> {
    fn parse_cell(input: &str, field: &str) -> Result<SheetCell, StudioError> {
        let invalid = || StudioError::Input {
            field: field.into(),
            expected: "one-based row,column coordinates such as 2,1",
        };
        let (row, column) = input.split_once(',').ok_or_else(invalid)?;
        Ok(SheetCell {
            row: row.trim().parse().map_err(|_| invalid())?,
            column: column.trim().parse().map_err(|_| invalid())?,
        })
    }
    let first_cell = (!start.trim().is_empty())
        .then(|| parse_cell(start, "Start cell"))
        .transpose()?;
    let used_cells = used
        .split([';', '\n'])
        .filter(|item| !item.trim().is_empty())
        .map(|item| parse_cell(item, "Used cells"))
        .collect::<Result<_, _>>()?;
    Ok(SheetSelection {
        first_cell,
        used_cells,
    })
}

impl Studio {
    pub fn sheet_form(&self) -> Result<SheetPreset, StudioError> {
        let template = self.editor.template();
        if let Some(sheet) = template.sheet {
            return Ok(sheet);
        }
        let (width, height) = template.stock.page_size();
        Ok(SheetPreset {
            width: width.max(Length::new(210.0, Unit::Mm)?),
            height: height.max(Length::new(297.0, Unit::Mm)?),
            origin: Point::default(),
            rows: 1,
            columns: 1,
            row_pitch: height,
            column_pitch: width,
        })
    }

    pub fn configure_sheet(
        &mut self,
        field: impl Fn(SheetProperty) -> String,
    ) -> Result<(), StudioError> {
        use SheetProperty::*;
        let length = |property: SheetProperty| {
            let value = field(property)
                .trim()
                .parse::<f64>()
                .map_err(|_| StudioError::Input {
                    field: property.title().into(),
                    expected: "a physical length in mm",
                })?;
            Ok::<_, StudioError>(Length::new(value, Unit::Mm)?)
        };
        let count = |property: SheetProperty| {
            field(property)
                .trim()
                .parse::<u16>()
                .map_err(|_| StudioError::Input {
                    field: property.title().into(),
                    expected: "a whole number",
                })
        };
        let preset = SheetPreset {
            width: length(Width)?,
            height: length(Height)?,
            origin: Point {
                x: length(Left)?,
                y: length(Top)?,
            },
            columns: count(Columns)?,
            rows: count(Rows)?,
            column_pitch: length(ColumnPitch)?,
            row_pitch: length(RowPitch)?,
        };
        Ok(self.editor.set_sheet_preset(Some(preset))?)
    }
}

pub fn sheet_artifact(
    template: &Template,
    records: &[u8],
    selection: &SheetSelection,
) -> Result<Artifact, StudioError> {
    let records = parse_records("Sheet records", records)?;
    Ok(formats::compile_sheet_pdf(template, &records, selection)?.into())
}

pub(super) fn parse_records(field: &str, bytes: &[u8]) -> Result<Vec<Record>, StudioError> {
    if bytes.len() > 4 * 1024 * 1024 {
        return Err(StudioError::Input {
            field: field.into(),
            expected: "a JSON file of at most 4 MiB; split it into smaller batches",
        });
    }
    Ok(serde_json::from_slice(bytes)?)
}
