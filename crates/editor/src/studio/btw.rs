//! Local record sets belong to one mapped draft, never to its saved template.
use super::{Studio, StudioError, list::RecordList};
use formats::BtwFormSources;
use ir::{Record, Value};
use serde::{
    Deserialize, Deserializer,
    de::{Error, MapAccess, Visitor},
};
use std::{
    collections::BTreeMap,
    fmt,
    marker::PhantomData,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Default)]
pub(crate) struct Session {
    pending: Option<(u64, Option<String>)>,
    sources: Option<BtwFormSources>,
    selected: Option<Selection>,
}

struct Selection {
    name: String,
    rows: Vec<Record>,
    index: usize,
}

fn invalid() -> StudioError {
    StudioError::Input {
        field: "Local data".into(),
        expected: "a current mapped form, a selected dataset and a valid row",
    }
}

// Both dataset names and row fields must be unique before conversion to maps.
struct Unique<T>(BTreeMap<String, T>);
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Unique<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Fields<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Fields<T> {
            type Value = Unique<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with distinct names")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    if values.len() == 64 || values.contains_key(&key) {
                        return Err(A::Error::custom("Use at most 64 unique names."));
                    }
                    values.insert(key, map.next_value()?);
                }
                Ok(Unique(values))
            }
        }
        d.deserialize_map(Fields(PhantomData))
    }
}

impl Studio {
    pub fn is_btw_form(&self) -> bool {
        self.is_imported()
            && self
                .editor
                .import_diagnostics()
                .iter()
                .any(|d| d.code == "btw_inert_selector")
            && self
                .editor
                .template()
                .operator_form
                .as_ref()
                .is_some_and(|form| form.fields.len() == 1)
    }

    pub fn clear_btw_sources(&mut self) {
        self.editor.invalidate_sources();
    }

    pub fn begin_btw_sources(&mut self) -> u64 {
        self.clear_btw_sources();
        self.begin_sources(None)
    }

    pub fn begin_btw_add(&mut self, choice: &str) -> u64 {
        self.begin_sources(Some(choice))
    }

    fn begin_sources(&mut self, choice: Option<&str>) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        if !self.is_btw_form() {
            return token;
        }
        let previous = self.editor.local_sources.take().and_then(|s| s.sources);
        // The empty snapshot also retires preview-only undo entries.
        if self.editor.set_preview_record(Record::new()).is_err() {
            return token;
        }
        self.inputs = Default::default();
        self.save_defaults = false;
        let sources = previous.and_then(|s| {
            let mut sets = s.into_choices();
            sets.retain(|(name, _)| Some(name.as_str()) != choice);
            BtwFormSources::new(self.editor.template(), sets).ok()
        });
        self.editor.local_sources = Some(Session {
            pending: Some((token, choice.map(str::to_owned))),
            sources,
            selected: None,
        });
        token
    }

    fn finish_load(&mut self, token: u64, choice: Option<&str>) -> Result<(), StudioError> {
        let session = self.editor.local_sources.as_mut().ok_or_else(invalid)?;
        if !session
            .pending
            .as_ref()
            .is_some_and(|(id, name)| *id == token && name.as_deref() == choice)
        {
            return Err(invalid());
        }
        session.pending = None;
        Ok(())
    }

    pub fn load_btw_sources(&mut self, token: u64, bytes: &[u8]) -> Result<(), StudioError> {
        self.finish_load(token, None)?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(formats::FormatError::InputTooLarge.into());
        }
        let sets: Unique<Vec<Unique<Value>>> = serde_json::from_slice(bytes)?;
        let sets = sets
            .0
            .into_iter()
            .map(|(name, rows)| (name, rows.into_iter().map(|row| row.0).collect()))
            .collect();
        let sources = BtwFormSources::new(self.editor.template(), sets)?;
        self.editor
            .local_sources
            .as_mut()
            .ok_or_else(invalid)?
            .sources = Some(sources);
        Ok(())
    }

    pub fn add_btw_source(
        &mut self,
        token: u64,
        choice: &str,
        records: &RecordList,
    ) -> Result<(), StudioError> {
        self.finish_load(token, Some(choice))?;
        let mut mapped = self.editor.template().clone();
        let field = &mapped.operator_form.as_ref().ok_or_else(invalid)?.fields[0].variable;
        if records.columns().any(|name| name == field) {
            return Err(StudioError::Input {
                field: "Dataset".into(),
                expected: "columns without the selector; the selected name supplies it",
            });
        }
        mapped.variables.remove(field);
        let rows = (1..=records.row_count())
            .map(|i| {
                records
                    .record(&mapped, i)
                    .map_err(|e| StudioError::PendingVariable(e.to_string()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let session = self.editor.local_sources.as_mut().ok_or_else(invalid)?;
        let mut sets = session
            .sources
            .clone()
            .map(BtwFormSources::into_choices)
            .unwrap_or_default();
        sets.push((choice.to_owned(), rows));
        session.sources = Some(BtwFormSources::new(&self.editor.template, sets)?);
        Ok(())
    }

    pub fn btw_choices(&self) -> Vec<&str> {
        self.editor
            .local_sources
            .iter()
            .filter_map(|s| s.sources.as_ref())
            .flat_map(BtwFormSources::choices)
            .collect()
    }

    pub fn btw_selection(&self) -> Option<(&str, usize)> {
        let current = self.editor.local_sources.as_ref()?.selected.as_ref()?;
        Some((&current.name, current.index))
    }

    pub fn btw_rows(&self) -> &[Record] {
        self.editor
            .local_sources
            .as_ref()
            .and_then(|s| s.selected.as_ref())
            .map_or(&[], |s| &s.rows)
    }

    pub fn select_btw_source(&mut self, choice: &str) -> Result<(), StudioError> {
        let session = self.editor.local_sources.as_mut().ok_or_else(invalid)?;
        session.pending = None;
        session.selected = None;
        self.editor.preview.clear();
        let sources = session.sources.as_ref().ok_or_else(invalid)?;
        let rows = sources.select(&self.editor.template, sources.revision(), choice)?;
        session.selected = Some(Selection {
            name: choice.into(),
            rows,
            index: 0,
        });
        self.select_btw_row(0)
    }

    pub fn select_btw_row(&mut self, index: usize) -> Result<(), StudioError> {
        let session = self.editor.local_sources.as_mut().ok_or_else(invalid)?;
        session.pending = None;
        self.editor.preview.clear();
        let mut selected = session.selected.take().ok_or_else(invalid)?;
        let row = selected.rows.get(index).ok_or_else(invalid)?;
        expr::Bindings::new(&self.editor.template.variables, row)
            .map_err(crate::EditError::from)?;
        self.editor.preview.clone_from(row);
        selected.index = index;
        session.selected = Some(selected);
        Ok(())
    }

    pub(super) fn check_btw_selection(&self) -> Result<(), StudioError> {
        if self.editor.local_sources.is_some() && self.btw_selection().is_none() {
            return Err(invalid());
        }
        Ok(())
    }
}
