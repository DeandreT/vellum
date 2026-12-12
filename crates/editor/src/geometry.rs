use std::collections::BTreeSet;

use ir::{Bounds, Length, Point, Rotation, Template, Unit};

use crate::EditError;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snap {
    pub grid: Option<Length>,
    /// Align to edges or centers on the stock or non-selected elements.
    pub guide_tolerance: Option<Length>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Guide {
    pub axis: Axis,
    pub coordinate: Length,
    pub element: Option<String>,
}

#[derive(Clone)]
struct Anchors {
    x: [f64; 3],
    y: [f64; 3],
}

impl Anchors {
    fn at(left: f64, top: f64, right: f64, bottom: f64) -> Self {
        Self {
            x: [left, (left + right) / 2.0, right],
            y: [top, (top + bottom) / 2.0, bottom],
        }
    }

    fn bounds(bounds: Bounds, rotation: Rotation) -> Self {
        let (x, y, w, h) = (
            bounds.x.mm(),
            bounds.y.mm(),
            bounds.width.mm(),
            bounds.height.mm(),
        );
        match rotation {
            Rotation::None => Self::at(x, y, x + w, y + h),
            Rotation::Degree90 => Self::at(x - h, y, x, y + w),
            Rotation::Degree180 => Self::at(x - w, y - h, x, y),
            Rotation::Degree270 => Self::at(x, y - w, x + h, y),
        }
    }

    fn union(&self, other: &Self) -> Self {
        Self::at(
            self.x[0].min(other.x[0]),
            self.y[0].min(other.y[0]),
            self.x[2].max(other.x[2]),
            self.y[2].max(other.y[2]),
        )
    }
}

pub(super) fn length(value: f64) -> Result<Length, EditError> {
    Ok(Length::new(value, Unit::Mm)?)
}

pub(super) fn snap_length(value: Length, grid: Length) -> Result<Length, EditError> {
    if grid <= Length::ZERO {
        return Err(EditError::InvalidSnap);
    }
    length(round_grid(value.mm(), grid.mm()))
}

fn round_grid(value: f64, grid: f64) -> f64 {
    (value / grid).round() * grid
}

pub(super) fn snap_drag(
    template: &Template,
    selected: &BTreeSet<String>,
    delta: Point,
    snap: Snap,
    layout_guides: &[Guide],
) -> Result<(Point, Vec<Guide>), EditError> {
    if [snap.grid, snap.guide_tolerance]
        .into_iter()
        .flatten()
        .any(|l| l <= Length::ZERO)
    {
        return Err(EditError::InvalidSnap);
    }
    let mut moving = None::<Anchors>;
    let (width, height) = template.stock.page_size();
    let mut targets = vec![(None, Anchors::at(0.0, 0.0, width.mm(), height.mm()))];
    let margins = template.stock.margins;
    if margins != ir::Margins::default() {
        let [x, y, w, h] = template.stock.safe_frame();
        targets.push((None, Anchors::at(x, y, x + w, y + h)));
    }
    for element in &template.elements {
        let region = Anchors::bounds(template.placed_bounds(element.bounds)?, element.rotation);
        if selected.contains(&element.id) {
            moving = Some(moving.map_or_else(|| region.clone(), |others| others.union(&region)));
        } else {
            targets.push((Some(element.id.as_str()), region));
        }
    }
    let moving = moving.ok_or(EditError::NoSelection)?;
    let mut guides = Vec::new();
    let x = snap_axis(
        moving.x,
        delta.x.mm(),
        &targets,
        snap,
        Axis::X,
        layout_guides,
        &mut guides,
    )?;
    let y = snap_axis(
        moving.y,
        delta.y.mm(),
        &targets,
        snap,
        Axis::Y,
        layout_guides,
        &mut guides,
    )?;
    Ok((
        Point {
            x: length(x)?,
            y: length(y)?,
        },
        guides,
    ))
}

fn snap_axis(
    moving: [f64; 3],
    delta: f64,
    targets: &[(Option<&str>, Anchors)],
    snap: Snap,
    axis: Axis,
    layout_guides: &[Guide],
    guides: &mut Vec<Guide>,
) -> Result<f64, EditError> {
    let mut best = None::<(f64, f64, Option<&str>)>;
    if let Some(tolerance) = snap.guide_tolerance {
        // An explicit ruler line wins over incidental stock/layer alignment.
        let mut nearest = None::<(f64, &Guide)>;
        for guide in layout_guides.iter().filter(|guide| guide.axis == axis) {
            for from in moving {
                let adjustment = guide.coordinate.mm() - (from + delta);
                if adjustment.abs() <= tolerance.mm()
                    && nearest.is_none_or(|(old, _)| adjustment.abs() < old.abs())
                {
                    nearest = Some((adjustment, guide));
                }
            }
        }
        if let Some((adjustment, guide)) = nearest {
            guides.push(guide.clone());
            return Ok(delta + adjustment);
        }
        for (element, anchors) in targets {
            let targets = if axis == Axis::X {
                anchors.x
            } else {
                anchors.y
            };
            for target in targets {
                for from in moving {
                    let adjustment = target - (from + delta);
                    if adjustment.abs() <= tolerance.mm()
                        && best.is_none_or(|entry| adjustment.abs() < entry.0.abs() - 0.000_000_5)
                    {
                        best = Some((adjustment, target, *element));
                    }
                }
            }
        }
    }
    if let Some((adjustment, target, element)) = best {
        guides.push(Guide {
            axis,
            coordinate: length(target)?,
            element: element.map(str::to_owned),
        });
        Ok(delta + adjustment)
    } else {
        Ok(snap.grid.map_or(delta, |grid| {
            round_grid(moving[0] + delta, grid.mm()) - moving[0]
        }))
    }
}
