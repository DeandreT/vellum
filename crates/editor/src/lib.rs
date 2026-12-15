//! Headless editor shared by the DOM/SVG and native desktop shells.

mod geometry;
mod layers;
mod presentation;
mod search;
pub mod studio;

use std::collections::{BTreeSet, VecDeque};

use expr::{BindingError, Bindings};
use formats::{CompileOptions, Compiled, Diagnostic, FormatError, Imported, OutputFormat};
use ir::{
    Bounds, Content, Element, EmbeddedFont, Invalid, LayerGroups, Length, Point, Record, Rotation,
    Sha256Digest, SheetPreset, Stock, StockProfile, Template, Value, Variable,
};
use thiserror::Error;

pub use geometry::{Axis, Guide, Snap};
pub use layers::{LayerAlignment, LayerOrder};
pub use presentation::PresentationEdit;
pub use search::{SearchHit, SearchTarget};

const HISTORY_LIMIT: usize = 64;

#[derive(Debug, Error)]
pub enum EditError {
    #[error("unknown element {0}")]
    Unknown(String),
    #[error("unknown variable {0}")]
    UnknownVariable(String),
    #[error("variable {0} already exists")]
    DuplicateVariable(String),
    #[error("select at least one element to edit")]
    NoSelection,
    #[error("select at least two layers")]
    NeedsMultipleLayers,
    #[error("group name must be nonempty and unique")]
    GroupName,
    #[error("layer {0} is locked; unlock it to edit it")]
    LockedLayer(String),
    #[error("snap grid and tolerance must be positive")]
    InvalidSnap,
    #[error(transparent)]
    Invalid(#[from] Invalid),
    #[error(transparent)]
    Binding(#[from] BindingError),
    #[error(transparent)]
    Format(#[from] FormatError),
}

/// History contains reversible commands. Geometry-only edits do not retain image buffers.
pub struct Editor {
    template: Template,
    // Draft-local canvas overlays, never part of a revision or a print job.
    layout_guides: Vec<Guide>,
    selection: BTreeSet<String>,
    preview: Record,
    local_sources: Option<studio::btw::Session>,
    diagnostics: Vec<Diagnostic>,
    undo: VecDeque<History>,
    redo: Vec<History>,
}

struct History {
    forward: Vec<Mutation>,
    inverse: Vec<Mutation>,
    selection_before: BTreeSet<String>,
    selection_after: BTreeSet<String>,
}

#[derive(Clone)]
enum Mutation {
    Insert {
        index: usize,
        element: Box<Element>,
    },
    Remove(String),
    Replace(Box<Element>),
    Sheet(Option<SheetPreset>),
    SchemaVersion(u16),
    Presentation(Option<ir::OperatorForm>),
    Order(Vec<String>),
    Groups(LayerGroups),
    LockedLayers(BTreeSet<String>),
    Turn {
        id: String,
        origin: Point,
        rotation: Rotation,
    },
    Stock {
        stock: Stock,
        profile: Option<StockProfile>,
    },
    Font {
        digest: Sha256Digest,
        asset: Option<EmbeddedFont>,
    },
    Variable {
        name: String,
        definition: Option<Variable>,
        preview_value: Option<Value>,
    },
    VariableDefault {
        name: String,
        value: Option<Value>,
    },
    PreviewValue {
        name: String,
        value: Option<Value>,
    },
    Geometry {
        id: String,
        bounds: Bounds,
        vertices: Option<Box<Content>>,
    },
}

impl Mutation {
    fn retain_after_preview_load(&mut self) -> bool {
        match self {
            Self::PreviewValue { .. } => false,
            Self::Variable { preview_value, .. } => {
                *preview_value = None;
                true
            }
            _ => true,
        }
    }
}

impl Editor {
    pub fn new(template: Template) -> Result<Self, EditError> {
        template.validate()?;
        Ok(Self {
            template,
            layout_guides: Vec::new(),
            selection: BTreeSet::new(),
            preview: Record::new(),
            local_sources: None,
            diagnostics: Vec::new(),
            undo: VecDeque::new(),
            redo: Vec::new(),
        })
    }

    pub fn from_import(imported: Imported) -> Result<Self, EditError> {
        imported.require_resolved()?;
        let mut editor = Self::new(imported.template)?;
        editor.diagnostics = imported.diagnostics;
        Ok(editor)
    }

    pub fn template(&self) -> &Template {
        &self.template
    }
    pub fn selection(&self) -> &BTreeSet<String> {
        &self.selection
    }
    pub fn preview_record(&self) -> &Record {
        &self.preview
    }
    pub fn import_diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn select<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) -> Result<(), EditError> {
        let mut selection = BTreeSet::new();
        for id in ids {
            find(&self.template, id)?;
            selection.insert(id.to_owned());
        }
        self.selection = selection;
        Ok(())
    }

    pub fn set_preview_record(&mut self, record: Record) -> Result<(), EditError> {
        self.invalidate_sources();
        Bindings::new(&self.template.variables, &record)?;
        self.preview = record;
        // Previous preview edits refer to the replaced snapshot. Preserve
        // document history without letting undo mix rows from the two inputs.
        for entry in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            entry
                .forward
                .retain_mut(Mutation::retain_after_preview_load);
            entry
                .inverse
                .retain_mut(Mutation::retain_after_preview_load);
        }
        self.undo.retain(|entry| !entry.forward.is_empty());
        self.redo.retain(|entry| !entry.forward.is_empty());
        Ok(())
    }

    pub fn set_variable_default(
        &mut self,
        name: &str,
        value: Option<Value>,
    ) -> Result<(), EditError> {
        let variable = self
            .template
            .variables
            .get(name)
            .ok_or_else(|| EditError::UnknownVariable(name.into()))?;
        let mut changes = Vec::with_capacity(2);
        if variable.default != value {
            changes.push(Mutation::VariableDefault {
                name: name.into(),
                value,
            });
        }
        if self.preview.contains_key(name) {
            changes.push(Mutation::PreviewValue {
                name: name.into(),
                value: None,
            });
        }
        if changes.is_empty() {
            return Ok(());
        }
        self.commit(changes, self.selection.clone())
    }

    pub fn add_variable(&mut self, name: &str, definition: Variable) -> Result<(), EditError> {
        if self.template.variables.contains_key(name) {
            return Err(EditError::DuplicateVariable(name.into()));
        }
        self.commit(
            vec![Mutation::Variable {
                name: name.into(),
                definition: Some(definition),
                preview_value: None,
            }],
            self.selection.clone(),
        )
    }

    fn edit_preview_value(&mut self, name: &str, value: Option<Value>) -> Result<(), EditError> {
        if self.preview.get(name) == value.as_ref() {
            return Ok(());
        }
        self.commit(
            vec![Mutation::PreviewValue {
                name: name.into(),
                value,
            }],
            self.selection.clone(),
        )
    }

    pub fn preview_value(&self, id: &str) -> Result<Option<String>, EditError> {
        let element = &self.template.elements[find(&self.template, id)?];
        let bindings = Bindings::new(&self.template.variables, &self.preview)?;
        if let Some(condition) = &element.show_when
            && !bindings.evaluate_boolean(condition)?
        {
            return Ok(None);
        }
        if let Some(expression) = element.content.expression() {
            Ok(Some(bindings.evaluate(expression)?))
        } else if let Content::Text { text, .. } = &element.content {
            Ok(Some(text.clone()))
        } else if let Content::RichText { spans, .. } = &element.content {
            Ok(Some(spans.iter().map(|span| span.text.as_str()).collect()))
        } else {
            Ok(None)
        }
    }

    pub fn compile_preview(
        &self,
        format: OutputFormat,
        options: CompileOptions,
    ) -> Result<Compiled, EditError> {
        Ok(formats::compile(
            &self.template,
            &self.preview,
            format,
            options,
        )?)
    }

    pub fn insert(&mut self, element: Element) -> Result<(), EditError> {
        let selection = BTreeSet::from([element.id.clone()]);
        self.commit(
            vec![Mutation::Insert {
                index: self.template.elements.len(),
                element: Box::new(element),
            }],
            selection,
        )
    }

    pub fn replace(&mut self, element: Element) -> Result<(), EditError> {
        self.replace_with_fonts(element, &[])
    }

    fn replace_with_fonts(
        &mut self,
        element: Element,
        fonts: &[EmbeddedFont],
    ) -> Result<(), EditError> {
        self.require_unlocked(&element.id)?;
        let required = match element.content {
            Content::RichText { .. } => ir::RICH_TEXT_SCHEMA_VERSION,
            Content::RepeatRows { .. } => ir::REPEATING_ROWS_SCHEMA_VERSION,
            _ => ir::SCHEMA_VERSION,
        };
        let mut changes = vec![Mutation::Replace(Box::new(element))];
        changes.extend(
            fonts
                .iter()
                .filter(|font| !self.template.fonts.contains_key(font.digest()))
                .map(|font| Mutation::Font {
                    digest: font.digest().clone(),
                    asset: Some(font.clone()),
                }),
        );
        if self.template.schema_version < required {
            changes.push(Mutation::SchemaVersion(required));
        }
        self.commit(changes, self.selection.clone())
    }

    pub fn set_stock(&mut self, stock: Stock, profile: StockProfile) -> Result<(), EditError> {
        let profile = (profile != StockProfile::default()).then_some(profile);
        if self.template.stock == stock && self.template.stock_profile == profile {
            return Ok(());
        }
        self.commit(
            vec![Mutation::Stock { stock, profile }],
            self.selection.clone(),
        )
    }

    pub fn set_sheet_preset(&mut self, preset: Option<SheetPreset>) -> Result<(), EditError> {
        if self.template.sheet == preset {
            return Ok(());
        }
        self.commit(vec![Mutation::Sheet(preset)], self.selection.clone())
    }

    pub fn delete_selection(&mut self) -> Result<(), EditError> {
        if self.selection.is_empty() {
            return Err(EditError::NoSelection);
        }
        self.require_selection_unlocked()?;
        let mut changes: Vec<_> = self
            .selection
            .iter()
            .cloned()
            .map(Mutation::Remove)
            .collect();
        let groups = layers::without_members(&self.template.groups, &self.selection);
        if groups != self.template.groups {
            changes.push(Mutation::Groups(groups));
        }
        self.commit(changes, BTreeSet::new())
    }

    pub fn layout_guides(&self) -> &[Guide] {
        &self.layout_guides
    }

    pub fn clear_guides(&mut self) {
        self.layout_guides.clear();
    }

    /// Compute guides without changing the document. A shell can transiently
    /// paint this delta during a drag, then commit the gesture once.
    pub fn drag_preview(&self, delta: Point, snap: Snap) -> Result<(Point, Vec<Guide>), EditError> {
        self.require_selection_unlocked()?;
        geometry::snap_drag(
            &self.template,
            &self.selection,
            delta,
            snap,
            &self.layout_guides,
        )
    }

    pub fn drag(&mut self, delta: Point, snap: Snap) -> Result<Vec<Guide>, EditError> {
        let (delta, guides) = self.drag_preview(delta, snap)?;
        self.nudge(delta)?;
        Ok(guides)
    }

    /// Physical delta along the page axes, independent of the object's rotation.
    pub fn nudge(&mut self, delta: Point) -> Result<(), EditError> {
        if self.selection.is_empty() {
            return Err(EditError::NoSelection);
        }
        if delta == Point::default() {
            return Ok(());
        }
        self.require_selection_unlocked()?;
        let changes = self
            .template
            .elements
            .iter()
            .filter(|el| self.selection.contains(&el.id))
            .map(|element| {
                let mut bounds = element.bounds;
                bounds.x = geometry::length(bounds.x.mm() + delta.x.mm())?;
                bounds.y = geometry::length(bounds.y.mm() + delta.y.mm())?;
                Ok(Mutation::Geometry {
                    id: element.id.clone(),
                    bounds,
                    vertices: None,
                })
            })
            .collect::<Result<_, EditError>>()?;
        self.commit(changes, self.selection.clone())
    }

    /// Resizes local width and height. With `grid`, snap the local extents to its interval.
    pub fn resize(
        &mut self,
        id: &str,
        mut bounds: Bounds,
        grid: Option<Length>,
    ) -> Result<(), EditError> {
        self.require_unlocked(id)?;
        let el = &self.template.elements[find(&self.template, id)?];
        if let Some(grid) = grid {
            bounds.width = geometry::snap_length(bounds.width, grid)?;
            bounds.height = geometry::snap_length(bounds.height, grid)?;
        }
        if bounds == el.bounds {
            return Ok(());
        }
        let vertices = match &el.content {
            old @ (Content::Line { .. } | Content::Vector { .. }) => {
                let mut content = old.clone();
                content.translate_vertices(
                    bounds.width.mm() / el.bounds.width.mm(),
                    bounds.height.mm() / el.bounds.height.mm(),
                )?;
                Some(Box::new(content))
            }
            _ => None,
        };
        self.commit(
            vec![Mutation::Geometry {
                id: id.to_owned(),
                bounds,
                vertices,
            }],
            self.selection.clone(),
        )
    }

    pub fn search(&self, query: &str) -> Vec<SearchHit> {
        search::find_hits(&self.template, &self.preview, query)
    }

    // Never let undo resurrect a row tied to an earlier design or mapping.
    fn invalidate_sources(&mut self) {
        if self.local_sources.take().is_some() {
            self.preview.clear();
        }
    }

    pub fn undo(&mut self) -> Result<bool, EditError> {
        let Some(entry) = self.undo.back() else {
            return Ok(false);
        };
        let forward = try_apply(&mut self.template, &mut self.preview, &entry.inverse, false)?;
        self.invalidate_sources();
        if let Some(mut entry) = self.undo.pop_back() {
            self.selection = entry.selection_before.clone();
            entry.forward = forward;
            self.redo.push(entry);
        }
        Ok(true)
    }

    pub fn redo(&mut self) -> Result<bool, EditError> {
        let Some(entry) = self.redo.last() else {
            return Ok(false);
        };
        let inverse = try_apply(&mut self.template, &mut self.preview, &entry.forward, false)?;
        self.invalidate_sources();
        if let Some(mut entry) = self.redo.pop() {
            self.selection = entry.selection_after.clone();
            entry.inverse = inverse;
            self.undo.push_back(entry);
        }
        Ok(true)
    }

    fn commit(
        &mut self,
        forward: Vec<Mutation>,
        selection_after: BTreeSet<String>,
    ) -> Result<(), EditError> {
        // History restores editable states, including labels that cannot be packaged.
        let require_package = forward
            .iter()
            .any(|m| matches!(m, Mutation::Presentation(Some(_))));
        self.invalidate_sources();
        let inverse = try_apply(
            &mut self.template,
            &mut self.preview,
            &forward,
            require_package,
        )?;
        let selection_before = std::mem::replace(&mut self.selection, selection_after.clone());
        self.undo.push_back(History {
            forward,
            inverse,
            selection_before,
            selection_after,
        });
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.pop_front();
        }
        self.redo.clear();
        Ok(())
    }
}

fn try_apply(
    template: &mut Template,
    preview: &mut Record,
    mutations: &[Mutation],
    require_package: bool,
) -> Result<Vec<Mutation>, EditError> {
    let mut inverses = Vec::with_capacity(mutations.len());
    let result = (|| {
        for mutation in mutations {
            inverses.push(apply(template, preview, mutation.clone())?);
        }
        template.validate()?;
        if require_package {
            ir::RevisionPackage::new(template)?;
        }
        Ok::<(), EditError>(())
    })();
    inverses.reverse();
    if let Err(error) = result {
        // Each inverse restores a previously valid intermediate edit. No history is
        // published until the whole gesture validates.
        for inverse in inverses {
            apply(template, preview, inverse)?;
        }
        return Err(error);
    }
    Ok(inverses)
}

fn apply(
    template: &mut Template,
    preview: &mut Record,
    mutation: Mutation,
) -> Result<Mutation, EditError> {
    Ok(match mutation {
        Mutation::Insert { index, element } => {
            if template
                .elements
                .iter()
                .any(|existing| existing.id == element.id)
            {
                return Err(Invalid::ElementId(element.id).into());
            }
            let id = element.id.clone();
            template.elements.insert(index, *element);
            Mutation::Remove(id)
        }
        Mutation::Remove(id) => {
            let index = find(template, &id)?;
            let element = template.elements.remove(index);
            Mutation::Insert {
                index,
                element: Box::new(element),
            }
        }
        Mutation::Replace(element) => {
            let index = find(template, &element.id)?;
            let previous = std::mem::replace(&mut template.elements[index], *element);
            Mutation::Replace(Box::new(previous))
        }
        Mutation::Sheet(preset) => Mutation::Sheet(std::mem::replace(&mut template.sheet, preset)),
        Mutation::SchemaVersion(version) => {
            Mutation::SchemaVersion(std::mem::replace(&mut template.schema_version, version))
        }
        Mutation::Presentation(form) => {
            Mutation::Presentation(std::mem::replace(&mut template.operator_form, form))
        }
        Mutation::Order(order) => Mutation::Order(layers::apply_order(template, order)),
        Mutation::Groups(groups) => {
            Mutation::Groups(std::mem::replace(&mut template.groups, groups))
        }
        Mutation::LockedLayers(locks) => {
            Mutation::LockedLayers(std::mem::replace(&mut template.locked_layers, locks))
        }
        Mutation::Turn {
            id,
            origin,
            rotation,
        } => {
            let index = find(template, &id)?;
            let element = &mut template.elements[index];
            let previous = Point {
                x: std::mem::replace(&mut element.bounds.x, origin.x),
                y: std::mem::replace(&mut element.bounds.y, origin.y),
            };
            Mutation::Turn {
                id,
                origin: previous,
                rotation: std::mem::replace(&mut element.rotation, rotation),
            }
        }
        Mutation::Stock { stock, profile } => Mutation::Stock {
            stock: std::mem::replace(&mut template.stock, stock),
            profile: std::mem::replace(&mut template.stock_profile, profile),
        },
        Mutation::Font { digest, asset } => {
            let previous = match asset {
                Some(asset) => template.fonts.insert(digest.clone(), asset),
                None => template.fonts.remove(&digest),
            };
            Mutation::Font {
                digest,
                asset: previous,
            }
        }
        Mutation::Variable {
            name,
            definition,
            preview_value,
        } => {
            let previous = if let Some(definition) = definition {
                template.variables.insert(name.clone(), definition)
            } else {
                template.variables.remove(&name)
            };
            let previous_value = if let Some(value) = preview_value {
                preview.insert(name.clone(), value)
            } else {
                preview.remove(&name)
            };
            Mutation::Variable {
                name,
                definition: previous,
                preview_value: previous_value,
            }
        }
        Mutation::VariableDefault { name, value } => {
            let variable = template
                .variables
                .get_mut(&name)
                .ok_or_else(|| EditError::UnknownVariable(name.clone()))?;
            Mutation::VariableDefault {
                name,
                value: std::mem::replace(&mut variable.default, value),
            }
        }
        Mutation::PreviewValue { name, value } => {
            let previous = if let Some(value) = value {
                preview.insert(name.clone(), value)
            } else {
                preview.remove(&name)
            };
            Mutation::PreviewValue {
                name,
                value: previous,
            }
        }
        Mutation::Geometry {
            id,
            bounds,
            vertices,
        } => {
            let index = find(template, &id)?;
            let el = &mut template.elements[index];
            let bounds = std::mem::replace(&mut el.bounds, bounds);
            let vertices =
                vertices.map(|content| Box::new(std::mem::replace(&mut el.content, *content)));
            Mutation::Geometry {
                id,
                bounds,
                vertices,
            }
        }
    })
}

fn find(template: &Template, id: &str) -> Result<usize, EditError> {
    template
        .elements
        .iter()
        .position(|el| el.id == id)
        .ok_or_else(|| EditError::Unknown(id.to_owned()))
}
