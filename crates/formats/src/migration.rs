use std::collections::{BTreeMap, BTreeSet};

use ir::{Content, Expr, Stock};
use serde::{Deserialize, Serialize};

use crate::{Diagnostic, FormatError, Imported, Severity};

pub(crate) const EXTERNAL_MERGE: &str = "migration_external_merge";
pub(crate) const REQUIRED_SYMBOL: &str = "migration_required_symbol";
pub(crate) const COUNTER_STATE: &str = "migration_counter_state";
pub(crate) const REQUIRED_ARTWORK: &str = "migration_required_artwork";
pub(crate) const REQUIRED_FONT: &str = "migration_required_font";

/// Exact source families mapped to an available Vellum text style.
pub type FontMap = BTreeMap<String, FontTarget>;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontTarget {
    Monospace,
}

/// Change stock only when the imported, normalized stock matches `from`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StockMapping {
    pub from: Stock,
    pub to: Stock,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationOrigin {
    Editable,
    RenderedCapture,
}

#[derive(Serialize)]
pub struct MigrationReport<'a> {
    origin: MigrationOrigin,
    blocked: bool,
    objects: Vec<MigratedObject<'a>>,
    diagnostics: &'a [Diagnostic],
}

#[derive(Serialize)]
struct MigratedObject<'a> {
    id: &'a str,
    name: &'a str,
    treatment: ObjectTreatment,
    fields: BTreeSet<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ObjectTreatment {
    Editable,
    Reconstructed,
    PlacedArtwork,
}

impl Imported {
    /// Keep inspect useful for partial conversions without allowing an unsafe draft to be saved.
    pub fn require_resolved(&self) -> Result<(), FormatError> {
        if let Some(diagnostic) = self.diagnostics.iter().find(|item| {
            matches!(
                item.code.as_str(),
                EXTERNAL_MERGE | REQUIRED_SYMBOL | COUNTER_STATE | REQUIRED_ARTWORK | REQUIRED_FONT
            )
        }) {
            return Err(FormatError::Migration {
                location: diagnostic.location.clone(),
                message: diagnostic.message.clone(),
            });
        }
        Ok(())
    }

    pub fn require_conversion(&self, strict: bool) -> Result<(), FormatError> {
        self.require_resolved()?;
        if strict
            && self
                .diagnostics
                .iter()
                .any(|item| item.severity == Severity::Unsupported)
        {
            return Err(FormatError::StrictImport);
        }
        Ok(())
    }

    /// Preserve object coordinates and the rest of the revision when changing stock.
    pub fn map_stock(mut self, mapping: &StockMapping) -> Result<Self, FormatError> {
        let stock = self.template.stock;
        if stock != mapping.from {
            return Err(FormatError::Migration {
                location: "stock map".into(),
                message: "Source stock does not match the map's `from` stock; use the normalized stock from inspect.".into(),
            });
        }
        self.template.stock = mapping.to;
        self.template.validate()?;
        let (width, height) = mapping.to.page_size();
        if let Some(element) = self
            .template
            .elements
            .iter()
            .find(|element| crate::scene::paint_crosses_page(element, width.mm(), height.mm()))
        {
            let location = if element.name.is_empty() {
                &element.id
            } else {
                &element.name
            };
            return Err(FormatError::Migration {
                location: location.clone(),
                message: "The object would cross the replacement stock edge without repositioning."
                    .into(),
            });
        }
        let (old_width, old_height) = stock.page_size();
        self.diagnostics.push(Diagnostic::warning(
            "migration_stock_mapped",
            "stock",
            format!(
                "Mapped {} × {} mm stock to {} × {} mm without moving or scaling objects.",
                old_width.mm(),
                old_height.mm(),
                width.mm(),
                height.mm(),
            ),
        ));
        Ok(self)
    }

    /// Map source field names to local typed record keys. Never opens a source data connection.
    pub fn map_fields(mut self, names: &BTreeMap<String, String>) -> Result<Self, FormatError> {
        for source in names.keys() {
            if !self.template.variables.contains_key(source) {
                return Err(mapping_error(format!("unknown source field {source:?}")));
            }
        }
        let mut targets = BTreeSet::new();
        for source in self.template.variables.keys() {
            let target = names.get(source).unwrap_or(source);
            if !targets.insert(target) {
                return Err(mapping_error(format!(
                    "more than one field would use name {target:?}"
                )));
            }
        }

        let external = self
            .diagnostics
            .iter()
            .any(|item| item.code == EXTERNAL_MERGE);
        let required = self
            .template
            .elements
            .iter()
            .flat_map(|element| fields(&element.content))
            .collect::<BTreeSet<_>>();
        for (source, mut variable) in std::mem::take(&mut self.template.variables) {
            if external && required.contains(&source) {
                variable.default = None;
            }
            let target = names.get(&source).cloned().unwrap_or(source);
            self.template.variables.insert(target, variable);
        }
        if let Some(form) = &mut self.template.operator_form {
            for field in &mut form.fields {
                if let Some(target) = names.get(&field.variable) {
                    field.variable.clone_from(target);
                }
            }
        }
        for element in &mut self.template.elements {
            if let Content::Field { value, .. }
            | Content::ShapedText { value, .. }
            | Content::Barcode { value, .. } = &mut element.content
            {
                rename_fields(value, names);
            }
        }
        if external
            && !required.is_empty()
            && required.iter().all(|name| names.contains_key(name))
            && !self
                .diagnostics
                .iter()
                .any(|item| item.severity == Severity::Unsupported && item.code != EXTERNAL_MERGE)
        {
            for item in &mut self.diagnostics {
                if item.code == EXTERNAL_MERGE {
                    *item = Diagnostic::warning(
                        "migration_local_fields",
                        &item.location,
                        "Source merge replaced by explicitly mapped record fields; supply values for each record.",
                    );
                }
            }
        }
        self.template.validate()?;
        Ok(self)
    }

    pub fn migration_report(&self, origin: MigrationOrigin, strict: bool) -> MigrationReport<'_> {
        MigrationReport {
            origin,
            blocked: self.require_conversion(strict).is_err(),
            objects: self
                .template
                .elements
                .iter()
                .map(|element| MigratedObject {
                    id: &element.id,
                    name: &element.name,
                    treatment: match (&element.content, origin) {
                        (Content::Raster { .. }, _)
                        | (Content::Vector { .. }, MigrationOrigin::RenderedCapture) => {
                            ObjectTreatment::PlacedArtwork
                        }
                        (_, MigrationOrigin::RenderedCapture) => ObjectTreatment::Reconstructed,
                        (_, MigrationOrigin::Editable) => ObjectTreatment::Editable,
                    },
                    fields: fields(&element.content),
                })
                .collect(),
            diagnostics: &self.diagnostics,
        }
    }
}

fn fields(content: &Content) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Some(expression) = content.expression() {
        expression.visit_fields(&mut |name| {
            names.insert(name.to_owned());
        });
    }
    names
}

fn rename_fields(expression: &mut Expr, names: &BTreeMap<String, String>) {
    match expression {
        Expr::Literal(_) => {}
        Expr::Field(name) => {
            if let Some(target) = names.get(name) {
                name.clone_from(target);
            }
        }
        Expr::Concat(parts) => {
            for part in parts {
                rename_fields(part, names);
            }
        }
        Expr::Format { input, .. } => rename_fields(input, names),
        Expr::Gs1(parts) => {
            for part in parts {
                rename_fields(&mut part.input, names);
            }
        }
    }
}

fn mapping_error(message: String) -> FormatError {
    FormatError::Migration {
        location: "field map".into(),
        message,
    }
}
