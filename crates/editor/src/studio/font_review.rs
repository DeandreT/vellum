//! A review owns its source snapshot. No document is replaced until commit.
use super::{Draft, Editor, LocalDraft, Studio, StudioError};
use formats::{
    FontResource, FontTarget, ImportMappings, ImportOptions, InputFormat, Preflight, workstation,
};
use ir::{FontIdentity, RevisionPackage, Template};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

enum Source {
    Original(Vec<u8>),
    Saved(Box<Template>),
}

pub struct Review {
    name: String,
    source: Source,
    mappings: ImportMappings,
    report: Preflight,
    pending: BTreeMap<String, Choice>,
    invalid: BTreeSet<String>,
}

#[derive(Clone)]
pub struct Request {
    pub key: String,
    pub description: String,
    pub details: Vec<String>,
    pub fingerprints: Vec<String>,
    pub choices: Vec<Choice>,
    pub selectable: bool,
}

#[derive(Clone)]
pub struct Choice {
    pub label: String,
    target: FontTarget,
}

fn style(weight: u16, italic: bool) -> String {
    let slope = if italic { "italic" } else { "upright" };
    format!("{weight} {slope}")
}

fn face(id: &FontIdentity) -> String {
    format!(
        "{} · {} · {}",
        id.family,
        style(id.weight, id.italic),
        &id.sha256.as_str()[..12]
    )
}

fn problem(message: impl Into<String>) -> StudioError {
    StudioError::PendingVariable(message.into())
}

impl Review {
    /// Other imports and ordinary editable labels keep their existing open flow.
    pub fn prepare(
        name: &str,
        bytes: &[u8],
        json: Option<&[u8]>,
    ) -> Result<Option<Self>, StudioError> {
        let path = Path::new(name);
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "btw" | "vellum" | "vpack") {
            return Ok(None);
        }
        if bytes.len() > formats::MAX_INPUT_BYTES
            || json.is_some_and(|b| b.len() > formats::MAX_INPUT_BYTES)
        {
            return Err(formats::FormatError::InputTooLarge.into());
        }
        let mut mappings: ImportMappings = json
            .map(serde_json::from_slice)
            .transpose()
            .map_err(StudioError::MappingJson)?
            .unwrap_or_default();
        // A mapping file proposes a substitution. It cannot grant consent.
        let mut pending = BTreeMap::new();
        mappings.fonts.retain(|key, target| {
            if let FontTarget::Substitute(face) = target {
                pending.insert(
                    key.clone(),
                    Choice {
                        label: format!("Approve replacement · {}", self::face(face)),
                        target: target.clone(),
                    },
                );
                false
            } else {
                true
            }
        });
        let (source, report) = if ext == "btw" {
            (
                Source::Original(bytes.to_vec()),
                formats::preflight_btw(bytes, &mappings),
            )
        } else {
            let template = if ext == "vpack" {
                serde_json::from_slice::<RevisionPackage>(bytes)?.verify()?
            } else {
                Template::from_json(bytes)?
            };
            let report = formats::preflight(&template);
            if !report.blocked
                && !report
                    .resources
                    .iter()
                    .any(|r| r.source == "workstation" || r.source == "builtin")
                && mappings.fonts.is_empty()
                && pending.is_empty()
            {
                return Ok(None);
            }
            (Source::Saved(Box::new(template)), report)
        };
        let mut review = Self {
            name: path
                .file_name()
                .and_then(|f| f.to_str())
                .unwrap_or(name)
                .to_owned(),
            source,
            mappings,
            report,
            pending,
            invalid: BTreeSet::new(),
        };
        if matches!(review.source, Source::Saved(_)) && !review.mappings.fonts.is_empty() {
            review.refresh()?;
        }
        Ok(Some(review))
    }

    pub fn ready(&self) -> bool {
        !self.report.blocked && self.pending.is_empty() && self.invalid.is_empty()
    }
    pub fn blockers(&self) -> Vec<String> {
        let mut result = self
            .report
            .blockers
            .iter()
            .map(|issue| {
                let Some((code, reason)) = issue.split_once(": ") else {
                    return issue.clone();
                };
                let label = match code {
                    "migration_dynamic_layout" => "Layout changes with the data",
                    "migration_required_font" if reason.contains("--font-map") => {
                        let object = reason.split_once(": ").map_or(reason, |(name, _)| name);
                        return format!(
                            "{object}: Link the original font or approve a replacement."
                        );
                    }
                    "migration_required_font" => "Font needed",
                    "migration_required_artwork" => "Artwork needed",
                    "migration_required_symbol" => "Symbol needs reviewed artwork",
                    "migration_external_merge" => "Data source needed",
                    "migration_counter_state" => "Numbering needs review",
                    _ => return issue.clone(),
                };
                format!("{label}: {reason}")
            })
            .collect::<Vec<_>>();
        for key in &self.invalid {
            result.push(format!("Choose a valid font for {key} or cancel."));
        }
        for key in self.pending.keys() {
            result.push(format!(
                "Review the proposed change for {key}. Approve it or choose a different face."
            ));
        }
        result
    }
    pub fn requests(&self, installed: &[FontIdentity]) -> Vec<Request> {
        let mut groups = BTreeMap::<&str, Vec<&FontResource>>::new();
        for r in &self.report.resources {
            groups.entry(&r.requested).or_default().push(r);
        }
        let mut requests = Vec::new();
        for (key, resources) in groups {
            let r = resources[0];
            let selectable = resources.iter().all(|r| {
                r.symbol_slot.is_none()
                    && r.source != "artwork"
                    && r.source != "embedded"
                    && (r.resolved.is_some() || r.source != "builtin")
            });
            let details = resources
                .iter()
                .map(|r| {
                    if r.status == "missing" && r.symbol_slot.is_none() {
                        return match &r.resolved {
                            Some(id) => format!("{} · Saved link unavailable: {}. Select the original file to restore it.",r.object,face(id)),
                            None => format!("{} · Font needed",r.object),
                        };
                    }
                    let source = match r.source.as_str() {
                        "builtin" => "Bundled",
                        "workstation" => "Local link",
                        "embedded" => "Embedded",
                        "artwork" => "Reviewed artwork",
                        _ => "Not linked",
                    };
                    let identity = r.resolved.as_ref().map(face).unwrap_or_default();
                    if r.source == "embedded" && r.resolved.is_some() && r.symbol_slot.is_none() {
                        return format!("{} · Embedded {identity} · {}",r.object,r.status);
                    }
                    format!(
                        "{} · {source} {identity} · {}. {}",
                        r.object, r.status, r.message
                    )
                })
                .collect();
            let mut choices = Vec::new();
            if selectable {
                let exact =
                    |id: &FontIdentity| resources.iter().all(|resource| resource.matches(id));
                for id in installed.iter().filter(|id| exact(id)) {
                    choices.push(Choice {
                        label: format!("Link installed face · {}", face(id)),
                        target: FontTarget::Linked(id.clone()),
                    });
                }
                if let Some(proposal) = self.pending.get(key) {
                    choices.push(proposal.clone());
                }
                let proposed = self.pending.get(key).map(|c| &c.target);
                if !r.italic
                    && let Ok(id) = workstation::carlito(r.weight)
                    && !exact(&id)
                    && !matches!(proposed,Some(FontTarget::Substitute(face)) if face==&id)
                    && r.resolved.as_ref() != Some(&id)
                {
                    choices.push(Choice {
                        label: format!("Approve replacement · Bundled {}", face(&id)),
                        target: FontTarget::Substitute(id),
                    });
                }
            }
            let fingerprints = resources
                .iter()
                .filter_map(|r| r.resolved.as_ref())
                .chain(choices.iter().filter_map(|choice| match &choice.target {
                    FontTarget::Linked(id) | FontTarget::Substitute(id) => Some(id),
                    _ => None,
                }))
                .map(|id| {
                    format!(
                        "{} · {} · SHA-256: {}",
                        id.family,
                        style(id.weight, id.italic),
                        id.sha256.as_str()
                    )
                })
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let mut description =
                format!("Requested: {} · {}", r.family, style(r.weight, r.italic));
            if key != r.family {
                description.push_str(&format!(" · Mapping key: {key}"));
            }
            requests.push(Request {
                key: key.to_owned(),
                description,
                details,
                fingerprints,
                choices,
                selectable,
            });
        }
        requests
    }

    pub fn failed_selection(&mut self, key: &str) {
        self.invalid.insert(key.into());
        self.pending.remove(key);
    }

    pub fn select_file(&mut self, key: &str, bytes: Vec<u8>) -> Result<(), StudioError> {
        self.failed_selection(key);
        let id = workstation::identify(&bytes).map_err(problem)?;
        let resources = self
            .report
            .resources
            .iter()
            .filter(|r| r.requested == key)
            .collect::<Vec<_>>();
        if resources.is_empty() || resources.iter().any(|r| r.symbol_slot.is_some()) {
            return Err(problem("Choose a text font request first."));
        }
        if resources
            .iter()
            .any(|r| r.weight != id.weight || r.italic != id.italic)
        {
            return Err(problem(format!(
                "{} has the wrong style. Choose {}.",
                face(&id),
                style(resources[0].weight, resources[0].italic)
            )));
        }
        workstation::register(bytes).map_err(problem)?;
        self.invalid.remove(key);
        let saved = matches!(self.source, Source::Saved(_));
        if saved && resources.iter().all(|r| r.resolved.as_ref() == Some(&id)) {
            return self.refresh();
        }
        if resources.iter().all(|r| r.matches(&id)) {
            if saved {
                self.pending.insert(
                    key.into(),
                    Choice {
                        label: format!("Approve changed file · {}", face(&id)),
                        target: FontTarget::Linked(id),
                    },
                );
            } else {
                self.mappings
                    .fonts
                    .insert(key.into(), FontTarget::Linked(id));
            }
        } else {
            self.mappings.fonts.remove(key);
            self.pending.insert(
                key.into(),
                Choice {
                    label: format!("Approve replacement · {}", face(&id)),
                    target: FontTarget::Substitute(id),
                },
            );
        }
        self.refresh()
    }

    pub fn choose(&mut self, key: &str, choice: Choice) -> Result<(), StudioError> {
        self.invalid.remove(key);
        self.pending.remove(key);
        self.mappings.fonts.insert(key.into(), choice.target);
        self.refresh()
    }

    fn refresh(&mut self) -> Result<(), StudioError> {
        self.report.blocked = true;
        self.report = match &self.source {
            Source::Original(bytes) => formats::preflight_btw(bytes, &self.mappings),
            Source::Saved(template) if self.mappings.fonts.is_empty() => {
                formats::preflight(template)
            }
            Source::Saved(template) => {
                formats::preflight(&formats::relink(template, &self.mappings.fonts)?)
            }
        };
        Ok(())
    }

    pub fn commit(&mut self, studio: &mut Studio) -> Result<(), StudioError> {
        self.refresh()?;
        if !self.ready() {
            return Err(problem(
                "Resolve the listed issues before opening this label.",
            ));
        }
        let imported = match &self.source {
            Source::Original(bytes) => self.mappings.import(
                InputFormat::Btw,
                bytes,
                &ImportOptions {
                    dpi: studio.dpi,
                    ..Default::default()
                },
                None,
            )?,
            Source::Saved(template) => {
                let template = if self.mappings.fonts.is_empty() {
                    (**template).clone()
                } else {
                    formats::relink(template, &self.mappings.fonts)?
                };
                let fonts = std::mem::take(&mut self.mappings.fonts);
                let result = self.mappings.import_template(template);
                self.mappings.fonts = fonts;
                result?
            }
        };
        let editor = Editor::from_import(imported)?;
        studio.open_local(self.name.clone(), Draft::new(editor), LocalDraft::Imported);
        studio.imported = None;
        Ok(())
    }
}
