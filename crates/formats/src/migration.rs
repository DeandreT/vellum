use std::collections::{BTreeMap, BTreeSet};

use ir::{Content, Expr};
use serde::Serialize;

use crate::{Diagnostic, FormatError, Imported, Severity};

pub(crate) const EXTERNAL_MERGE: &str = "migration_external_merge";
pub(crate) const REQUIRED_SYMBOL: &str = "migration_required_symbol";
pub(crate) const COUNTER_STATE: &str = "migration_counter_state";
pub(crate) const REQUIRED_ARTWORK: &str = "migration_required_artwork";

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
                EXTERNAL_MERGE | REQUIRED_SYMBOL | COUNTER_STATE | REQUIRED_ARTWORK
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
        for element in &mut self.template.elements {
            if let Content::Field { value, .. } | Content::Barcode { value, .. } =
                &mut element.content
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
        Expr::Literal(_) | Expr::Integer(_) => {}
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
        Expr::Lookup { table, key, .. } => {
            if let Some(target) = names.get(table) {
                table.clone_from(target);
            }
            rename_fields(key, names);
        }
        Expr::Arithmetic { left, right, .. } => {
            rename_fields(left, names);
            rename_fields(right, names);
        }
    }
}

fn mapping_error(message: String) -> FormatError {
    FormatError::Migration {
        location: "field map".into(),
        message,
    }
}
