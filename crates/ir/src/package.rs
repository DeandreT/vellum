use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Invalid, Template};

/// A lowercase hex SHA-256 over the exact retained bytes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha256Digest(String);

impl Sha256Digest {
    pub fn of(bytes: &[u8]) -> Self {
        Self(format!("{:x}", Sha256::digest(bytes)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Sha256Digest {
    type Error = Invalid;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() == 64
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(Self(value))
        } else {
            Err(Invalid::Revision)
        }
    }
}

impl From<Sha256Digest> for String {
    fn from(value: Sha256Digest) -> Self {
        value.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplatePackageManifest {
    package_version: u16,
    template_schema_version: u16,
    template_sha256: Sha256Digest,
    template_bytes: usize,
}

impl TemplatePackageManifest {
    pub fn template_sha256(&self) -> &Sha256Digest {
        &self.template_sha256
    }

    pub fn template_bytes(&self) -> usize {
        self.template_bytes
    }
}

/// JSON bundle carrying the exact canonical `.vellum` bytes as a UTF-8 string.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionPackage {
    manifest: TemplatePackageManifest,
    template: String,
}

impl RevisionPackage {
    pub fn new(template: &Template) -> Result<Self, Invalid> {
        let bytes = template.canonical_json()?;
        let manifest = TemplatePackageManifest {
            package_version: 1,
            template_schema_version: template.schema_version,
            template_sha256: Sha256Digest::of(&bytes),
            template_bytes: bytes.len(),
        };
        let template = String::from_utf8(bytes).map_err(|_| Invalid::Revision)?;
        Ok(Self { manifest, template })
    }

    pub fn manifest(&self) -> &TemplatePackageManifest {
        &self.manifest
    }

    pub fn verify(&self) -> Result<Template, Invalid> {
        let bytes = self.template.as_bytes();
        if self.manifest.package_version != 1
            || self.manifest.template_bytes != bytes.len()
            || self.manifest.template_sha256 != Sha256Digest::of(bytes)
        {
            return Err(Invalid::Revision);
        }
        let template = Template::from_json(bytes)?;
        if self.manifest.template_schema_version != template.schema_version
            || template.canonical_json()? != bytes
        {
            return Err(Invalid::Revision);
        }
        Ok(template)
    }
}
