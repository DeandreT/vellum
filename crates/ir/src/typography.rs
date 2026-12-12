use std::{collections::BTreeSet, sync::Arc};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    Align, Content, Invalid, Length, SCHEMA_VERSION, Sha256Digest, TYPOGRAPHY_SCHEMA_VERSION,
    Template,
};

pub const MAX_EMBEDDED_FONT_BYTES: usize = 16 * 1024 * 1024;
const MAX_FONT_CHAIN: usize = 8;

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

/// The exact single-face font file, independent of paths and host font discovery.
#[derive(Clone, PartialEq, Eq)]
pub struct EmbeddedFont {
    name: String,
    digest: Sha256Digest,
    bytes: Arc<[u8]>,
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
        })
    }

    pub fn name(&self) -> &str {
        &self.name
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

        let asset = Asset::deserialize(deserializer)?;
        if asset.data.len() > MAX_EMBEDDED_FONT_BYTES.div_ceil(3) * 4 {
            return Err(D::Error::custom("embedded font exceeds 16 MiB"));
        }
        let bytes = STANDARD.decode(asset.data).map_err(D::Error::custom)?;
        Self::new(asset.name, bytes).map_err(D::Error::custom)
    }
}

impl Template {
    fn has_typography(&self) -> bool {
        !self.fonts.is_empty()
            || self
                .elements
                .iter()
                .any(|el| matches!(el.content, Content::ShapedText { .. }))
    }

    pub(crate) fn validate_typography(&self) -> Result<(), Invalid> {
        match self.schema_version {
            SCHEMA_VERSION if self.has_typography() => return Err(Invalid::TypographySchema),
            SCHEMA_VERSION | TYPOGRAPHY_SCHEMA_VERSION => {}
            version => return Err(Invalid::SchemaVersion(version)),
        }
        let mut bytes = 0;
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
