//! Portable file intake shared by Studio and unattended adapters.
use roxmltree::Node;
use std::collections::BTreeMap;
pub mod xlsx;

pub fn record_fields<'a, 'input>(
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

pub fn plain_element(node: Node<'_, '_>) -> bool {
    node.is_element() && node.tag_name().namespace().is_none() && node.attributes().len() == 0
}

pub fn whitespace_or_comment(node: Node<'_, '_>) -> bool {
    node.is_comment()
        || node.is_text()
            && node.text().is_some_and(|text| {
                text.bytes()
                    .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
            })
}
