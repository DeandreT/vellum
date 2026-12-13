use ir::{Element, Length, Margins, Orientation, Point, Stock, StockFeed, StockProfile, Unit};

use super::{Studio, StudioError, element_frame};

#[derive(Clone, Copy)]
pub enum StockField {
    Width,
    Height,
    Gap,
    Left,
    Top,
    Right,
    Bottom,
    OriginX,
    OriginY,
    OffsetX,
    OffsetY,
}

impl StockField {
    pub const ALL: [Self; 11] = [
        Self::Width,
        Self::Height,
        Self::Gap,
        Self::Left,
        Self::Top,
        Self::Right,
        Self::Bottom,
        Self::OriginX,
        Self::OriginY,
        Self::OffsetX,
        Self::OffsetY,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Width => "Stock width (mm)",
            Self::Height => "Stock height (mm)",
            Self::Gap => "Gap (mm)",
            Self::Left => "Safe left (mm)",
            Self::Top => "Safe top (mm)",
            Self::Right => "Safe right (mm)",
            Self::Bottom => "Safe bottom (mm)",
            Self::OriginX => "Origin X (mm)",
            Self::OriginY => "Origin Y (mm)",
            Self::OffsetX => "Offset X (mm)",
            Self::OffsetY => "Offset Y (mm)",
        }
    }

    pub fn text(self, stock: Stock, profile: StockProfile) -> String {
        match self {
            Self::Width => stock.width,
            Self::Height => stock.height,
            Self::Gap => stock.gap,
            Self::Left => stock.margins.left,
            Self::Top => stock.margins.top,
            Self::Right => stock.margins.right,
            Self::Bottom => stock.margins.bottom,
            Self::OriginX => profile.origin.x,
            Self::OriginY => profile.origin.y,
            Self::OffsetX => profile.offset.x,
            Self::OffsetY => profile.offset.y,
        }
        .mm()
        .to_string()
    }
}

pub const STOCK_FEEDS: [(StockFeed, &str); 5] = [
    (StockFeed::Unspecified, "Unspecified"),
    (StockFeed::GapRoll, "Gap roll"),
    (StockFeed::ContinuousRoll, "Continuous roll"),
    (StockFeed::BlackMarkRoll, "Black-mark roll"),
    (StockFeed::Fanfold, "Fanfold"),
];

pub const STOCK_ORIENTATIONS: [(Orientation, &str); 2] = [
    (Orientation::Portrait, "Portrait"),
    (Orientation::Landscape, "Landscape"),
];

impl Studio {
    pub fn configure_stock(
        &mut self,
        orientation: Orientation,
        mut profile: StockProfile,
        field: impl Fn(StockField) -> String,
    ) -> Result<(), StudioError> {
        use StockField::*;
        let length = |field_type: StockField| {
            let raw = field(field_type);
            let value = raw.trim().parse::<f64>().map_err(|_| StudioError::Input {
                field: field_type.title().into(),
                expected: "a physical length in mm",
            })?;
            Ok::<_, StudioError>(Length::new(value, Unit::Mm)?)
        };
        let stock = Stock {
            width: length(Width)?,
            height: length(Height)?,
            orientation,
            gap: length(Gap)?,
            margins: Margins {
                left: length(Left)?,
                top: length(Top)?,
                right: length(Right)?,
                bottom: length(Bottom)?,
            },
        };
        profile.origin = Point {
            x: length(OriginX)?,
            y: length(OriginY)?,
        };
        profile.offset = Point {
            x: length(OffsetX)?,
            y: length(OffsetY)?,
        };
        Ok(self.editor.set_stock(stock, profile)?)
    }

    pub fn safe_stock_frame(&self) -> Option<[f64; 4]> {
        let stock = self.editor.template().stock;
        (stock.margins != Margins::default()).then(|| stock.safe_frame())
    }

    pub fn placed_selection_frame(&self) -> Option<[f64; 4]> {
        let [x, y, w, h] = self.editor.selection_frame()?;
        let bounds = self.selected()?.bounds;
        let placed = self.editor.template().placed_bounds(bounds).ok()?;
        Some([
            x + (placed.x.mm() - bounds.x.mm()),
            y + (placed.y.mm() - bounds.y.mm()),
            w,
            h,
        ])
    }

    pub fn placed_element_frame(&self, element: &Element) -> Option<([f64; 4], [f64; 2])> {
        let physical = self.editor.template().placed_bounds(element.bounds).ok()?;
        let ([x, y, w, h], [right, bottom]) = element_frame(element);
        let dx = physical.x.mm() - element.bounds.x.mm();
        let dy = physical.y.mm() - element.bounds.y.mm();
        Some(([x + dx, y + dy, w, h], [right + dx, bottom + dy]))
    }
}
