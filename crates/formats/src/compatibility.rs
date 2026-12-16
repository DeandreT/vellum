//! Source decisions are document-local. Only the workstation module sees local files.
use std::collections::{BTreeMap, BTreeSet};

use ir::{Content, EmbeddedFont, FontIdentity, FontUse, Sha256Digest, Template};
use serde::Serialize;

use crate::{
    FontMap, FontTarget, FormatError, ImportMappings, Imported, InputFormat, ingest::Builder,
    migration, workstation,
};

#[derive(Clone, Debug, Serialize, Default)]
pub struct Preflight {
    pub resources: Vec<FontResource>,
    pub blockers: Vec<String>,
    pub blocked: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct FontResource {
    pub object: String,
    /// Mapping key; mixed-weight families have a separate bold choice.
    pub requested: String,
    pub family: String,
    pub weight: u16,
    pub italic: bool,
    pub resolved: Option<FontIdentity>,
    pub source: String,
    pub status: String,
    pub message: String,
    pub symbol_slot: Option<u32>,
}

fn exact(requested: &str, weight: u16, italic: bool, id: &FontIdentity) -> bool {
    weight == id.weight
        && italic == id.italic
        && (requested == id.family
            || (requested == "Calibri Bold" && id.family == "Calibri" && weight == 700))
}

impl FontResource {
    pub fn matches(&self, identity: &FontIdentity) -> bool {
        exact(&self.family, self.weight, self.italic, identity)
    }
}

// Preserve the original family in the revision. A single-style family keeps
// its existing mapping key, as do old family-wide embedded/monospace maps.
fn regular_families(template: &Template) -> BTreeSet<&str> {
    template
        .font_uses
        .iter()
        .filter(|u| !u.specialized && u.weight == 400)
        .map(|u| u.requested.as_str())
        .collect()
}

fn mapping_key(item: &FontUse, regular: &BTreeSet<&str>) -> String {
    if !item.specialized && item.weight == 700 && regular.contains(item.requested.as_str()) {
        format!("{} Bold", item.requested)
    } else {
        item.requested.clone()
    }
}

impl Builder {
    pub(crate) fn font_use(
        &mut self,
        object: &str,
        requested: &str,
        weight: u16,
        italic: bool,
        target: Option<&FontTarget>,
        specialized: bool,
    ) {
        let digest = match target {
            Some(FontTarget::Embedded(asset)) => {
                if let Some(id) = asset.linked_identity()
                    && (weight != id.weight
                        || italic != id.italic
                        || (!asset.is_substitute() && !exact(requested, weight, italic, id)))
                {
                    self.migration_blocker(migration::REQUIRED_FONT, object,
                        format!("Face does not match {requested} weight {weight} and style. Select the exact face or explicitly approve a style-matched substitute."));
                }
                Some(asset.digest().clone())
            }
            _ => None,
        };
        self.template.font_uses.push(FontUse {
            object: object.into(),
            requested: requested.into(),
            weight,
            italic,
            digest,
            specialized,
            symbol_slot: None,
            meaning: None,
            monospace: matches!(target, Some(FontTarget::Monospace)),
        });
    }

    pub(crate) fn symbol_use(&mut self, slot: u32, meaning: Option<&str>) {
        if let Some(item) = self.template.font_uses.last_mut() {
            item.symbol_slot = Some(slot);
            item.meaning = meaning.map(str::to_owned);
        }
    }
}

fn error(location: &str, message: impl ToString) -> FormatError {
    FormatError::Migration {
        location: location.into(),
        message: message.to_string(),
    }
}

fn local(id: &FontIdentity, substitute: bool) -> Result<EmbeddedFont, FormatError> {
    let data = if substitute {
        workstation::resolve_substitute(id)
    } else {
        workstation::resolve(id)
    }
    .map_err(|reason| {
        error(
            &id.family,
            format!("{reason}. Restore the exact file or relink before output."),
        )
    })?;
    Ok(EmbeddedFont::linked(id.clone(), substitute, data)?)
}

fn prepare(key: &str, target: &FontTarget) -> Result<FontTarget, FormatError> {
    Ok(match target {
        FontTarget::Linked(id) | FontTarget::Substitute(id) => {
            FontTarget::Embedded(local(id, matches!(target, FontTarget::Substitute(_)))?)
        }
        FontTarget::Embedded(asset) => {
            if asset.linked_identity().is_some() {
                return Err(error(key, "Use linked or substitute for a local face."));
            }
            workstation::check_editable_embedding(asset.bytes())
                .map_err(|reason| error(key, reason))?;
            target.clone()
        }
        _ => target.clone(),
    })
}

pub(crate) fn import(bytes: &[u8], fonts: &FontMap) -> Result<Imported, FormatError> {
    let mut ready = FontMap::new();
    let mut used = 0;
    let mut policies = BTreeMap::new();
    for (key, target) in fonts {
        let face = prepare(key, target)?;
        if let FontTarget::Embedded(asset) = &face {
            let policy = (asset.linked_identity().is_some(), asset.is_substitute());
            match policies.insert(asset.digest().clone(), policy) {
                Some(other) if other != policy => {
                    return Err(error(
                        key,
                        "Conflicting embedding or substitution decisions for one face.",
                    ));
                }
                None => used += asset.bytes().len(),
                _ => {}
            }
            if used > ir::MAX_EMBEDDED_FONT_BYTES {
                return Err(error(key, "Selected font data exceeds 16 MiB."));
            }
        }
        ready.insert(key.clone(), face);
    }
    let mut result = crate::btw::import(bytes, &ready)?;
    for font in result.template.fonts.values_mut() {
        font.discard_local_bytes();
    }
    Ok(result)
}

type Assets = BTreeMap<Sha256Digest, EmbeddedFont>;

/// Resolve anew at the output boundary. Never reuse an import-time byte buffer.
pub(crate) fn resolve(template: &Template) -> Result<std::borrow::Cow<'_, Assets>, FormatError> {
    let mut assets = std::borrow::Cow::Borrowed(&template.fonts);
    let mut bytes = template
        .fonts
        .values()
        .map(|f| f.bytes().len())
        .sum::<usize>();
    for (digest, asset) in &template.fonts {
        if let Some(id) = asset.linked_identity() {
            let face = local(id, asset.is_substitute())?;
            bytes += face.bytes().len();
            if bytes > ir::MAX_EMBEDDED_FONT_BYTES {
                return Err(error(&id.family, "Resolved fonts exceed 16 MiB."));
            }
            assets.to_mut().insert(digest.clone(), face);
        }
    }
    for item in &template.font_uses {
        if let Some(font) = item.digest.as_ref().and_then(|d| assets.get(d))
            && let Some(id) = font.linked_identity()
            && !valid(item, id, font.is_substitute())
        {
            return Err(error(
                &item.object,
                "Face does not satisfy the saved font decision. Reimport the original.",
            ));
        }
    }
    Ok(assets)
}

/// Compare only the requested family and style, including appliance mapping keys.
/// Callers establish the face identity and enforce portability separately.
pub fn matches_font_request(item: &FontUse, id: &FontIdentity) -> bool {
    exact(&item.requested, item.weight, item.italic, id)
}

fn valid(item: &FontUse, id: &FontIdentity, substitute: bool) -> bool {
    if substitute {
        item.symbol_slot.is_none() && item.weight == id.weight && item.italic == id.italic
    } else {
        matches_font_request(item, id)
    }
}

fn builtin(id: &FontIdentity) -> bool {
    #[cfg(feature = "workstation")]
    return id.family == "Carlito" && workstation::carlito(id.weight).as_ref() == Ok(id);
    #[cfg(not(feature = "workstation"))]
    {
        let _ = id;
        false
    }
}

pub fn preflight(template: &Template) -> Preflight {
    let mut report = Preflight::default();
    let regular = regular_families(template);
    let mut checked = BTreeMap::new();
    for item in &template.font_uses {
        let mut row = FontResource {
            object: item.object.clone(),
            requested: mapping_key(item, &regular),
            family: if item.specialized && item.requested == "Calibri Bold" {
                "Calibri".into()
            } else {
                item.requested.clone()
            },
            weight: item.weight,
            italic: item.italic,
            symbol_slot: item.symbol_slot,
            resolved: None,
            source: "unresolved".into(),
            status: "missing".into(),
            message: "Select a qualified face before conversion.".into(),
        };
        if let Some(asset) = item.digest.as_ref().and_then(|d| template.fonts.get(d)) {
            if let Some(id) = asset.linked_identity() {
                row.resolved = Some(id.clone());
                row.source = if asset.is_substitute() && builtin(id) {
                    "builtin"
                } else {
                    "workstation"
                }
                .into();
                let result = checked
                    .entry(asset.digest())
                    .or_insert_with(|| local(id, asset.is_substitute()).map(drop));
                if !valid(item, id, asset.is_substitute()) {
                    row.status = "blocked".into();
                    row.message = "Requested face or style mismatch.".into();
                } else if let Err(reason) = result {
                    row.message = reason.to_string();
                } else {
                    row.status = if asset.is_substitute() {
                        "substituted"
                    } else {
                        "exact"
                    }
                    .into();
                    row.message =
                        "Local reference only. SVG, HTML and PDF use 600 dpi glyph images.".into();
                }
            } else {
                row.source = "embedded".into();
                row.resolved = workstation::identify(asset.bytes()).ok();
                row.status = if row.resolved.as_ref().is_some_and(|id| row.matches(id)) {
                    "exact"
                } else {
                    "substituted"
                }
                .into();
                row.message = format!("Embedded {} ({})", asset.name(), asset.digest().as_str());
            }
        } else if item.monospace {
            row.source = "builtin".into();
            row.status = "substituted".into();
            row.message = "Mapped to monospace. Review spacing.".into();
        } else if let Some(meaning) = &item.meaning {
            row.source = "artwork".into();
            row.status = "substituted".into();
            row.message = format!("Reviewed artwork: {meaning}");
        }
        if let Some(slot) = item.symbol_slot {
            row.message = format!("U+{slot:04X}: {}", row.message);
        }
        report.blocked |= matches!(row.status.as_str(), "missing" | "blocked");
        report.resources.push(row);
    }
    report
}

impl Imported {
    pub fn preflight(&self) -> Preflight {
        let mut report = preflight(&self.template);
        for d in &self.diagnostics {
            if matches!(
                d.code.as_str(),
                migration::DYNAMIC_LAYOUT
                    | migration::EXTERNAL_MERGE
                    | migration::REQUIRED_ARTWORK
                    | migration::COUNTER_STATE
                    | migration::REQUIRED_FONT
                    | migration::REQUIRED_SYMBOL
            ) {
                report
                    .blockers
                    .push(format!("{}: {}: {}", d.code, d.location, d.message));
            }
        }
        report.blocked |= !report.blockers.is_empty();
        report
    }
}

pub fn preflight_btw(bytes: &[u8], maps: &ImportMappings) -> Preflight {
    let options = crate::ImportOptions::default();
    match maps.import(InputFormat::Btw, bytes, &options, None) {
        Ok(result) => result.preflight(),
        Err(reason) => {
            // A bad selection must not hide independent source constraints.
            let mut report = crate::import(InputFormat::Btw, bytes, &options)
                .map(|i| i.preflight())
                .unwrap_or_default();
            report.blockers.push(reason.to_string());
            report.blocked = true;
            report
        }
    }
}

/// A specialized adapter must requalify changed bytes against the original layout.
pub fn relink(template: &Template, map: &FontMap) -> Result<Template, FormatError> {
    let mut next = template.clone();
    let regular = regular_families(template);
    for (key, target) in map {
        let FontTarget::Embedded(mut replacement) = prepare(key, target)? else {
            return Err(error(
                key,
                "Select a linked face or explicitly approve a substitute.",
            ));
        };
        let Some(id) = replacement.linked_identity() else {
            return Err(error(key, "Relinking cannot embed a font."));
        };
        let old = next
            .font_uses
            .iter()
            .find(|u| mapping_key(u, &regular) == *key)
            .and_then(|u| u.digest.clone())
            .ok_or_else(|| error(key, "Unknown linked source face."))?;
        let prior = next
            .fonts
            .get(&old)
            .filter(|font| font.linked_identity().is_some())
            .ok_or_else(|| error(key, "Only a local reference can be relinked."))?;
        let new = id.sha256.clone();
        if old != new && next.fonts.contains_key(&new) {
            return Err(error(
                key,
                "Face already used; reimport the source with the new choices.",
            ));
        }
        for item in next
            .font_uses
            .iter_mut()
            .filter(|u| u.digest.as_ref() == Some(&old))
        {
            if !valid(item, id, replacement.is_substitute())
                || (item.specialized || mapping_key(item, &regular) != *key)
                    && (old != new || prior.is_substitute() != replacement.is_substitute())
            {
                return Err(error(
                    key,
                    "Reimport the original to requalify this shared or specialized face.",
                ));
            }
            item.digest = Some(new.clone());
        }
        replacement.discard_local_bytes();
        next.fonts.remove(&old);
        next.fonts.insert(new.clone(), replacement);
        let replace = |d: &mut Sha256Digest| {
            if *d == old {
                d.clone_from(&new);
            }
        };
        let style = |s: &mut ir::TypographyStyle| {
            replace(&mut s.font);
            s.fallback.iter_mut().for_each(replace);
        };
        for el in &mut next.elements {
            match &mut el.content {
                Content::ShapedText { style: s, .. } => style(s),
                Content::RichText { style: s, spans } => {
                    style(s);
                    spans
                        .iter_mut()
                        .filter_map(|s| s.font.as_mut())
                        .for_each(replace);
                }
                Content::RepeatRows { layout } => {
                    for col in &mut layout.columns {
                        style(&mut col.style);
                    }
                }
                _ => {}
            }
        }
    }
    next.validate()?;
    Ok(next)
}
