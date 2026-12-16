//! Single-sheet text merges with a file-selection form. Neither the source
//! directory nor the button's document path is a resource to resolve.
use std::collections::BTreeMap;

use ir::{
    Content, Expr, FormField, OperatorForm, Record, Sha256Digest, Template, Value, ValueType,
    Variable,
};
use roxmltree::{Document, Node};

use super::{Reader, Result, invalid, require};
use crate::{
    FontMap, FormatError, Imported, InputFormat,
    ingest::{Builder, bounds, text_style},
    migration::{EXTERNAL_MERGE, REQUIRED_FONT},
};

#[cfg(test)]
mod tests;

fn unsupported(message: &str) -> FormatError {
    FormatError::parse(InputFormat::Btw, "operator form", message)
}

fn printable(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

/// Session-only replacement for a file selector. The caller supplies complete
/// local records keyed by mapped variable name, never paths or native actions.
/// Replace this snapshot on every remap, even if the resulting schema is equal.
#[derive(Clone, PartialEq)]
pub struct BtwFormSources {
    template: Sha256Digest,
    revision: Sha256Digest,
    selector: String,
    sources: Vec<(String, Vec<Record>)>,
}

impl std::fmt::Debug for BtwFormSources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BtwFormSources")
            .field("source_count", &self.sources.len())
            .finish_non_exhaustive()
    }
}

impl BtwFormSources {
    /// Build one immutable selection list from the resolved template and
    /// explicitly labelled row sets. No choice is selected by default.
    pub fn new(template: &Template, choices: Vec<(String, Vec<Record>)>) -> Result<Self> {
        let Some([field]) = template
            .operator_form
            .as_ref()
            .map(|form| form.fields.as_slice())
        else {
            return Err(unsupported("Choose a mapped form with one file selector."));
        };
        let selector = &field.variable;
        if !(2..=65).contains(&template.variables.len())
            || !matches!(
                template.variables.get(selector),
                Some(Variable {
                    kind: ValueType::Text,
                    default: None
                })
            )
            || template.variables.iter().any(|(name, v)| {
                !printable(name)
                    || v.default.is_some()
                    || !matches!(v.kind, ValueType::Text | ValueType::Integer)
            })
        {
            return Err(unsupported(
                "Map one required text selector and 1–64 required text or integer columns without defaults.",
            ));
        }
        if !(1..=64).contains(&choices.len()) {
            return Err(unsupported(
                "Supply 1–64 explicitly labelled local datasets.",
            ));
        }
        let digest = ir::RevisionPackage::new(template)?
            .manifest()
            .template_sha256()
            .clone();
        // The template fixes column order and types. Length framing keeps
        // adjacent strings and row boundaries distinct without retaining JSON.
        let mut bytes = digest.as_str().as_bytes().to_vec();
        let mut labels = std::collections::BTreeSet::new();
        let mut remaining = crate::pdf::MAX_BATCH_RECORDS;
        for (label, rows) in &choices {
            if !printable(label) || label.trim() != label || !labels.insert(label.to_lowercase()) {
                return Err(unsupported(
                    "Use distinct nonblank dataset labels up to 256 bytes without surrounding spaces.",
                ));
            }
            if rows.is_empty() || rows.len() > remaining {
                return Err(unsupported(
                    "Supply at least one row per dataset and at most 4096 rows in total.",
                ));
            }
            remaining -= rows.len();
            bytes.extend_from_slice(&(label.len() as u64).to_le_bytes());
            bytes.extend_from_slice(label.as_bytes());
            bytes.extend_from_slice(&(rows.len() as u64).to_le_bytes());
            for row in rows {
                if row.contains_key(selector) {
                    return Err(unsupported(
                        "Remove the selector column. The selected dataset supplies it.",
                    ));
                }
                if row.len() != template.variables.len() - 1 {
                    return Err(unsupported(
                        "Each row must supply exactly the mapped columns, excluding the selector.",
                    ));
                }
                for (name, value) in row {
                    if template.variables.get(name).map(|v| v.kind) != Some(value.kind()) {
                        return Err(unsupported(
                            "A row has an unknown column or the wrong type. Check the current field mapping.",
                        ));
                    }
                    match value {
                        Value::Text(text) if text.len() <= 1_000_000 => {
                            bytes.extend_from_slice(&(text.len() as u64).to_le_bytes());
                            bytes.extend_from_slice(text.as_bytes());
                        }
                        Value::Integer(n) => bytes.extend_from_slice(&n.to_le_bytes()),
                        _ => {
                            return Err(unsupported(
                                "Supply integers or text values of at most 1,000,000 bytes.",
                            ));
                        }
                    }
                    if bytes.len() > crate::MAX_INPUT_BYTES {
                        return Err(FormatError::InputTooLarge);
                    }
                }
            }
        }
        Ok(Self {
            template: digest,
            revision: Sha256Digest::of(&bytes),
            selector: selector.clone(),
            sources: choices,
        })
    }

    pub fn revision(&self) -> &Sha256Digest {
        &self.revision
    }

    pub fn choices(&self) -> impl Iterator<Item = &str> {
        self.sources.iter().map(|(label, _)| label.as_str())
    }

    /// Move the untagged inputs out for explicit replacement or addition.
    /// Construct a fresh snapshot and select again before previewing any row.
    pub fn into_choices(self) -> Vec<(String, Vec<Record>)> {
        self.sources
    }

    /// The caller discards previous preview/output before selection. A stale
    /// template or choice list yields no rows and never falls back to a default.
    pub fn select(
        &self,
        template: &Template,
        revision: &Sha256Digest,
        choice: &str,
    ) -> Result<Vec<Record>> {
        if revision != &self.revision
            || ir::RevisionPackage::new(template)?
                .manifest()
                .template_sha256()
                != &self.template
        {
            return Err(unsupported(
                "The design or local data changed. Reload the mapped datasets and select again.",
            ));
        }
        let (label, rows) = self
            .sources
            .iter()
            .find(|(label, _)| label == choice)
            .ok_or_else(|| unsupported("Select an exact label from the current local datasets."))?;
        let mut selected = rows.clone();
        for row in &mut selected {
            row.insert(self.selector.clone(), Value::Text(label.clone()));
        }
        Ok(selected)
    }
}

// Optional driver sections precede the database record. Never use the first
// match when an opaque block contains a second candidate.
fn section(r: &mut Reader<'_>, marker: &[u8]) -> Result<()> {
    let mut matches =
        r.0.windows(marker.len())
            .enumerate()
            .filter(|(_, w)| *w == marker);
    let (offset, _) = matches.next().ok_or_else(invalid)?;
    require(matches.next().is_none())?;
    r.take(offset)?;
    Ok(())
}

fn child<'a, 'd>(parent: Node<'a, 'd>, name: &str) -> Result<Node<'a, 'd>> {
    let mut nodes = parent.children().filter(|n| n.has_tag_name(name));
    let node = nodes.next().ok_or_else(invalid)?;
    require(nodes.next().is_none())?;
    Ok(node)
}

struct Merge {
    table: String,
    columns: BTreeMap<String, ValueType>,
}

fn schema(xml: &str) -> Result<Merge> {
    let doc = Document::parse(xml).map_err(|_| invalid())?;
    let root = doc.root_element();
    require(root.has_tag_name("DatabaseSetup"))?;
    let connection = child(child(root, "DatabaseConnections")?, "DatabaseConnection")?;
    let table = child(child(root, "RecordSets")?, "RecordSet")?;
    let name = table.attribute("Name").ok_or_else(invalid)?;
    let query = child(table, "SelectCommand")?;
    if !printable(name)
        || connection.attribute("Type") != Some("TextFile")
        || connection.attribute("Name").is_none()
        || connection.attribute("Name") != table.attribute("Connection")
        || table.attribute("Primary") != Some("true")
        || query.attribute("Custom") != Some("false")
        || query.text() != Some(format!("SELECT * FROM [{name}]").as_str())
    {
        return Err(unsupported(
            "Export a single unfiltered text table and map its columns to local rows.",
        ));
    }
    let mut columns = BTreeMap::new();
    let prefix = format!("[{name}].[{name}].[");
    for field in child(table, "LastKnownSchema")?
        .children()
        .filter(Node::is_element)
    {
        require(field.has_tag_name("Field"))?;
        let column = field
            .attribute("Name")
            .and_then(|s| s.strip_prefix(&prefix))
            .and_then(|s| s.strip_suffix(']'))
            .ok_or_else(invalid)?;
        let kind = match field.attribute("Type") {
            Some("String") => ValueType::Text,
            Some("Int32") => ValueType::Integer,
            _ => {
                return Err(unsupported(
                    "Convert the source column to text or an integer before mapping.",
                ));
            }
        };
        require(printable(column) && columns.insert(column.to_owned(), kind).is_none())?;
    }
    require(!columns.is_empty())?;
    Ok(Merge {
        table: name.to_owned(),
        columns,
    })
}

fn page(r: &mut Reader<'_>) -> Result<(Merge, f64, f64)> {
    section(r, b"\xff\xff\x02\0\0\0\x01\0\0\0\xff\xfe\xff")?;
    r.take(10)?;
    let merge = schema(&r.string()?)?;
    r.expect(&[0; 4])?;
    r.expect(b"\xff\xff\0\0\xff\xff\x01\0\0\0")?;
    let (width, height) = (r.mils()?, r.mils()?);
    r.expect(&[0; 20])?;
    require(width > 0. && height > 0. && r.mils()? == width && r.mils()? == height)?;
    require(r.dword()? == 1 && r.dword()? == 1)?;
    Ok((merge, width, height))
}

fn source_options(r: &mut Reader<'_>, name: &str) -> Result<()> {
    require(r.string()? == name && r.dword()? == 0 && r.string()?.is_empty() && r.dword()? == 1)?;
    require(r.string()? == "1" && r.string()? == "999999" && r.string()? == "1")?;
    if r.dword()? != 0 {
        return Err(unsupported(
            "Resolve serialization before mapping the form's data sources.",
        ));
    }
    require(r.dword()? == 1)?;
    r.expect(&[0; 24])?;
    require(r.dword()? == 1)?;
    // Fixed input-mask and validation options, then the event list.
    r.take(446)?;
    require(r.word()? == u16::MAX && r.word()? == 3)?;
    for event in ["OnProcessData", "OnPostSerialize", "Functions and Subs"] {
        r.empty_event(event)?;
    }
    r.take(521)?;
    require(r.string()? == "(???) ???-????" && r.string()?.is_empty())?;
    r.expect(&[255; 4])
}

fn named_source(r: &mut Reader<'_>) -> Result<String> {
    let mut marker = b"\xff\xfe\xff\x19".to_vec();
    marker.extend(
        "Procedures for All Events"
            .encode_utf16()
            .flat_map(u16::to_le_bytes),
    );
    section(r, &marker)?;
    r.empty_event("Procedures for All Events")?;
    r.empty_event("Functions and Subs")?;
    r.expect(&[255; 2])?;
    require(r.string()?.is_empty() && r.dword()? == 0)?;
    r.expect(&[255; 4])?;
    r.expect(b"\0\0\xff\xff\x01\0")?;
    let name = r.string()?;
    require(printable(&name) && r.word()? == 0x8003)?;
    source_options(r, &name)?;
    r.string()?; // design preview, never a default or a path to open
    require(r.byte()? == 0 && r.string()?.is_empty())?;
    r.expect(&[255; 4])?;
    r.expect(b"\x05\0\0\0\0\0\x01\0\0\x02\0\0\0")?;
    Ok(name)
}

struct Object {
    x: f64,
    y: f64,
    name: String,
}

fn object(r: &mut Reader<'_>) -> Result<Object> {
    let (x, y) = (r.mils()?, r.mils()?);
    r.expect(&[0; 12])?; // no offsets or rotation
    r.string()?; // selected editor page
    require(r.string()?.is_empty() && r.byte()? == 1 && r.string()?.is_empty())?;
    if r.dword()? != 0 || !r.string()?.is_empty() {
        return Err(unsupported(
            "Resolve conditional visibility before importing the form.",
        ));
    }
    r.expect(&[0, 1, 0])?; // top-left anchor
    r.expect(&[0; 21])?;
    let name = r.string()?;
    require(printable(&name))?;
    r.take(16)?; // layer identifier
    r.expect(&[0, 255, 255])?;
    Ok(Object { x, y, name })
}

fn database_field(r: &mut Reader<'_>, merge: &Merge, b: &mut Builder) -> Result<Expr> {
    require(r.string()? == merge.table && r.string()? == merge.table)?;
    let field = r.string()?;
    let kind = *merge.columns.get(&field).ok_or_else(|| unsupported(
        "A linked field is missing from the table schema. Refresh the source fields before importing."
    ))?;
    for _ in 0..4 {
        require(r.string()?.is_empty())?;
    }
    r.expect(&[0, 1, 255, 255, 1])?;
    r.string()?; // cached design text
    require(r.byte()? == 1)?;
    b.template.variables.insert(
        field.clone(),
        Variable {
            kind,
            default: None,
        },
    );
    Ok(Expr::Field(field))
}

fn expression(r: &mut Reader<'_>, merge: &Merge, b: &mut Builder, first: bool) -> Result<Expr> {
    require(r.byte()? <= 1)?;
    r.string()?;
    require(r.dword()? <= 1)?;
    let count = r.word()?;
    require((1..=32).contains(&count))?;
    let mut parts = Vec::new();
    for index in 0..count {
        let linked = if first && index == 0 {
            require(r.class()? == b"InputFileDs")?;
            true
        } else {
            match r.word()? {
                0x8014 => true,
                0x8003 => false,
                _ => {
                    return Err(unsupported(
                        "Use only linked fields and literal text in merged objects.",
                    ));
                }
            }
        };
        source_options(r, "")?;
        parts.push(if linked {
            database_field(r, merge, b)?
        } else {
            let literal = r.string()?;
            require(r.byte()? == 1 && r.string()? == literal)?;
            Expr::Literal(literal)
        });
        r.expect(&[255; 2])?;
        require(r.string()?.is_empty())?;
        r.expect(&[0, 0, 255, 255])?;
    }
    r.expect(&[255; 6])?;
    Ok(if parts.len() == 1 {
        parts.remove(0)
    } else {
        Expr::Concat(parts)
    })
}

fn design(
    r: &mut Reader<'_>,
    merge: &Merge,
    b: &mut Builder,
    fonts: &FontMap,
    width: f64,
) -> Result<()> {
    let count = r.word()?;
    require((1..=256).contains(&count))?;
    for index in 0..count {
        if index == 0 {
            require(r.class()? == b"TextData")?;
        } else {
            require(r.word()? == 0x8012)?;
        }
        let pos = object(r)?;
        let value = expression(r, merge, b, index == 0)?;
        let mut style_data = Reader(r.take(540)?);
        require(style_data.dword()? == 0)?;
        style_data.take(86)?;
        let size = -f64::from(style_data.dword()? as i32) * 25.4 / 1440.;
        require(size > 0. && pos.x >= 0. && pos.x < width)?;
        style_data.expect(&[0; 12])?;
        let mut style = text_style(size)?;
        let weight = style_data.dword()?;
        style.bold = match weight {
            400 => false,
            700 | 900 => true,
            _ => return Err(invalid()),
        };
        style_data.expect(&[0; 3])?;
        style_data.take(5)?;
        let face = style_data.take(64)?;
        let end = face
            .chunks_exact(2)
            .position(|pair| pair == [0, 0])
            .unwrap_or(32);
        let family = super::utf16(&face[..end * 2])?;
        require(printable(&family))?;
        let key = super::face_key(fonts, &family, weight == 700);
        b.font_use(
            &pos.name,
            &family,
            weight as u16,
            false,
            fonts.get(key),
            false,
        );
        let content = if matches!(fonts.get(key), Some(crate::FontTarget::Embedded(_))) {
            Content::ShapedText {
                value,
                style: ir::TypographyStyle {
                    font: super::embedded_font(b, fonts, key)?,
                    fallback: vec![],
                    size: style.size,
                    align: style.align,
                    direction: ir::TextDirection::Auto,
                    overflow: ir::TextOverflow::Error,
                },
            }
        } else {
            if !matches!(fonts.get(key), Some(crate::FontTarget::Monospace)) {
                b.migration_blocker(
                    REQUIRED_FONT,
                    &pos.name,
                    format!("Map font {family:?} to \"monospace\" before import."),
                );
            } else {
                b.warn(
                    "migration_font_mapped",
                    &pos.name,
                    format!("Mapped {family:?} to monospace. Review text fit with local rows."),
                );
            }
            Content::Field { value, style }
        };
        // Single-line field widths depend on the supplied row. Bound them by
        // the sheet rather than measuring the cached preview as label content.
        b.push(bounds(pos.x, pos.y, width - pos.x, size * 1.2)?, content)
            .name = pos.name;
        let errors = r.string()?;
        require(errors.starts_with("<ErrorHandling>") && errors.ends_with("</ErrorHandling>\n"))?;
        r.expect(&[255; 2])?;
    }
    require(r.word()? == count)?;
    let mut prior = 1;
    for _ in 0..count {
        let id = r.word()?;
        if !(prior < id && id < 0x8000) {
            return Err(unsupported(
                "Use one layer in source order for the merged text objects.",
            ));
        }
        prior = id;
    }
    r.expect(&[255; 6])?;
    r.take(26)?;
    require(r.class()? == b"BackgroundData")?;
    Ok(())
}

fn control(r: &mut Reader<'_>, class: &[u8]) -> Result<String> {
    require(r.class()? == class)?;
    let name = object(r)?.name;
    r.take(113)?; // dimensions and display font
    r.string()?; // display point size
    r.expect(&[255; 2])?;
    r.take(20)?;
    r.expect(&[255; 2])?;
    Ok(name)
}

// Recognize only the file override followed by a return to the same form.
// The XML is discarded here; no action, pathname or command enters the IR.
fn button(xml: &str, selector: &str, dialog: &str) -> Result<()> {
    let doc = Document::parse(xml).map_err(|_| invalid())?;
    let root = doc.root_element();
    require(root.has_tag_name("ProcessFile"))?;
    let outer = child(child(root, "ActionGroup")?, "Actions")?;
    let inner = child(child(outer, "ActionGroup")?, "Actions")?;
    let mut actions = inner.children().filter(Node::is_element);
    let print = actions.next().ok_or_else(invalid)?;
    let show = actions.next().ok_or_else(invalid)?;
    let target = format!("%{selector}%");
    if !print.has_tag_name("PrintAction")
        || !show.has_tag_name("ShowFormAction")
        || actions.next().is_some()
        || outer.children().filter(Node::is_element).count() != 1
        || child(child(print, "RecordSets")?, "FileTarget")?.attribute("Path")
            != Some(target.as_str())
        || child(child(show, "FormName")?, "Value")?.text() != Some(dialog)
        || root
            .descendants()
            .filter(Node::is_element)
            .any(|n| match n.tag_name().name() {
                "PrintAction" => n != print,
                "ShowFormAction" => n != show,
                "ProcessFile"
                | "ActionGroup"
                | "Actions"
                | "DocumentFile"
                | "FileSystem.System"
                | "RecordSets"
                | "FileTarget"
                | "PrintToFileFolder"
                | "FileSystem.Temporary"
                | "FormName"
                | "Value"
                | "IsPrinting"
                | "IsPrintPreview" => false,
                _ => true,
            })
    {
        return Err(unsupported(
            "Remove custom button actions or resolve the file selector and return form before importing.",
        ));
    }
    Ok(())
}

fn dropdown(r: &mut Reader<'_>) -> Result<String> {
    let name = control(r, b"DropdownControlData")?;
    require(r.dword()? == 1 && r.string()? == name)?;
    r.take(16)?; // control identifier
    r.take(21)?;
    require(r.string()?.is_empty() && r.word()? == 0 && r.string()? == "None")?;
    r.expect(&[1, 0, 0, 0, 0, 0, 0, 255, 255])?;
    r.take(5)?;
    require(r.string()?.is_empty())?;
    r.take(19)?;
    // Empty query and list sources; choices are supplied by a file picker.
    for count in [8, 7] {
        for _ in 0..count {
            require(r.string()?.is_empty())?;
        }
        r.expect(&[0, 1, 255, 255])?;
    }
    if r.string()?.trim().is_empty() || r.string()? != "*.*" {
        return Err(unsupported(
            "Use an unfiltered file selector and supply local rows for each choice.",
        ));
    }
    r.expect(&[1, 1])?;
    require(r.string()?.is_empty() && r.dword()? == 0)?;
    r.expect(&[255; 2])?;
    r.take(43)?;
    r.expect(&[255; 2])?;
    Ok(name)
}

fn form(r: &mut Reader<'_>, selector: String, b: &mut Builder) -> Result<()> {
    section(r, b"\xff\xff\x01\0\0\0\x04\0\xff\xff\x01\0\x0a\0DialogData")?;
    r.take(8)?;
    let dialog = control(r, b"DialogData")?;
    let title = r.string()?;
    require(printable(&title))?;
    r.take(47)?;
    r.expect(&[255; 2])?;
    let action = control(r, b"ButtonControlData")?;
    r.take(25)?;
    require(r.string()?.is_empty() && r.word()? == 0 && r.string()? == "None")?;
    r.expect(&[1, 0, 0, 1, 0, 0, 0])?;
    r.take(32)?;
    button(&r.string()?, &selector, &dialog)?;
    r.expect(&[255; 2])?;
    r.string()?; // button caption
    r.take(5)?;
    let list = dropdown(r)?;
    control(r, b"TextControlData")?;
    let label = r.string()?;
    require(printable(&label) && r.dword()? == 0 && r.byte()? == 1 && r.string()? == list)?;
    require(r.dword()? == 0 && r.word()? == u16::MAX && r.word()? == 4)?;
    let mut ids = std::collections::BTreeSet::new();
    for _ in 0..4 {
        require(ids.insert(r.word()?))?;
    }
    r.expect(&[255; 4])?;
    require(!b.template.variables.is_empty() && !b.template.variables.contains_key(&selector))?;
    b.template.variables.insert(
        selector.clone(),
        Variable {
            kind: ValueType::Text,
            default: None,
        },
    );
    b.template.operator_form = Some(OperatorForm {
        title,
        fields: vec![FormField {
            variable: selector.clone(),
            label,
        }],
    });
    b.migration_blocker(EXTERNAL_MERGE, &selector,
        "Map the selector and every merge field. Supply local rows from each chosen dataset with a nonblank source tag.");
    b.warn("btw_inert_selector", action, format!(
        "Map {selector} to explicitly labelled local row sets to select a dataset. In manual rows it is only a tag. No original directory, file switch, button, print or reopen action runs."
    ));
    Ok(())
}

fn document_events(r: &mut Reader<'_>) -> Result<()> {
    let mut marker = b"\x0a\0\xff\xfe\xff\x0f".to_vec();
    marker.extend("OnPrintJobStart".encode_utf16().flat_map(u16::to_le_bytes));
    section(r, &marker)?;
    require(r.word()? == 10)?;
    r.empty_event("OnPrintJobStart")?;
    r.empty_event("OnOpen")?;
    require(r.string()? == "OnPrintJobCancel" && r.word()? == 0x8005)?;
    // The default cancellation handler delegates to the empty end event.
    require(matches!(r.string()?.as_str(), "" | "Call OnPrintJobEnd"))?;
    r.expect(&[255; 2])?;
    for name in [
        "OnSerialize",
        "OnPrintJobEnd",
        "OnClose",
        "OnSave",
        "OnNewRecord",
        "Functions and Subs",
        "OnIdenticalCopies",
    ] {
        r.empty_event(name)?;
    }
    require(r.0.ends_with(
        b"\xff\xfe\xff\0\0\0\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\0\0\0\0\xff\xff\x01",
    ))
}

pub(super) fn import(body: &[u8], fonts: &FontMap) -> Result<Imported> {
    let mut r = Reader(body);
    r.string()?;
    require(r.string()? == "idbtlf")?;
    let (merge, width, height) = page(&mut r)?;
    let selector = named_source(&mut r)?;
    require(r.dword()? == 1)?;
    let name = r.string()?;
    require(printable(&name) && r.dword()? == 1 && r.string()?.is_empty() && r.dword()? == 0)?;
    r.expect(&[1, 2, 0, 0, 0])?;
    let mut builder = Builder::new(InputFormat::Btw, &name, width, height)?;
    design(&mut r, &merge, &mut builder, fonts, width)?;
    form(&mut r, selector, &mut builder).map_err(|_| unsupported(
        "Check the file dropdown, its linked prompt and the button. Only one selector and a file override returning to the same form can be converted to local rows."
    ))?;
    document_events(&mut r).map_err(|_| {
        unsupported("Remove custom document events and confirm the form archive is complete.")
    })?;
    builder.template.validate()?;
    Ok(builder.finish())
}
