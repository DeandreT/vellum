use std::{
    collections::BTreeMap,
    io::{self, Read},
};

use roxmltree::{Document, Node, ParsingOptions};

use crate::{BatchError, Client, ItemReport, Mapping, SourceValue};

use super::Batch;

const MAX_XML_BYTES: usize = 16 * 1024 * 1024;

/// Submit flat XML records from a complete UTF-8 document, with DTDs disabled.
pub fn submit_xml(
    client: &Client,
    mapping: &Mapping,
    input: impl Read,
    report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
    let mut contents = String::new();
    input
        .take((MAX_XML_BYTES + 1) as u64)
        .read_to_string(&mut contents)?;
    if contents.len() > MAX_XML_BYTES {
        return Err(BatchError::XmlShape("document exceeds 16 MiB"));
    }
    let doc = Document::parse_with_options(
        &contents,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 500_000,
            ..ParsingOptions::default()
        },
    )?;
    let root = doc.root_element();
    if !plain_element(root) || root.tag_name().name() != "records" {
        return Err(BatchError::XmlShape("expected an unqualified records root"));
    }

    let mut batch = Batch::new(client, mapping, report);
    let mut ordinal = 0;
    for record in root.children().filter(|node| !whitespace_or_comment(*node)) {
        ordinal += 1;
        match record_fields(record) {
            Ok(fields) => batch.item(
                ordinal,
                |name| fields.get(name).map(|value| SourceValue::Text(value)),
                None,
            )?,
            Err(error) => batch.item(ordinal, |_| None, Some(error))?,
        }
    }
    Ok(batch.all_admitted())
}

fn record_fields<'a, 'input>(
    record: Node<'a, 'input>,
) -> Result<BTreeMap<&'input str, String>, &'static str> {
    if !plain_element(record) || record.tag_name().name() != "record" {
        return Err("expected an unqualified record element");
    }
    let mut fields = BTreeMap::new();
    for field in record
        .children()
        .filter(|node| !whitespace_or_comment(*node))
    {
        if !plain_element(field) {
            return Err("expected unqualified XML fields without attributes");
        }
        let mut text = String::new();
        for child in field.children() {
            if child.is_text() {
                text.push_str(child.text().unwrap_or_default());
            } else if !child.is_comment() {
                return Err("XML record fields must contain text only");
            }
        }
        if fields.insert(field.tag_name().name(), text).is_some() {
            return Err("duplicate XML source field");
        }
    }
    Ok(fields)
}

fn plain_element(node: Node<'_, '_>) -> bool {
    node.is_element() && node.tag_name().namespace().is_none() && node.attributes().len() == 0
}

fn whitespace_or_comment(node: Node<'_, '_>) -> bool {
    node.is_comment()
        || node.is_text()
            && node.text().is_some_and(|text| {
                text.bytes()
                    .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
            })
}
