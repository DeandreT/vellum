use std::collections::{BTreeMap, BTreeSet};

use ir::{Element, LayerGroups, Point, Rotation, Template};

use crate::{Axis, EditError, Editor, Mutation, find, geometry, studio::element_frame};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerOrder {
    Back,
    Front,
}

#[derive(Clone, Copy)]
pub enum LayerAlignment {
    Start,
    Center,
    End,
}

impl LayerAlignment {
    pub const CONTROLS: [(Axis, Self, &str); 6] = [
        (Axis::X, Self::Start, "Align left"),
        (Axis::X, Self::Center, "Center horizontally"),
        (Axis::X, Self::End, "Align right"),
        (Axis::Y, Self::Start, "Align top"),
        (Axis::Y, Self::Center, "Center vertically"),
        (Axis::Y, Self::End, "Align bottom"),
    ];

    fn fraction(self) -> f64 {
        match self {
            Self::Start => 0.0,
            Self::Center => 0.5,
            Self::End => 1.0,
        }
    }
}

impl Editor {
    pub(super) fn append_artwork(&mut self, layers: Vec<Element>) -> Result<(), EditError> {
        let mut occupied: BTreeSet<_> = self
            .template
            .elements
            .iter()
            .map(|element| element.id.clone())
            .collect();
        let mut selected = BTreeSet::new();
        let mut number = 1;
        let mut changes = Vec::with_capacity(layers.len() + 1);
        for mut layer in layers {
            let mut id = format!("artwork-{number}");
            while !occupied.insert(id.clone()) {
                number += 1;
                id = format!("artwork-{number}");
            }
            selected.insert(id.clone());
            layer.id = id;
            changes.push(Mutation::Insert {
                index: self.template.elements.len() + changes.len(),
                element: Box::new(layer),
            });
        }
        if selected.len() > 1 {
            let mut groups = self.template.groups.clone();
            groups.insert(available_group_name(&groups, "Artwork"), selected.clone());
            changes.push(Mutation::Groups(groups));
        }
        self.commit(changes, selected)
    }

    pub fn has_locked_selection(&self) -> bool {
        !self.selection.is_disjoint(&self.template.locked_layers)
    }

    pub fn set_selection_locked(&mut self, is_locked: bool) -> Result<(), EditError> {
        if self.selection.is_empty() {
            return Err(EditError::NoSelection);
        }
        let mut locks = self.template.locked_layers.clone();
        if is_locked {
            locks.extend(self.selection.iter().cloned());
        } else {
            locks.retain(|id| !self.selection.contains(id));
        }
        if locks == self.template.locked_layers {
            return Ok(());
        }
        self.commit(vec![Mutation::LockedLayers(locks)], self.selection.clone())
    }

    pub(super) fn require_unlocked(&self, id: &str) -> Result<(), EditError> {
        if self.template.locked_layers.contains(id) {
            return Err(EditError::LockedLayer(id.to_owned()));
        }
        Ok(())
    }

    pub(super) fn require_selection_unlocked(&self) -> Result<(), EditError> {
        if let Some(id) = self
            .selection
            .intersection(&self.template.locked_layers)
            .next()
        {
            return Err(EditError::LockedLayer(id.clone()));
        }
        Ok(())
    }

    fn selected_elements(&self) -> impl Iterator<Item = &Element> {
        self.template
            .elements
            .iter()
            .filter(|element| self.selection.contains(&element.id))
    }

    pub fn selection_frame(&self) -> Option<[f64; 4]> {
        let mut selected = self.selected_elements();
        let [mut left, mut top, width, height] = element_frame(selected.next()?).0;
        let (mut right, mut bottom) = (left + width, top + height);
        for element in selected {
            let [x, y, w, h] = element_frame(element).0;
            left = left.min(x);
            top = top.min(y);
            right = right.max(x + w);
            bottom = bottom.max(y + h);
        }
        Some([left, top, right - left, bottom - top])
    }

    pub fn selected_group(&self) -> Option<&str> {
        self.template
            .groups
            .iter()
            .find_map(|(name, members)| (members == &self.selection).then_some(name.as_str()))
    }

    pub fn choose_layer(&mut self, id: Option<&str>, extend: bool) -> Result<(), EditError> {
        let Some(id) = id else {
            self.selection.clear();
            return Ok(());
        };
        find(&self.template, id)?;
        let members = self
            .template
            .groups
            .values()
            .find(|members| members.contains(id))
            .cloned()
            .unwrap_or_else(|| BTreeSet::from([id.to_owned()]));
        if !extend {
            self.selection = members;
        } else if members.is_subset(&self.selection) {
            self.selection.retain(|id| !members.contains(id));
        } else {
            self.selection.extend(members);
        }
        Ok(())
    }

    pub fn group_selection(&mut self) -> Result<(), EditError> {
        if self.selection.len() < 2 {
            return Err(EditError::NeedsMultipleLayers);
        }
        if self
            .template
            .groups
            .values()
            .any(|group| group == &self.selection)
        {
            return Ok(());
        }
        let mut groups = without_members(&self.template.groups, &self.selection);
        groups.insert(
            available_group_name(&groups, "Group"),
            self.selection.clone(),
        );
        self.commit(vec![Mutation::Groups(groups)], self.selection.clone())
    }

    pub fn ungroup_selection(&mut self) -> Result<(), EditError> {
        let mut groups = self.template.groups.clone();
        groups.retain(|_, members| members.is_disjoint(&self.selection));
        if groups == self.template.groups {
            return Ok(());
        }
        self.commit(vec![Mutation::Groups(groups)], self.selection.clone())
    }

    pub fn rename_group(&mut self, name: &str) -> Result<(), EditError> {
        let current = self.selected_group().ok_or(EditError::NoSelection)?;
        let name = name.trim();
        if name == current {
            return Ok(());
        }
        if name.is_empty() || self.template.groups.contains_key(name) {
            return Err(EditError::GroupName);
        }
        let mut groups = self.template.groups.clone();
        groups.remove(current);
        groups.insert(name.into(), self.selection.clone());
        self.commit(vec![Mutation::Groups(groups)], self.selection.clone())
    }

    pub fn align_selection(&mut self, axis: Axis) -> Result<(), EditError> {
        self.align_layers(axis, LayerAlignment::Start)
    }

    pub fn align_layers(&mut self, axis: Axis, alignment: LayerAlignment) -> Result<(), EditError> {
        if self.selection.len() < 2 {
            return Err(EditError::NeedsMultipleLayers);
        }
        self.require_selection_unlocked()?;
        let frame = self.selection_frame().ok_or(EditError::NoSelection)?;
        let index = match axis {
            Axis::X => 0,
            Axis::Y => 1,
        };
        let fraction = alignment.fraction();
        let target = frame[index] + fraction * frame[index + 2];
        let mut changes = Vec::with_capacity(self.selection.len());
        for element in self.selected_elements() {
            let bounds = element_frame(element).0;
            let shift = target - (bounds[index] + fraction * bounds[index + 2]);
            let mut bounds = element.bounds;
            match axis {
                Axis::X => bounds.x = geometry::length(bounds.x.mm() + shift)?,
                Axis::Y => bounds.y = geometry::length(bounds.y.mm() + shift)?,
            }
            if bounds != element.bounds {
                changes.push(Mutation::Geometry {
                    id: element.id.clone(),
                    bounds,
                    vertices: None,
                });
            }
        }
        if changes.is_empty() {
            return Ok(());
        }
        self.commit(changes, self.selection.clone())
    }

    /// Rotate all selected layers clockwise about the center of their combined bounds.
    pub fn turn_selection(&mut self) -> Result<(), EditError> {
        self.require_selection_unlocked()?;
        let [x, y, width, height] = self.selection_frame().ok_or(EditError::NoSelection)?;
        let (cx, cy) = (x + width / 2.0, y + height / 2.0);
        let changes = self
            .selected_elements()
            .map(|element| {
                let origin = Point {
                    x: geometry::length(cx - (element.bounds.y.mm() - cy))?,
                    y: geometry::length(cy + (element.bounds.x.mm() - cx))?,
                };
                let rotation = match element.rotation {
                    Rotation::None => Rotation::Degree90,
                    Rotation::Degree90 => Rotation::Degree180,
                    Rotation::Degree180 => Rotation::Degree270,
                    Rotation::Degree270 => Rotation::None,
                };
                Ok(Mutation::Turn {
                    id: element.id.clone(),
                    origin,
                    rotation,
                })
            })
            .collect::<Result<_, EditError>>()?;
        self.commit(changes, self.selection.clone())
    }

    /// Duplicate the selected artwork at its exact size and position.
    pub fn duplicate_selection(&mut self) -> Result<(), EditError> {
        if self.selection.is_empty() {
            return Err(EditError::NoSelection);
        }
        let mut occupied: BTreeSet<_> = self
            .template
            .elements
            .iter()
            .map(|element| element.id.clone())
            .collect();
        let mut selected = BTreeSet::new();
        let mut copies = BTreeMap::new();
        let mut inserts = Vec::with_capacity(self.selection.len());
        for element in self.selected_elements() {
            let stem = format!("{}-copy", element.id);
            let mut id = stem.clone();
            let mut number = 2;
            while !occupied.insert(id.clone()) {
                id = format!("{stem}-{number}");
                number += 1;
            }
            let mut copy = element.clone();
            copy.name = format!(
                "{} copy",
                if copy.name.is_empty() {
                    &element.id
                } else {
                    &copy.name
                }
            );
            copy.id = id.clone();
            copies.insert(&element.id, id.clone());
            selected.insert(id);
            inserts.push(Mutation::Insert {
                index: self.template.elements.len() + inserts.len(),
                element: Box::new(copy),
            });
        }
        let mut groups = self.template.groups.clone();
        for (name, members) in &self.template.groups {
            if let Some(copied) = members
                .iter()
                .map(|id| copies.get(id).cloned())
                .collect::<Option<BTreeSet<_>>>()
            {
                let name = available_group_name(&groups, &format!("{name} copy"));
                groups.insert(name, copied);
            }
        }
        if groups != self.template.groups {
            inserts.push(Mutation::Groups(groups));
        }
        self.commit(inserts, selected)
    }

    /// Move the selection in the paint order without changing its internal order.
    pub fn stack_selection(&mut self, order: LayerOrder) -> Result<(), EditError> {
        if self.selection.is_empty() {
            return Err(EditError::NoSelection);
        }
        self.require_selection_unlocked()?;
        let ids = self
            .template
            .elements
            .iter()
            .map(|element| element.id.clone());
        let (selected, others): (Vec<_>, Vec<_>) = ids.partition(|id| self.selection.contains(id));
        let next: Vec<_> = match order {
            LayerOrder::Back => selected.into_iter().chain(others),
            LayerOrder::Front => others.into_iter().chain(selected),
        }
        .collect();
        if next
            .iter()
            .eq(self.template.elements.iter().map(|element| &element.id))
        {
            return Ok(());
        }
        self.commit(vec![Mutation::Order(next)], self.selection.clone())
    }
}

pub(super) fn without_members(groups: &LayerGroups, removed: &BTreeSet<String>) -> LayerGroups {
    groups
        .iter()
        .filter_map(|(name, members)| {
            let remaining: BTreeSet<_> = members.difference(removed).cloned().collect();
            (remaining.len() >= 2).then(|| (name.clone(), remaining))
        })
        .collect()
}

fn available_group_name(groups: &LayerGroups, prefix: &str) -> String {
    let mut name = prefix.to_owned();
    let mut number = 2;
    while groups.contains_key(&name) {
        name = format!("{prefix} {number}");
        number += 1;
    }
    name
}

pub(super) fn apply_order(template: &mut Template, order: Vec<String>) -> Vec<String> {
    let previous = template
        .elements
        .iter()
        .map(|element| element.id.clone())
        .collect();
    let indices: BTreeMap<_, _> = order
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect();
    // History stores a complete paint order for the elements in that state.
    template
        .elements
        .sort_by_key(|element| indices.get(&element.id).copied());
    previous
}
