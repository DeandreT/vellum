//! Review never consults an installed face, session registration or local substitute.
//! The ordinary renderer can resolve *every* linked asset before binding an element,
//! so even unused links must be caught before calling it.
use std::collections::BTreeMap;

use ir::{FontIdentity, FontUse, Template};

use super::diagnostic;
use crate::{Diagnostic, ReviewContext, ReviewError, Severity, Source, Stage, TranslationDocument};

pub(crate) fn has_links(template: &Template) -> bool {
    template
        .fonts
        .values()
        .any(|asset| asset.linked_identity().is_some())
}

fn exact_embedded(usage: &FontUse, id: &FontIdentity) -> bool {
    !usage.monospace && usage.meaning.is_none() && formats::matches_font_request(usage, id)
}

// Never expose a family, object name, symbol meaning, font digest or parser text.
// Imported streams and opaque packages have no JSON path to an individual face.
fn pointer(source: &Source, member: &str) -> String {
    match source {
        Source::Template { .. } => format!("/source/template/{member}"),
        Source::Translation { translation } => match &translation.document {
            TranslationDocument::Template { .. } => {
                format!("/source/translation/document/template/{member}")
            }
            TranslationDocument::Thermal(_) => "/source/translation/document/bytes_base64".into(),
        },
        Source::Thermal(_) => "/source/bytes_base64".into(),
        Source::Package { .. } => "/source/package/template".into(),
        Source::StoredVersion(_) => "/source".into(),
    }
}

/// Return the first blocking dependency, or the first portable approximation.
/// A source-use record is not evidence of a match: check supplied bytes once per
/// digest, without invoking workstation preflight (which would resolve links).
pub(super) fn finding(
    source: &Source,
    template: &Template,
    strict: bool,
    context: &ReviewContext<'_>,
) -> Result<Option<Diagnostic>, ReviewError> {
    if has_links(template) {
        // Packages must meet the same portability rule as publication. A stored
        // package is checked earlier, when reopening the verified snapshot.
        match source {
            Source::Package { .. } => return Err(ReviewError::InvalidRequest("/source/package")),
            Source::StoredVersion(_) => return Err(ReviewError::InvalidSnapshot),
            _ => (),
        }
        return Ok(Some(diagnostic(
            "linked_font",
            Severity::Error,
            Stage::Source,
            pointer(source, "fonts"),
        )));
    }
    let mut identities = BTreeMap::new();
    let mut substitution = None;
    for (index, usage) in template.font_uses.iter().enumerate() {
        context.checkpoint()?;
        if let Some(digest) = &usage.digest {
            let face = identities.entry(digest).or_insert_with(|| {
                // Pure parsing of the embedded bytes. Do not trust the asset alias.
                let asset = template.fonts.get(digest)?;
                formats::workstation::identify(asset.bytes()).ok()
            });
            if let Some(id) = face {
                if !exact_embedded(usage, id) {
                    substitution.get_or_insert(index);
                }
                continue;
            }
        } else if usage.monospace
            || (usage.symbol_slot.is_some()
                && usage.meaning.as_ref().is_some_and(|s| !s.trim().is_empty()))
        {
            substitution.get_or_insert(index);
            continue;
        }
        return Ok(Some(diagnostic(
            "unresolved_font",
            Severity::Error,
            Stage::Source,
            pointer(source, &format!("font_uses/{index}")),
        )));
    }
    Ok(substitution.map(|index| {
        diagnostic(
            "font_substitution",
            if strict {
                Severity::Error
            } else {
                Severity::Warning
            },
            Stage::Source,
            pointer(source, &format!("font_uses/{index}")),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appliance_bold_key_requires_the_exact_family_weight_and_style() {
        // Synthetic metadata at the boundary after embedded-byte identification.
        let face = |family: &str, weight, italic| FontIdentity {
            family: family.into(),
            weight,
            italic,
            sha256: ir::Sha256Digest::of(b"synthetic face"),
        };
        let bold = face("Calibri", 700, false);
        let mut usage = FontUse {
            object: "Title".into(),
            requested: "Calibri Bold".into(),
            weight: 700,
            italic: false,
            digest: Some(bold.sha256.clone()),
            specialized: true,
            symbol_slot: None,
            meaning: None,
            monospace: false,
        };
        assert!(exact_embedded(&usage, &bold));
        assert!(!exact_embedded(&usage, &face("Carlito", 700, false)));
        assert!(!exact_embedded(&usage, &face("Calibri", 400, false)));
        assert!(!exact_embedded(&usage, &face("Calibri", 700, true)));

        usage.monospace = true;
        assert!(!exact_embedded(&usage, &bold));
        usage.monospace = false;
        usage.meaning = Some("square".into());
        assert!(!exact_embedded(&usage, &bold));
        usage.meaning = None;
        usage.requested = "Carlito Bold".into();
        assert!(!exact_embedded(&usage, &face("Carlito", 700, false)));
        usage.requested = "Calibri Bold".into();
        usage.weight = 400;
        assert!(!exact_embedded(&usage, &face("Calibri", 400, false)));
    }
}
