use std::{collections::BTreeSet, sync::Arc};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Align, Content, Invalid, Length, SCHEMA_VERSION, Sha256Digest, Template};

pub const MAX_EMBEDDED_FONT_BYTES: usize = 16 * 1024 * 1024;
const MAX_FONT_CHAIN: usize = 8;

/// A literal run in one physical line. An explicit face must be retained;
/// a run without one uses the line's normal ordered fallback chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextSpan {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<Sha256Digest>,
    #[serde(default)]
    pub underline: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextDirection {
    Auto,
    Ltr,
    Rtl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextOverflow {
    Error,
    Shrink,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypographyStyle {
    pub size: Length,
    pub align: Align,
    pub direction: TextDirection,
    pub overflow: TextOverflow,
    pub font: Sha256Digest,
    pub fallback: Vec<Sha256Digest>,
}

impl TypographyStyle {
    pub(crate) fn valid(&self) -> bool {
        self.size > Length::ZERO && self.fallback.len() < MAX_FONT_CHAIN && {
            let mut seen = BTreeSet::new();
            std::iter::once(&self.font)
                .chain(&self.fallback)
                .all(|face| seen.insert(face))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FontIdentity {
    pub family: String,
    pub weight: u16,
    pub italic: bool,
    pub sha256: Sha256Digest,
}

/// Source requirements survive edits and reopening, independently of local availability.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FontUse {
    pub object: String,
    pub requested: String,
    pub weight: u16,
    pub italic: bool,
    pub digest: Option<Sha256Digest>,
    pub specialized: bool,
    pub symbol_slot: Option<u32>,
    pub meaning: Option<String>,
    pub monospace: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    identity: FontIdentity,
    substitute: bool,
}

/// A link's in-memory bytes are transient, never part of the revision.
#[derive(Clone, PartialEq, Eq)]
pub struct EmbeddedFont {
    name: String,
    digest: Sha256Digest,
    bytes: Arc<[u8]>,
    link: Option<Link>,
}

impl std::fmt::Debug for EmbeddedFont {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmbeddedFont")
            .field("name", &self.name)
            .field("digest", &self.digest)
            .finish()
    }
}

impl EmbeddedFont {
    pub fn new(name: String, bytes: Vec<u8>) -> Result<Self, Invalid> {
        if name.trim().is_empty() || name.len() > 255 || name.chars().any(char::is_control) {
            return Err(Invalid::Font(
                "name must contain 1–255 printable UTF-8 bytes",
            ));
        }
        if bytes.is_empty() || bytes.len() > MAX_EMBEDDED_FONT_BYTES {
            return Err(Invalid::Font("font must contain 1 byte to 16 MiB"));
        }
        Ok(Self {
            name,
            digest: Sha256Digest::of(&bytes),
            bytes: bytes.into(),
            link: None,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn linked(
        identity: FontIdentity,
        substitute: bool,
        bytes: Vec<u8>,
    ) -> Result<Self, Invalid> {
        let mut font = Self::new(identity.family.clone(), bytes)?;
        if font.digest != identity.sha256 {
            return Err(Invalid::Font("linked font SHA-256 mismatch"));
        }
        font.link = Some(Link {
            identity,
            substitute,
        });
        Ok(font)
    }

    pub fn linked_identity(&self) -> Option<&FontIdentity> {
        self.link.as_ref().map(|link| &link.identity)
    }

    pub fn is_substitute(&self) -> bool {
        self.link.as_ref().is_some_and(|link| link.substitute)
    }

    pub fn discard_local_bytes(&mut self) {
        if self.link.is_some() {
            self.bytes = Arc::default();
        }
    }

    pub fn digest(&self) -> &Sha256Digest {
        &self.digest
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl Serialize for EmbeddedFont {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(link) = &self.link {
            return link.serialize(serializer);
        }
        #[derive(Serialize)]
        struct Asset<'a> {
            name: &'a str,
            data: String,
        }

        Asset {
            name: self.name(),
            data: STANDARD.encode(self.bytes()),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for EmbeddedFont {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Asset {
            name: String,
            data: String,
        }

        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Source {
            Data(Asset),
            Local(Link),
        }
        let asset = match Source::deserialize(deserializer)? {
            Source::Data(asset) => asset,
            Source::Local(link) => {
                let id = &link.identity;
                if id.family.trim().is_empty()
                    || id.family.len() > 255
                    || id.family.chars().any(char::is_control)
                    || !(1..=1000).contains(&id.weight)
                {
                    return Err(D::Error::custom("invalid workstation font identity"));
                }
                return Ok(Self {
                    name: id.family.clone(),
                    digest: id.sha256.clone(),
                    link: Some(link),
                    bytes: Arc::default(),
                });
            }
        };
        if asset.data.len() > MAX_EMBEDDED_FONT_BYTES.div_ceil(3) * 4 {
            return Err(D::Error::custom("embedded font exceeds 16 MiB"));
        }
        let bytes = STANDARD.decode(asset.data).map_err(D::Error::custom)?;
        Self::new(asset.name, bytes).map_err(D::Error::custom)
    }
}

impl Template {
    pub(crate) fn validate_spans(&self, id: &str, spans: &[TextSpan]) -> Result<(), Invalid> {
        let invalid = |reason| Invalid::RichText {
            element: id.into(),
            reason,
        };
        if self.schema_version < crate::RICH_TEXT_SCHEMA_VERSION {
            return Err(invalid("requires template schema 4"));
        }
        if spans.is_empty()
            || spans.len() > 128
            || spans.iter().map(|s| s.text.len()).sum::<usize>() > 16 * 1024
        {
            return Err(invalid("use 1–128 runs and at most 16 KiB per line"));
        }
        let mut faces = BTreeSet::new();
        for span in spans {
            if span.text.is_empty()
                || span
                    .text
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            {
                return Err(invalid("each run must contain single-line text"));
            }
            if let Some(digest) = &span.font {
                if !self.fonts.contains_key(digest) {
                    return Err(invalid("embed the selected run font before use"));
                }
                faces.insert(digest);
            }
        }
        if faces.len() > MAX_FONT_CHAIN {
            return Err(invalid("use at most eight distinct run fonts"));
        }
        Ok(())
    }

    fn has_typography(&self) -> bool {
        !self.fonts.is_empty()
            || self
                .elements
                .iter()
                .any(|el| matches!(el.content, Content::ShapedText { .. }))
    }

    pub(crate) fn validate_typography(&self) -> Result<(), Invalid> {
        if self.schema_version == SCHEMA_VERSION && self.has_typography() {
            return Err(Invalid::TypographySchema);
        }
        let mut bytes = 0;
        if self.font_uses.len() > 4096
            || self.fonts.values().filter(|f| f.link.is_some()).count() > 32
        {
            return Err(Invalid::Font("too many font references"));
        }
        for (digest, font) in &self.fonts {
            if digest != font.digest() {
                return Err(Invalid::Font("font data does not match its SHA-256 key"));
            }
            bytes += font.bytes().len();
            if bytes > MAX_EMBEDDED_FONT_BYTES {
                return Err(Invalid::Font("total embedded fonts exceed 16 MiB"));
            }
        }
        Ok(())
    }
}
