//! Explicit font choices. A document carries only the face identity; neither
//! workstation paths nor the session registry are part of that identity.

use ir::{FontIdentity, MAX_EMBEDDED_FONT_BYTES, Sha256Digest};
use ttf_parser::{Face, Language, Permissions, Tag, name_id};

/// Inspect the actual face, never a file name or a caller-supplied alias.
/// Local links do not confer permission to embed or redistribute the file.
pub fn identify(bytes: &[u8]) -> Result<FontIdentity, String> {
    if bytes.len() > MAX_EMBEDDED_FONT_BYTES {
        return Err("Font exceeds the 16 MiB limit".into());
    }
    crate::validate_font(bytes).map_err(|e| e.to_string())?;
    let face = Face::parse(bytes, 0).map_err(|_| "Invalid outline face")?;
    let os2 = face.raw_face().table(Tag::from_bytes(b"OS/2"));
    // The parser defaults missing or unknown width classes to normal. A
    // linked identity has no width or variation axis, so require proof.
    if face.tables().os2.is_none()
        || os2.and_then(|table| table.get(6..8)) != Some(&[0, 5])
        || face.raw_face().table(Tag::from_bytes(b"fvar")).is_some()
        || face.is_oblique()
        || !(1..=1000).contains(&face.weight().to_number())
    {
        return Err(
            "Select a static normal-width upright or italic face with a valid weight".into(),
        );
    }
    let family = [name_id::TYPOGRAPHIC_FAMILY, name_id::FAMILY]
        .into_iter()
        .find_map(|id| {
            face.names()
                .into_iter()
                .filter(|n| n.name_id == id && n.is_unicode())
                .min_by_key(|n| n.language() != Language::English_UnitedStates)
                .and_then(|n| n.to_string())
        })
        .filter(|s| {
            !s.is_empty() && s.trim() == s && s.len() <= 255 && !s.chars().any(char::is_control)
        })
        .ok_or("Missing or invalid font family")?;
    Ok(FontIdentity {
        family,
        weight: face.weight().to_number(),
        italic: face.is_italic(),
        sha256: Sha256Digest::of(bytes),
    })
}

/// Check the font's technical embedding restrictions, not its external license.
pub fn check_editable_embedding(bytes: &[u8]) -> Result<(), String> {
    crate::validate_font(bytes).map_err(|e| e.to_string())?;
    let face = Face::parse(bytes, 0).map_err(|_| "Invalid outline face")?;
    if face.raw_face().table(Tag::from_bytes(b"OS/2")).is_some()
        && (!matches!(
            face.permissions(),
            Some(Permissions::Installable | Permissions::Editable)
        ) || !face.is_outline_embedding_allowed())
    {
        return Err("Font does not permit editable outline embedding; use a local link".into());
    }
    Ok(())
}

/// Require a byte-for-byte match as well as the declared family and style.
pub fn verify(identity: &FontIdentity, bytes: &[u8]) -> Result<(), String> {
    if identify(bytes)? != *identity {
        return Err("Selected font differs from the requested face or revision".into());
    }
    Ok(())
}

#[cfg(feature = "workstation")]
mod session {
    use super::*;
    use std::sync::{Mutex, OnceLock};

    pub const CARLITO_LICENSE: &str = include_str!("../assets/carlito/OFL.txt");

    pub(super) fn bundled(weight: u16) -> Result<(&'static FontIdentity, &'static [u8]), String> {
        static REGULAR: OnceLock<Result<FontIdentity, String>> = OnceLock::new();
        static BOLD: OnceLock<Result<FontIdentity, String>> = OnceLock::new();
        let (slot, bytes): (_, &[u8]) = match weight {
            400 => (
                &REGULAR,
                include_bytes!("../assets/carlito/Carlito-Regular.ttf"),
            ),
            700 => (&BOLD, include_bytes!("../assets/carlito/Carlito-Bold.ttf")),
            _ => return Err("Bundled Carlito is available in weights 400 and 700".into()),
        };
        let identity = slot
            .get_or_init(|| identify(bytes))
            .as_ref()
            .map_err(Clone::clone)?;
        Ok((identity, bytes))
    }

    /// For an explicitly selected replacement, never a family alias.
    pub fn carlito(weight: u16) -> Result<FontIdentity, String> {
        Ok(bundled(weight)?.0.clone())
    }

    static SELECTED: Mutex<Vec<(FontIdentity, Box<[u8]>)>> = Mutex::new(Vec::new());

    /// Retain only user-selected bytes for this running application.
    pub fn register(bytes: Vec<u8>) -> Result<FontIdentity, String> {
        let identity = identify(&bytes)?;
        let mut selected = SELECTED.lock().map_err(|_| "Font registry unavailable")?;
        if !selected.iter().any(|(id, _)| *id == identity) {
            if selected.iter().map(|(_, data)| data.len()).sum::<usize>() + bytes.len()
                > MAX_EMBEDDED_FONT_BYTES
            {
                return Err("Selected fonts exceed the 16 MiB session limit".into());
            }
            selected.push((identity.clone(), bytes.into_boxed_slice()));
        }
        Ok(identity)
    }

    pub fn clear() {
        SELECTED.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub(super) fn selected(identity: &FontIdentity) -> Option<Vec<u8>> {
        SELECTED
            .lock()
            .ok()?
            .iter()
            .find(|(id, _)| id == identity)
            .map(|(_, data)| data.to_vec())
    }
}

#[cfg(feature = "workstation")]
pub use session::{CARLITO_LICENSE, carlito, clear, register};

#[cfg(all(feature = "workstation", not(target_arch = "wasm32")))]
mod native {
    use super::*;
    use fontdb::{Database, Source};
    use std::{
        fs::File,
        io::Read,
        sync::{Arc, RwLock},
    };

    // Cache the platform index, never a copy of installed font bytes. Refresh
    // when the picker opens; re-read and revalidate candidates on every link.
    static INDEX: RwLock<Option<Arc<Database>>> = RwLock::new(None);

    fn index(refresh: bool) -> Result<Arc<Database>, String> {
        if !refresh && let Some(db) = INDEX.read().map_err(|_| "Font index unavailable")?.as_ref() {
            return Ok(db.clone());
        }
        let mut db = Database::new();
        db.load_system_fonts();
        let db = Arc::new(db);
        *INDEX.write().map_err(|_| "Font index unavailable")? = Some(db.clone());
        Ok(db)
    }

    fn read(source: &Source) -> Option<Vec<u8>> {
        let Source::File(path) = source else {
            return None;
        };
        let file = File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_EMBEDDED_FONT_BYTES as u64 {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(MAX_EMBEDDED_FONT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        Some(bytes)
    }

    pub(super) fn discover() -> Result<Vec<FontIdentity>, String> {
        let db = index(true)?;
        let mut faces: Vec<_> = db
            .faces()
            .filter(|f| f.index == 0)
            .filter_map(|f| identify(&read(&f.source)?).ok())
            .collect();
        faces.sort_by(|a, b| {
            (&a.family, a.weight, a.italic, &a.sha256)
                .cmp(&(&b.family, b.weight, b.italic, &b.sha256))
        });
        faces.dedup();
        Ok(faces)
    }

    pub(super) fn installed(identity: &FontIdentity) -> Result<Option<Vec<u8>>, String> {
        let db = index(false)?;
        // Never use nearest-match queries or fontconfig aliases.
        Ok(db
            .faces()
            .filter(|f| {
                f.index == 0
                    && f.weight.0 == identity.weight
                    && f.families
                        .iter()
                        .any(|(family, _)| family == &identity.family)
            })
            .filter_map(|f| read(&f.source))
            .find(|bytes| verify(identity, bytes).is_ok()))
    }
}

/// Refresh the native picker. Sandboxes never enumerate workstation files.
pub fn discover() -> Result<Vec<FontIdentity>, String> {
    #[cfg(all(feature = "workstation", not(target_arch = "wasm32")))]
    return native::discover();
    #[cfg(not(all(feature = "workstation", not(target_arch = "wasm32"))))]
    Ok(Vec::new())
}

/// Resolve an exact local link, without fallback.
pub fn resolve(identity: &FontIdentity) -> Result<Vec<u8>, String> {
    #[cfg(feature = "workstation")]
    if let Some(bytes) = session::selected(identity) {
        return Ok(bytes);
    }
    #[cfg(all(feature = "workstation", not(target_arch = "wasm32")))]
    if let Some(bytes) = native::installed(identity)? {
        return Ok(bytes);
    }
    Err(format!(
        "Missing or changed font: {} {} ({})",
        identity.family,
        identity.weight,
        identity.sha256.as_str()
    ))
}

/// Only an explicit substitute may opt into a bundled face.
pub fn resolve_substitute(identity: &FontIdentity) -> Result<Vec<u8>, String> {
    #[cfg(feature = "workstation")]
    if identity.family == "Carlito"
        && let Ok((id, bytes)) = session::bundled(identity.weight)
        && id == identity
    {
        return Ok(bytes.to_vec());
    }
    resolve(identity)
}
