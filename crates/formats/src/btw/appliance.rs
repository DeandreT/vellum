//! Single-sheet 88634 documents backed by a delimited table. Archive references
//! are shared by classes, sources, objects and nested records.
mod data;
mod drawing;
mod face;
mod rules;
#[cfg(test)]
mod tests;

use super::{MIL, Reader, Result, embedded_font, invalid, jpeg_color, require, unsupported, utf16};
use crate::{
    FontMap, Imported, InputFormat,
    ingest::Builder,
    migration::{DYNAMIC_LAYOUT, EXTERNAL_MERGE},
};
use ir::{Expr, ValueType, Variable};
use std::collections::{BTreeMap as Tree, BTreeSet};
type Map<T> = Tree<String, T>;

fn label(r: &mut Reader<'_>) -> Result<String> {
    let s = r.string()?;
    require(!s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))?;
    Ok(s)
}

struct Archive {
    next: u16,
    classes: Tree<u16, Vec<u8>>,
    fields: Map<String>,
    sources: Tree<u16, (String, Expr)>,
    events: u16,
    screen: u16,
    number: Option<u16>,
}

impl Archive {
    fn new(columns: u16) -> Self {
        Self {
            next: columns + 18,
            classes: Tree::new(),
            fields: Map::new(),
            sources: Tree::new(),
            events: 0x8000 + columns + 12,
            screen: 0x8000 + columns + 10,
            number: None,
        }
    }
    fn allocate(&mut self, n: u16) -> Result<u16> {
        let id = self.next;
        self.next = id
            .checked_add(n)
            .filter(|v| *v < 0x8000)
            .ok_or_else(invalid)?;
        Ok(id)
    }
    fn class(&mut self, r: &mut Reader<'_>) -> Result<Vec<u8>> {
        if r.0.starts_with(&[255, 255]) {
            let class = r.class()?;
            require(class.len() <= 48 && !self.classes.values().any(|old| old == class))?;
            let tag = self.allocate(1)? | 0x8000;
            self.classes.insert(tag, class.to_vec());
            Ok(class.to_vec())
        } else {
            self.classes.get(&r.word()?).cloned().ok_or_else(invalid)
        }
    }
}

pub(super) fn import(body: &[u8], fonts: &FontMap) -> Result<Imported> {
    let mut r = Reader(body);
    let table = data::table(&mut r)?;
    let mut archive = Archive::new(table.columns.len() as u16);
    let (w, h) = data::page(&mut r, &archive)?;
    let scripts = archive.sources(&mut r, &table)?;
    r.expect(&[255, 255])?;
    let tabs = r.dword()?;
    require(matches!(tabs, 5 | 6))?;
    r.expect(&[0, 0, 1, 0, 0])?;
    if tabs == 6 {
        r.expect(&[0])?;
    }
    require(r.dword()? == tabs && r.dword()? == 1)?;
    let mut b = Builder::new(InputFormat::Btw, &label(&mut r)?, w, h)?;
    require(r.dword()? == 1 && r.string()?.is_empty() && r.dword()? == 0)?;
    r.expect(&[1, 2, 0, 0, 0])?;
    for field in archive.fields.values() {
        b.template.variables.insert(
            field.clone(),
            Variable {
                kind: ValueType::Text,
                default: None,
            },
        );
    }
    for (id, key, body) in scripts {
        let expr = rules::text(&body, &archive.fields).map_err(|_| {
            unsupported(
                &key,
                "Replace the unsupported record calculation with explicit interval assignments.",
            )
        })?;
        archive.sources.insert(id, (key, expr));
    }
    for field in b.template.variables.keys().cloned().collect::<Vec<_>>() {
        let stale = !field.starts_with(&format!("{}.", table.name));
        let note = if stale {
            "The saved table qualifier differs. Explicitly rebind this exact source; no automatic match was made."
        } else {
            "Supply the original record text including its decimal separator."
        };
        b.migration_blocker(
            EXTERNAL_MERGE,
            &field,
            format!(
                "Map {field:?} to an explicit input from the {:?} table ({} delimiter). {note}",
                table.name, table.delimiter
            ),
        );
    }
    let count = r.word()?;
    require((1..=128).contains(&count))?;
    let mut objects = Tree::new();
    let mut names = BTreeSet::new();
    for _ in 0..count {
        let class = archive.class(&mut r)?;
        let id = archive.allocate(1)?;
        let object = drawing::read(&mut r, &mut b, &mut archive, &class, fonts)?;
        require(names.insert(object.name.clone()))?;
        objects.insert(id, object);
    }
    let (order, groups) = order(&mut r, count)?;
    let layers = data::layers(&mut r, &archive.fields)?;
    let (mut moves, resets) = data::form(&mut r, &mut archive)?;
    require(r.0.is_empty())?;
    let mut ids = Tree::new();
    let mut pictures = Tree::new();
    // The editor's group tree can list the background last. The drawing
    // records are already ordered by layer and then by paint sequence.
    require(
        order
            .into_iter()
            .collect::<BTreeSet<_>>()
            .iter()
            .eq(objects.keys()),
    )?;
    let verified = !b.diagnostics.iter().any(|d| d.code == DYNAMIC_LAYOUT)
        && drawing::television::verified(&b.template, &objects, &layers, &moves);
    for (id, object) in objects {
        let visibility = layers.get(&object.layer).ok_or_else(invalid)?.clone();
        let movement = moves.remove(&object.name);
        if let Some(m) = &movement {
            object.verify_anchor(m.x, resets[&object.name])?;
        } else if let Some(frame) = object.opaque_frame()
            && let Some(covered) = pictures.insert((object.layer, frame), object.name.clone())
        {
            b.warn(
                "btw_covered_artwork",
                covered,
                format!(
                    "Covered by {:?} in the same layer. Both pictures are retained in paint order.",
                    object.name
                ),
            );
        }
        ids.insert(id, object.add(&mut b, visibility, movement)?);
    }
    require(moves.is_empty())?;
    for (i, members) in groups.iter().enumerate() {
        let mut set = BTreeSet::new();
        for member in members {
            set.extend(ids.get(member).ok_or_else(invalid)?.iter().cloned());
        }
        b.template.groups.insert(format!("Group {}", i + 1), set);
    }
    if verified {
        b.warn(
            "btw_replacement_layout",
            "Layout",
            "Carlito Bold replaces Calibri Bold. This is not original typography. Annual consumption fits four digits; power and diagonal fields fit three each. Longer values stop output.",
        );
    } else {
        b.migration_blocker(
            DYNAMIC_LAYOUT, "Layout",
            "Output requires verified text metrics and placement over the artwork. Review the editable record layout and each unsupported setting.",
        );
    }
    b.warn("btw_record_events","Layout","Only record-time values and positions are used. Editor samples, post-job resets, print quantities, printer settings and form controls do not supply record values.");
    b.template.validate()?;
    Ok(b.finish())
}

fn order(r: &mut Reader<'_>, count: u16) -> Result<(Vec<u16>, Vec<Vec<u16>>)> {
    let entries = r.word()?;
    require((1..=count).contains(&entries))?;
    let mut order = Vec::new();
    let mut groups = Vec::new();
    for _ in 0..entries {
        let id = r.word()?;
        if id == 65535 {
            require(r.word()? == 0 && r.word()? == 15)?;
            r.expect(b"ObjectDataGroup")?;
            let n = r.word()?;
            require((2..=count).contains(&n))?;
            let start = order.len();
            for _ in 0..n {
                order.push(r.word()?);
            }
            r.expect(&[255, 255])?;
            groups.push(order[start..].to_vec());
        } else {
            order.push(id);
        }
        require(order.len() <= usize::from(count))?;
    }
    require(order.len() == usize::from(count))?;
    r.expect(&[255; 6])?;
    r.take(26)?;
    Ok((order, groups))
}
