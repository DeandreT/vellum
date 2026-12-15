use record_input::{plain_element, record_fields, whitespace_or_comment};
use roxmltree::{Document, Node, ParsingOptions};
use std::io::{self, Read};

use crate::{BatchError, Client, ItemReport, Mapping, SourceValue};

use super::Batch;

const MAX_XML_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub enum SoapVersion {
    V11,
    V12,
}

impl SoapVersion {
    pub(crate) fn namespace(self) -> &'static str {
        match self {
            Self::V11 => "http://schemas.xmlsoap.org/soap/envelope/",
            Self::V12 => "http://www.w3.org/2003/05/soap-envelope",
        }
    }
}

/// The expected operation response wrapping an unqualified `records` element.
#[derive(Clone, Copy, Debug)]
pub struct SoapResponse<'a> {
    pub version: SoapVersion,
    pub namespace: &'a str,
    pub element: &'a str,
}

/// Submit flat XML records from a complete UTF-8 document, with DTDs disabled.
pub fn submit_xml(
    client: &Client,
    mapping: &Mapping,
    input: impl Read,
    report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
    let contents = read_xml(input)?;
    let doc = parse_xml(&contents)?;
    submit_records(client, mapping, doc.root_element(), report)
}

/// Submit a retained SOAP document/literal response using the XML record mapping.
pub fn submit_soap_xml(
    client: &Client,
    mapping: &Mapping,
    input: impl Read,
    response: SoapResponse<'_>,
    report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
    let contents = read_xml(input)?;
    let doc = parse_xml(&contents)?;
    let body = soap_body(doc.root_element(), response.version).ok_or(BatchError::XmlShape(
        "expected an unadorned SOAP envelope and body",
    ))?;
    let operation =
        only_child(body).ok_or(BatchError::XmlShape("expected one SOAP response operation"))?;
    if soap_element(operation, response.version, "Fault") {
        return Err(BatchError::XmlShape("SOAP service returned a fault"));
    }
    if !operation.has_tag_name((response.namespace, response.element))
        || operation.attributes().len() != 0
    {
        return Err(BatchError::XmlShape("unexpected SOAP response operation"));
    }
    let records =
        only_child(operation).ok_or(BatchError::XmlShape("expected one SOAP records payload"))?;
    submit_records(client, mapping, records, report)
}

pub(crate) fn read_xml(input: impl Read) -> Result<String, BatchError> {
    let mut contents = String::new();
    input
        .take((MAX_XML_BYTES + 1) as u64)
        .read_to_string(&mut contents)?;
    if contents.len() > MAX_XML_BYTES {
        return Err(BatchError::XmlShape("document exceeds 16 MiB"));
    }
    Ok(contents)
}

pub(crate) fn parse_xml(contents: &str) -> Result<Document<'_>, roxmltree::Error> {
    Document::parse_with_options(
        contents,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 500_000,
            ..ParsingOptions::default()
        },
    )
}

fn submit_records(
    client: &Client,
    mapping: &Mapping,
    root: Node<'_, '_>,
    report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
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

fn only_child<'a, 'input>(parent: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
    let mut children = parent
        .children()
        .filter(|node| !whitespace_or_comment(*node));
    let child = children.next()?;
    (child.is_element() && children.next().is_none()).then_some(child)
}

pub(crate) fn has_soap_operation(root: Node<'_, '_>, version: SoapVersion) -> bool {
    soap_body(root, version).and_then(only_child).is_some()
}

fn soap_body<'a, 'input>(root: Node<'a, 'input>, version: SoapVersion) -> Option<Node<'a, 'input>> {
    if !soap_element(root, version, "Envelope") {
        return None;
    }
    let body = only_child(root)?;
    soap_element(body, version, "Body").then_some(body)
}

fn soap_element(node: Node<'_, '_>, version: SoapVersion, tag: &str) -> bool {
    node.has_tag_name((version.namespace(), tag)) && node.attributes().len() == 0
}
