//! A native table is one layout record followed by separately positioned
//! header and detail cells. Its database configuration supplies types only.
use super::*;
use crate::{
    ingest::{bounds, mm},
    migration::EXTERNAL_MERGE,
};
use ir::{
    Content, Expr, RowColumn, RowsLayout, ShapeStyle, TextDirection, TextOverflow, TypographyStyle,
    ValueType, Variable,
};
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::BTreeMap;

fn xml(text: &str) -> Result<Document<'_>> {
    Document::parse_with_options(
        text,
        ParsingOptions {
            nodes_limit: 4096,
            ..Default::default()
        },
    )
    .map_err(|_| invalid())
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Result<Node<'a, 'i>> {
    let mut matches = node.children().filter(|n| n.has_tag_name(name));
    let found = matches.next().ok_or_else(invalid)?;
    require(matches.next().is_none())?;
    Ok(found)
}

fn inches(node: Node<'_, '_>, name: &str) -> Result<f64> {
    let value = node
        .attribute(name)
        .and_then(|v| v.strip_suffix(" in"))
        .and_then(|v| v.parse::<f64>().ok())
        .ok_or_else(invalid)?;
    require(value.is_finite() && value >= 0.)?;
    Ok(value * 25.4)
}

fn schema(records: Node<'_, '_>) -> Result<BTreeMap<String, ValueType>> {
    require(
        records.attribute("Source") == Some("Database")
            && records.attribute("Arrangement") == Some("Rows"),
    )?;
    let database = xml(records
        .attribute("DatabaseConfiguration")
        .ok_or_else(invalid)?)?;
    let set = child(child(database.root_element(), "RecordSets")?, "RecordSet")?;
    let mut columns = BTreeMap::new();
    for field in child(set, "LastKnownSchema")?
        .children()
        .filter(Node::is_element)
    {
        require(field.has_tag_name("Field"))?;
        let kind = match field.attribute("Type") {
            Some("String") => ValueType::Text,
            Some("Int32") => ValueType::Integer,
            _ => {
                return Err(unsupported(
                    "table schema",
                    "Map the column to a supported text or integer type before import.",
                ));
            }
        };
        let name = field.attribute("Name").ok_or_else(invalid)?;
        require(!name.is_empty() && columns.insert(name.into(), kind).is_none())?;
    }
    Ok(columns)
}

fn field(r: &mut Reader<'_>, table: &str, types: &mut BTreeMap<String, ValueType>) -> Result<Expr> {
    let source = r.string()?;
    let doc = xml(&source)?;
    let root = doc.root_element();
    require(
        root.has_tag_name("TableDataFieldDataSource")
            && root.attribute("TableObjectName") == Some(table)
            && root
                .children()
                .filter(Node::is_element)
                .all(|n| matches!(n.tag_name().name(), "Value" | "DbFieldName")),
    )?;
    // Value is the editor's placeholder. It is never label data.
    let binding = child(root, "DbFieldName")?;
    let attr = |key: &str| {
        binding
            .attribute(key)
            .filter(|v| !v.is_empty() && !v.contains(['[', ']']))
            .ok_or_else(invalid)
    };
    let column = attr("ColumnName")?;
    let key = format!(
        "[{}].[{}].[{column}]",
        attr("RecordSetName")?,
        attr("TableName")?
    );
    let column_type = types.remove(&key).ok_or_else(|| {
        unsupported(
            "table field",
            "The field and saved schema disagree. Refresh the source schema before importing.",
        )
    })?;
    Ok(Expr::RowField {
        column: column.into(),
        column_type,
    })
}

struct Cell {
    pos: objects::Position,
    value: Expr,
    face: objects::Face,
}

impl Cell {
    fn style(
        &self,
        b: &mut Builder,
        fonts: &FontMap,
        overflow: TextOverflow,
    ) -> Result<TypographyStyle> {
        let family = &self.face.family;
        let key = super::face_key(fonts, family, self.face.style.bold);
        let target = fonts
            .get(key)
            .filter(|f| matches!(f, crate::FontTarget::Embedded(_)));
        b.font_use(
            &self.pos.name,
            family,
            if self.face.style.bold { 700 } else { 400 },
            false,
            target,
            false,
        );
        let font = if target.is_some() {
            embedded_font(b, fonts, key)?
        } else {
            b.migration_blocker(
                crate::migration::REQUIRED_FONT,
                &self.pos.name,
                format!("Select an outline face for {family:?} before converting the table."),
            );
            ir::Sha256Digest::of(family.as_bytes())
        };
        Ok(TypographyStyle {
            size: self.face.style.size,
            align: self.face.style.align,
            direction: TextDirection::Auto,
            overflow,
            font,
            fallback: vec![],
        })
    }
}

fn cell(
    r: &mut Reader<'_>,
    name: &str,
    row: u32,
    col: u32,
    types: &mut BTreeMap<String, ValueType>,
    ids: &[u16],
) -> Result<Cell> {
    if row == 0 && col == 0 {
        require(r.class()? == b"TextData")?;
    } else {
        require(r.word()? == (0x8000 | (ids[1] - 1)))?;
    }
    let pos = objects::Position::read(r)?;
    require(pos.rotation == ir::Rotation::None && pos.anchor == 0)?;
    require(r.byte()? == 1 && r.string()? == name && r.dword()? == row && r.dword()? == col)?;
    r.expect(&[255, 255, 0])?;
    require(r.string()?.is_empty() && r.dword()? == 0 && r.word()? == 1)?;
    let value = if row == 0 {
        r.expect(&[3, 128])?;
        Expr::Literal(objects::source(r, false)?)
    } else {
        if col == 0 {
            require(r.class()? == b"TableDataFieldDs")?;
        } else {
            // The data source class is introduced by the first detail cell.
            require(r.word()? == (0x8000 | (ids[2] + 1)))?;
        }
        field(r, name, types)?
    };
    let copy = if let Expr::Literal(s) = &value {
        Some(s.as_str())
    } else {
        None
    };
    let face = objects::face(r, copy)?;
    r.expect(&[255, 255])?;
    Ok(Cell { pos, value, face })
}

pub(super) fn read(
    r: &mut Reader<'_>,
    b: &mut Builder,
    fonts: &FontMap,
    ids: &[u16],
) -> Result<()> {
    require(r.class()? == b"TableData" && r.dword()? == 1 && r.string()? == "Embedded.xml")?;
    let size = match r.byte()? {
        255 => usize::from(r.word()?),
        n => usize::from(n),
    };
    let doc = xml(std::str::from_utf8(r.take(size)?).map_err(|_| invalid())?)?;
    require(
        doc.root_element()
            .children()
            .filter(Node::is_element)
            .count()
            == 1,
    )?;
    let table = child(doc.root_element(), "Table")?;
    require(
        table.attribute("ConditionalPrintType") == Some("Always")
            && table.attribute("AutoHeight") == Some("true"),
    )?;
    let name = table
        .attribute("Name")
        .filter(|n| !n.is_empty())
        .ok_or_else(invalid)?;
    let (x, y, width, max_height) = (
        inches(table, "Position.X")?,
        inches(table, "Position.Y")?,
        inches(table, "FixedWidth")?,
        inches(table, "MaximumHeight")?,
    );
    let rows = child(table, "TableRows")?
        .children()
        .filter(Node::is_element)
        .collect::<Vec<_>>();
    require(
        rows.len() == 2
            && rows
                .iter()
                .all(|row| row.has_tag_name("TableRow") && !row.children().any(|n| n.is_element()))
            && rows[0].attribute("ContentType") == Some("PageHeader")
            && rows[0].attributes().len() == 1
            && rows[1].attributes().len() == 0,
    )?;
    let definitions = child(table, "TableColumns")?
        .children()
        .filter(Node::is_element)
        .collect::<Vec<_>>();
    require(definitions.iter().all(|node| {
        node.has_tag_name("TableColumn")
            && node.attributes().len() == 0
            && !node.children().any(|n| n.is_element())
    }))?;
    let count = definitions.len();
    require((1..=16).contains(&count) && ids.len() == 1 + count * 2 && ids.is_sorted())?;
    let mut types = schema(child(table, "TableRecordData")?)?;
    let mut inset = None;
    let cells = child(table, "TableCells")?
        .children()
        .filter(Node::is_element)
        .collect::<Vec<_>>();
    require(cells.len() == count * 2)?;
    for cell in cells {
        require(cell.has_tag_name("TableCell") && cell.attributes().len() == 0)?;
        let padding = child(cell, "Padding")?;
        let left = inches(padding, "Left")?;
        require(
            left > 0. && left == inches(padding, "Right")? && *inset.get_or_insert(left) == left,
        )?;
    }
    let inset = inset.ok_or_else(invalid)?;
    let mut pairs = Vec::new();
    let mut names = std::collections::BTreeSet::new();
    for col in 0..count as u32 {
        let header = cell(r, name, 0, col, &mut types, ids)?;
        let detail = cell(r, name, 1, col, &mut types, ids)?;
        let Expr::RowField { column, .. } = &detail.value else {
            return Err(invalid());
        };
        require(names.insert(column.clone()))?;
        require(header.pos.x == detail.pos.x)?;
        pairs.push((header, detail));
    }
    require(types.is_empty())?;
    let top = pairs[0].0.pos.y;
    let row_y = pairs[0].1.pos.y;
    let pitch = row_y - top;
    require(pitch > 0. && top >= y && (pairs[0].0.pos.x - x - inset).abs() < 0.000001)?;
    let mut columns = Vec::new();
    b.template.schema_version = ir::REPEATING_ROWS_SCHEMA_VERSION;
    for (index, (header, detail)) in pairs.iter().enumerate() {
        require(header.pos.y == top && detail.pos.y == row_y)?;
        let left = header.pos.x;
        let right = pairs
            .get(index + 1)
            .map_or(x + width, |(next, _)| next.pos.x - inset);
        let cell_width = right - left - inset;
        require(cell_width > 0.)?;
        let style = header.style(b, fonts, TextOverflow::Shrink)?;
        b.push(
            bounds(left, top, cell_width, pitch - (top - y))?,
            Content::ShapedText {
                value: header.value.clone(),
                style,
            },
        )
        .name
        .clone_from(&header.pos.name);
        b.push(
            bounds(left - inset, y, right - left + inset, pitch)?,
            Content::Rectangle {
                style: ShapeStyle {
                    stroke: mm(0.15)?,
                    fill: false,
                },
            },
        );
        columns.push(RowColumn {
            x: mm(left - x)?,
            width: mm(cell_width)?,
            value: detail.value.clone(),
            style: detail.style(b, fonts, TextOverflow::Error)?,
        });
    }
    let layout = RowsLayout {
        table: name.into(),
        row_height: mm(pitch)?,
        grid_inset: Some(mm(inset)?),
        show_when: None,
        columns,
    };
    b.template.variables.insert(
        name.into(),
        Variable {
            kind: ValueType::LookupTable,
            default: None,
        },
    );
    b.push(
        bounds(x, y + pitch, width, max_height - pitch)?,
        Content::RepeatRows { layout },
    )
    .name = name.into();
    b.migration_blocker(EXTERNAL_MERGE,name,format!("Use Advanced mapping or --field-map to bind {name:?} to a local typed lookup table. Supply each column with its declared type."));
    b.warn("btw_table",name,"Mapped header and repeating rows to a fixed single-page region with uniform grid lines. Check substitution, weight and spacing. Overflow stops output; split larger tables across records.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualified_table_field_uses_schema_not_example_text() {
        let mut types = BTreeMap::from([("[items].[lines].[units]".into(), ValueType::Integer)]);
        let binding = |table: &str| {
            let data = format!(
                r#"<TableDataFieldDataSource TableObjectName="List"><Value>999</Value><DbFieldName RecordSetName="items" TableName="{table}" ColumnName="units"/></TableDataFieldDataSource>"#
            );
            let mut bytes = WIDE.to_vec();
            bytes.push(data.len().try_into().unwrap());
            bytes.extend(data.encode_utf16().flat_map(u16::to_le_bytes));
            bytes
        };
        assert!(field(&mut Reader(&binding("other")), "List", &mut types).is_err());
        assert_eq!(
            field(&mut Reader(&binding("lines")), "List", &mut types).unwrap(),
            Expr::RowField {
                column: "units".into(),
                column_type: ValueType::Integer
            }
        );
        assert!(field(&mut Reader(&binding("lines")), "List", &mut types).is_err());
    }
}
