//! Read-only compatibility checks. Candidate faces never enter the import map.
use std::{
    collections::BTreeMap,
    fmt,
    io::{self, Write},
    path::{Path, PathBuf},
};

use clap::Args;
use formats::{FontMap, FontTarget, ImportMappings, InputFormat, Preflight, workstation};
use ir::FontIdentity;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, Visitor},
};

use super::Source;
use crate::{Result, is_package, json_file, load_template, read, stdout};

#[derive(Args)]
pub(crate) struct LocalFonts {
    /// Make a local outline file available for this command only (repeatable).
    /// The file must match the mapped identity. Its bytes are never embedded.
    #[arg(long = "font-file", value_name = "FILE")]
    files: Vec<PathBuf>,
}

impl LocalFonts {
    pub(crate) fn register(&self) -> Result<Vec<FontIdentity>> {
        self.files
            .iter()
            .map(|path| {
                let bytes =
                    read(path).map_err(|_| "Cannot read --font-file; check the file and size.")?;
                Ok(workstation::register(bytes)?)
            })
            .collect()
    }
}

pub(crate) fn require_ready(template: &ir::Template) -> Result<()> {
    if !template
        .fonts
        .values()
        .any(|font| font.linked_identity().is_some())
    {
        return Ok(());
    }
    let report = formats::preflight(template);
    if report.blocked {
        return Err(format!(
            "Compatibility check refused output: {}. Run inspect --preflight for details.",
            report.blockers.join("; ")
        )
        .into());
    }
    Ok(())
}

// A later duplicate key must not replace an operator's reviewed choice.
struct Choices(FontMap);
impl<'de> Deserialize<'de> for Choices {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Names;
        impl<'de> Visitor<'de> for Names {
            type Value = Choices;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object keyed by exact source font name")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Choices, A::Error> {
                let mut fonts = FontMap::new();
                while let Some(name) = map.next_key::<String>()? {
                    if name.trim().is_empty() || fonts.contains_key(&name) {
                        return Err(A::Error::custom("use each nonempty source font name once"));
                    }
                    let choice = map.next_value()?;
                    if let FontTarget::Embedded(asset) = &choice
                        && asset.linked_identity().is_some()
                    {
                        return Err(A::Error::custom(
                            "use linked or substitute for a local identity, not embedded",
                        ));
                    }
                    fonts.insert(name, choice);
                }
                Ok(Choices(fonts))
            }
        }
        d.deserialize_map(Names)
    }
}

#[derive(Serialize)]
struct Check<'a> {
    input: String,
    #[serde(flatten)]
    report: Preflight,
    proposed: &'a BTreeMap<String, FontIdentity>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    exact_matches: Vec<&'a FontIdentity>,
}

fn face(id: &FontIdentity) -> String {
    format!(
        "{:?} {} {} SHA-256 {}",
        id.family,
        id.weight,
        if id.italic { "italic" } else { "upright" },
        id.sha256.as_str()
    )
}

impl Check<'_> {
    fn print(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "{:?}: {}",
            self.input,
            if self.report.blocked {
                "BLOCKED"
            } else {
                "READY"
            }
        )?;
        for r in &self.report.resources {
            let slot = r
                .symbol_slot
                .map(|s| format!(" U+{s:04X}"))
                .unwrap_or_default();
            writeln!(
                out,
                "  {:?}: {:?} {} {}{slot} — {} ({}) {}",
                r.object,
                r.requested,
                r.weight,
                if r.italic { "italic" } else { "upright" },
                r.status,
                r.source,
                r.message
            )?;
            if let Some(id) = &r.resolved {
                writeln!(out, "    Resolved: {}", face(id))?;
            }
        }
        for (name, id) in self.proposed {
            writeln!(out, "  Not approved for {name:?}: {}", face(id))?;
        }
        for id in &self.exact_matches {
            writeln!(out, "  Available exact match: {}", face(id))?;
        }
        for issue in &self.report.blockers {
            writeln!(out, "  Blocker: {issue}")?;
        }
        Ok(())
    }
}

fn block(report: &mut Preflight, message: impl ToString) {
    report.blocked = true;
    let message = message.to_string();
    if !report.blockers.contains(&message) {
        report.blockers.push(message);
    }
}

fn failed(error: impl ToString) -> Preflight {
    Preflight {
        blocked: true,
        resources: vec![],
        blockers: vec![error.to_string()],
    }
}

impl Source {
    fn choices(&self) -> Result<FontMap> {
        let Some(path) = &self.font_map else {
            return Ok(FontMap::new());
        };
        let data = read(path).map_err(|_| "Cannot read --font-map; check the file and size.")?;
        Ok(serde_json::from_slice::<Choices>(&data)?.0)
    }

    pub(super) fn approved_fonts(&self) -> Result<FontMap> {
        let fonts = self.choices()?;
        if !self.allow_substitutes
            && fonts
                .values()
                .any(|v| matches!(v, FontTarget::Substitute(_)))
        {
            return Err(APPROVAL.into());
        }
        Ok(fonts)
    }

    pub(super) fn check(&self, paths: &[PathBuf], strict: bool) -> Result<()> {
        let mut errors = Vec::new();
        let mut fonts = self.choices().unwrap_or_else(|e| {
            errors.push(e.to_string());
            FontMap::new()
        });
        let mut proposed = BTreeMap::new();
        if !self.allow_substitutes {
            fonts.retain(|name, target| {
                if let FontTarget::Substitute(id) = target {
                    proposed.insert(name.clone(), id.clone());
                    return false;
                }
                true
            });
            if !proposed.is_empty() {
                errors.push(APPROVAL.into());
            }
        }
        let selected = self.local.register().unwrap_or_else(|e| {
            errors.push(e.to_string());
            vec![]
        });
        let mut available = selected.clone();
        let mut bundled = Vec::new();
        if self.discover {
            match workstation::discover() {
                Ok(ids) => available.extend(ids),
                Err(e) => errors.push(e),
            }
            for weight in [400, 700] {
                bundled.push(workstation::carlito(weight)?);
            }
        }
        let mut results = Vec::new();
        for path in paths {
            let mut report = self.check_one(path, &fonts, strict).unwrap_or_else(|e| {
                if e.is::<io::Error>() {
                    failed("Cannot read input or mapping; check the files and permissions.")
                } else {
                    failed(e)
                }
            });
            for error in &errors {
                block(&mut report, error);
            }
            let exact_matches = available
                .iter()
                .filter(|id| report.resources.iter().any(|r| r.matches(id)))
                .collect();
            results.push(Check {
                input: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                report,
                proposed: &proposed,
                exact_matches,
            });
        }
        let blocked = results.iter().any(|r| r.report.blocked);
        if self.json {
            stdout(
                &serde_json::json!({"blocked":blocked,"results":results,"selected":selected,"bundled_carlito":bundled}),
            )?;
        } else {
            let mut out = io::stdout().lock();
            for check in results {
                check.print(&mut out)?;
            }
            for id in selected {
                writeln!(out, "Selected file: {}", face(&id))?;
            }
            for id in bundled {
                writeln!(
                    out,
                    "Bundled Carlito (optional substitute only): {}",
                    face(&id)
                )?;
            }
        }
        if blocked {
            return Err("Compatibility check blocked; no output files written.".into());
        }
        Ok(())
    }

    fn check_one(&self, path: &Path, fonts: &FontMap, strict: bool) -> Result<Preflight> {
        if !is_package(path) && InputFormat::from_path(path)? == InputFormat::Btw {
            let bytes = read(path).map_err(|_| "Cannot read input; check the file and size.")?;
            let mut mappings = ImportMappings {
                fonts: fonts.clone(),
                ..Default::default()
            };
            let mut errors = Vec::new();
            if let Some(path) = &self.field_map {
                match json_file(path) {
                    Ok(fields) => mappings.fields = fields,
                    Err(_) => {
                        errors.push("Check --field-map: expected source names to record keys.")
                    }
                }
            }
            if let Some(path) = &self.stock_map {
                match json_file(path) {
                    Ok(stock) => mappings.stock = Some(stock),
                    Err(_) => errors.push("Check --stock-map: expected from and to stock."),
                }
            }
            let mut report = formats::preflight_btw(&bytes, &mappings);
            for error in errors {
                block(&mut report, error);
            }
            if strict
                && !report.blocked
                && let Err(e) = self.load(path, fonts)?.0.require_conversion(true)
            {
                block(&mut report, e);
            }
            return Ok(report);
        }
        let imported = match self.load(path, fonts) {
            Ok((imported, _)) => imported,
            Err(e)
                if self.font_map.is_some()
                    && (is_package(path)
                        || InputFormat::from_path(path)? == InputFormat::Vellum) =>
            {
                let mut report = formats::preflight(&load_template(path)?);
                block(&mut report, e);
                return Ok(report);
            }
            Err(e) => return Err(e),
        };
        let mut report = imported.preflight();
        if let Err(e) = imported.require_conversion(strict) {
            block(&mut report, e);
        }
        Ok(report)
    }
}

const APPROVAL: &str =
    "Review each substitute identity, then pass --allow-substitutes with --font-map to approve it.";
