use serde::{Deserialize, Serialize};

use crate::{Invalid, Length, Point, Stock};

/// A reusable grid of one label design on a sheet. Origins are top-left.
/// Pitch is the physical distance between consecutive cell origins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetPreset {
    pub width: Length,
    pub height: Length,
    pub origin: Point,
    pub rows: u16,
    pub columns: u16,
    pub row_pitch: Length,
    pub column_pitch: Length,
}

/// One-based row and column measured from the top-left of an upright sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetCell {
    pub row: u16,
    pub column: u16,
}

impl SheetPreset {
    pub fn validate(self, label: Stock) -> Result<(), Invalid> {
        let (width, height) = label.page_size();
        if self.origin.x < Length::ZERO
            || self.origin.y < Length::ZERO
            || self.row_pitch < height
            || self.column_pitch < width
            || u32::from(self.rows) * u32::from(self.columns) > 4096
        {
            return Err(Invalid::Sheet);
        }
        let last = self.cell_origin(SheetCell {
            row: self.rows,
            column: self.columns,
        })?;
        if last.x.advance(width, 1).map_err(|_| Invalid::Sheet)? > self.width
            || last.y.advance(height, 1).map_err(|_| Invalid::Sheet)? > self.height
        {
            return Err(Invalid::Sheet);
        }
        Ok(())
    }

    pub fn cell_origin(self, cell: SheetCell) -> Result<Point, Invalid> {
        if !(1..=self.rows).contains(&cell.row) || !(1..=self.columns).contains(&cell.column) {
            return Err(Invalid::Sheet);
        }
        let x = self.origin.x.advance(self.column_pitch, cell.column - 1);
        let y = self.origin.y.advance(self.row_pitch, cell.row - 1);
        Ok(Point {
            x: x.map_err(|_| Invalid::Sheet)?,
            y: y.map_err(|_| Invalid::Sheet)?,
        })
    }
}
