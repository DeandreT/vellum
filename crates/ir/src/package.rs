use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Content, Invalid, Schema, Template};

/// Ordered, read-only presentation of existing label variables. No route,
/// entitlement, value, quantity or executable expression belongs here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorForm {
    pub title: String,
    pub fields: Vec<FormField>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormField {
    pub variable: String,
    pub label: String,
}

impl OperatorForm {
    pub(crate) fn validate(&self, variables: &Schema) -> Result<(), Invalid> {
        let printable =
            |s: &str| !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control);
        if !printable(&self.title) || !(1..=128).contains(&self.fields.len()) {
            return Err(Invalid::Form("expected a printable title and 1–128 fields"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for field in &self.fields {
            if !printable(&field.label) || !printable(&field.variable) {
                return Err(Invalid::Form(
                    "field names and labels must be printable and at most 256 bytes",
                ));
            }
            if !variables.contains_key(&field.variable) || !seen.insert(&field.variable) {
                return Err(Invalid::Form(
                    "each field must name a distinct declared variable",
                ));
            }
        }
        Ok(())
    }
}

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
    // V1 allows a deliberately unavailable face with a declared fallback.
    // Form-bearing releases require a complete, portable chain.
    fn version(template: &Template) -> Result<u16, Invalid> {
        if template.operator_form.is_none() {
            return Ok(1);
        }
        let check = |style: &crate::TypographyStyle| {
            for digest in std::iter::once(&style.font).chain(&style.fallback) {
                if !template.fonts.contains_key(digest) {
                    return Err(Invalid::Font("release package is missing a declared font"));
                }
            }
            Ok(())
        };
        for element in &template.elements {
            match &element.content {
                Content::ShapedText { style, .. } | Content::RichText { style, .. } => {
                    check(style)?
                }
                Content::RepeatRows { layout } => {
                    for column in &layout.columns {
                        check(&column.style)?;
                    }
                }
                _ => {}
            }
        }
        Ok(2)
    }

    fn check_size(&self) -> Result<(), Invalid> {
        if self.manifest.package_version == 2 && serde_json::to_vec(self)?.len() > 2 * 1024 * 1024 {
            return Err(Invalid::Form("release package exceeds 2 MiB"));
        }
        Ok(())
    }

    pub fn new(template: &Template) -> Result<Self, Invalid> {
        let bytes = template.canonical_json()?;
        let manifest = TemplatePackageManifest {
            package_version: Self::version(template)?,
            template_schema_version: template.schema_version,
            template_sha256: Sha256Digest::of(&bytes),
            template_bytes: bytes.len(),
        };
        let template = String::from_utf8(bytes).map_err(|_| Invalid::Revision)?;
        let package = Self { manifest, template };
        package.check_size()?;
        Ok(package)
    }

    pub fn manifest(&self) -> &TemplatePackageManifest {
        &self.manifest
    }

    pub fn verify(&self) -> Result<Template, Invalid> {
        let bytes = self.template.as_bytes();
        if !matches!(self.manifest.package_version, 1 | 2)
            || self.manifest.template_bytes != bytes.len()
            || self.manifest.template_sha256 != Sha256Digest::of(bytes)
        {
            return Err(Invalid::Revision);
        }
        self.check_size()?;
        let template = Template::from_json(bytes)?;
        if self.manifest.package_version != Self::version(&template)?
            || self.manifest.template_schema_version != template.schema_version
            || template.canonical_json()? != bytes
        {
            return Err(Invalid::Revision);
        }
        Ok(template)
    }

    /// Resolve a previously retained release, never a current library entry.
    pub fn reopen(bytes: &[u8], expected: &Sha256Digest) -> Result<Template, Invalid> {
        if Sha256Digest::of(bytes) != *expected {
            return Err(Invalid::Revision);
        }
        let package: Self = serde_json::from_slice(bytes)?;
        if serde_json::to_vec(&package)? != bytes {
            return Err(Invalid::Revision);
        }
        package.verify()
    }
}
