//! An independently authored example grammar, not a general XML label importer.
//! Keep the source-specific rules here; the only output is the shared contract.

mod body;

use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::STANDARD};
use ir::{
    Align, Bounds, Content, Dpi, Element, EmbeddedFont, Expr, Length,
    REPEATING_ROWS_SCHEMA_VERSION, RowColumn, RowsLayout, Sha256Digest, Template, TextDirection,
    TextOverflow, TypographyStyle, Unit, ValueType, Variable,
};
use label_review::{
    BindingUse, FragmentState, LabelTranslator, SourceFragment, SourceSpan, StockMm, ThermalFormat,
    ThermalSource, TranslationDocument, TranslationMetadata, TranslationSchema, TranslationV1,
    Translator,
};
use roxmltree::{Document, Node, ParsingOptions};
use serde::Deserialize;

pub const MAX_LAYOUT: usize = 16 * 1024;
pub const MAX_MAPPING: usize = 4 * 1024;
const FONT: &[u8] = include_bytes!("../../../../qualification/f03/fonts/VellumF03Latin.ttf");

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("example adapter input limit exceeded")]
    Limit,
    #[error("invalid or unsupported v1 layout envelope")]
    Envelope,
    #[error("expected physical stock and a supported source DPI")]
    Stock,
    #[error("declared and supplied stock disagree at the source DPI")]
    StockConflict,
    #[error("invalid or ambiguous placeholder mapping")]
    Mapping,
    #[error("unused thermal token mapping")]
    UnusedToken,
    #[error("unsupported thermal text profile or lossy import")]
    Body,
    #[error("invalid detail region")]
    Detail,
    #[error("invalid normalized document")]
    Document,
}

pub struct WrappedThermal;

/// The mapping belongs to this adapter. Hash its exact bytes, including whitespace.
pub struct Mapping {
    digest: Sha256Digest,
    tokens: BTreeMap<String, String>,
    detail: Option<Detail>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Detail {
    source_table: String,
    table: String,
    value: Cell,
    when: Cell,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cell {
    token: String,
    column: String,
}

impl Mapping {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Field {
            token: String,
            field: String,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Rules {
            tokens: Vec<Field>,
            detail: Option<Detail>,
        }

        if bytes.len() > MAX_MAPPING {
            return Err(Error::Limit);
        }
        let digest = Sha256Digest::of(bytes);
        let rules: Rules = serde_json::from_slice(bytes).map_err(|_| Error::Mapping)?;
        let mut tokens = BTreeMap::new();
        for pair in rules.tokens {
            if !token(&pair.token)
                || !name(&pair.field)
                || tokens.values().any(|f| f == &pair.field)
                || tokens.insert(pair.token, pair.field).is_some()
            {
                return Err(Error::Mapping);
            }
        }
        if let Some(d) = &rules.detail
            && (!name(&d.source_table)
                || !name(&d.table)
                || tokens.values().any(|field| field == &d.table)
                || d.when.column == d.value.column
                || d.when.token == d.value.token
                || [&d.value, &d.when].iter().any(|cell| {
                    !name(&cell.column) || !token(&cell.token) || tokens.contains_key(&cell.token)
                }))
        {
            return Err(Error::Mapping);
        }
        Ok(Self {
            digest,
            tokens,
            detail: rules.detail,
        })
    }
}

fn name(s: &str) -> bool {
    s.len() <= 32
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn token(s: &str) -> bool {
    s.strip_prefix("[[")
        .and_then(|s| s.strip_suffix("]]"))
        .is_some_and(name)
}

impl LabelTranslator for WrappedThermal {
    type Mapping = Mapping;
    type Error = Error;

    fn translate(&self, bytes: &[u8], mapping: &Mapping) -> Result<TranslationV1> {
        if bytes.len() > MAX_LAYOUT {
            return Err(Error::Limit);
        }
        let original_sha256 = Sha256Digest::of(bytes);
        let xml = std::str::from_utf8(bytes).map_err(|_| Error::Envelope)?;
        // The sole body is literal text. No entity, CDATA, comment, processing
        // instruction, encoding declaration or DTD is part of this language.
        if xml.contains('&') || xml.contains("<!") || xml.contains("<?") {
            return Err(Error::Envelope);
        }
        let doc = Document::parse_with_options(
            xml,
            ParsingOptions {
                allow_dtd: false,
                nodes_limit: 32,
                ..ParsingOptions::default()
            },
        )
        .map_err(|_| Error::Envelope)?;
        let root = doc.root_element();
        shape(root, "layout", &["version", "dpi", "width-mm", "height-mm"])?;
        if root.attribute("version") != Some("1") {
            return Err(Error::Envelope);
        }
        let dpi = match root.attribute("dpi") {
            Some("203") => Dpi::THERMAL,
            Some("300") => Dpi::try_from(300).map_err(|_| Error::Stock)?,
            Some("600") => Dpi::try_from(600).map_err(|_| Error::Stock)?,
            _ => return Err(Error::Stock),
        };
        let stock = StockMm {
            width: mm(root, "width-mm").ok_or(Error::Stock)?,
            height: mm(root, "height-mm").ok_or(Error::Stock)?,
        };
        if stock.width.dots(dpi) < 1 || stock.height.dots(dpi) < 1 {
            return Err(Error::Stock);
        }
        let mut children = root
            .children()
            .filter(|n| !(n.is_text() && n.text().is_some_and(|text| text.trim().is_empty())));
        let zpl = children.next().ok_or(Error::Envelope)?;
        shape(zpl, "zpl", &[])?;
        let detail = children.next();
        if children.next().is_some() || zpl.children().count() != 1 {
            return Err(Error::Envelope);
        }
        let text = zpl
            .first_child()
            .filter(|n| n.is_text())
            .ok_or(Error::Body)?;
        let stream = text.text().ok_or(Error::Body)?;
        let (mut template, provenance) = body::import(stream, dpi, stock, &mapping.tokens)?;
        let mut fragments = vec![fragment("base", zpl, true, &template.elements)];
        let document = match (detail, &mapping.detail) {
            (None, None) => TranslationDocument::Thermal(ThermalSource {
                format: ThermalFormat::Zpl,
                source_dpi: dpi,
                bytes_base64: STANDARD.encode(stream.as_bytes()),
                tokens: mapping.tokens.clone(),
                stock_mm: Some(stock),
            }),
            (Some(node), Some(rules)) => {
                fragments.push(rules.apply(node, &mut template)?);
                TranslationDocument::Template {
                    template: Box::new(template),
                }
            }
            _ => return Err(Error::Mapping),
        };
        let translation = TranslationV1 {
            schema: TranslationSchema::V1,
            translator: Translator {
                name: "wrapped-thermal-example".into(),
                version: "1.0.0".into(),
            },
            original_sha256,
            mapping_sha256: mapping.digest.clone(),
            document_sha256: document.sha256().map_err(|_| Error::Document)?,
            document,
            metadata: TranslationMetadata {
                stream_sha256: Some(Sha256Digest::of(stream.as_bytes())),
                stock: Some(provenance),
                ..Default::default()
            },
            fragments,
            diagnostics: vec![],
        };
        translation.validate().map_err(|_| Error::Document)?;
        Ok(translation)
    }
}

fn shape(node: Node<'_, '_>, tag: &str, attributes: &[&str]) -> Result<()> {
    if !node.is_element()
        || !node.has_tag_name(tag)
        || node.tag_name().namespace().is_some()
        || node.namespaces().next().is_some()
        || node.attributes().len() != attributes.len()
        || !attributes.iter().all(|key| node.has_attribute(*key))
    {
        return Err(Error::Envelope);
    }
    Ok(())
}

fn mm(node: Node<'_, '_>, key: &str) -> Option<Length> {
    let text = node.attribute(key)?;
    let (_, fraction) = ir::decimal_digits(text)?;
    if text.contains(',') || fraction.len() > 3 {
        return None;
    }
    let amount = text.parse::<f64>().ok()?;
    if amount > 200.0 {
        return None;
    }
    Length::new(amount, Unit::Mm).ok()
}

impl Detail {
    fn apply(&self, node: Node<'_, '_>, template: &mut Template) -> Result<SourceFragment> {
        shape(
            node,
            "detail",
            &[
                "enabled",
                "table",
                "value",
                "when",
                "x-mm",
                "y-mm",
                "width-mm",
                "height-mm",
                "row-mm",
            ],
        )?;
        if node.has_children() {
            return Err(Error::Envelope);
        }
        let enabled = match node.attribute("enabled") {
            Some("true") => true,
            Some("false") => false,
            _ => return Err(Error::Envelope),
        };
        if node.attribute("table") != Some(self.source_table.as_str())
            || node.attribute("value") != Some(self.value.token.as_str())
            || node.attribute("when") != Some(self.when.token.as_str())
        {
            return Err(Error::Mapping);
        }
        let length = |key| mm(node, key).ok_or(Error::Detail);
        let bounds = Bounds {
            x: length("x-mm")?,
            y: length("y-mm")?,
            width: length("width-mm")?,
            height: length("height-mm")?,
        };
        let row_height = length("row-mm")?;
        if row_height == Length::ZERO
            || row_height > bounds.height
            || bounds.width == Length::ZERO
            || bounds.x.mm() + bounds.width.mm() > template.stock.width.mm()
            || bounds.y.mm() + bounds.height.mm() > template.stock.height.mm()
        {
            return Err(Error::Detail);
        }
        // Disabled sections retain the input declaration and dependencies, not
        // a hidden executable element. No sample record is needed to translate.
        template.schema_version = REPEATING_ROWS_SCHEMA_VERSION;
        template.variables.insert(
            self.table.clone(),
            Variable {
                kind: ValueType::LookupTable,
                default: None,
            },
        );
        let font = EmbeddedFont::new("VellumF03Latin.ttf".into(), FONT.to_vec())
            .map_err(|_| Error::Document)?;
        let layout = RowsLayout {
            table: self.table.clone(),
            row_height,
            grid_inset: None,
            show_when: Some(Expr::RowField {
                column: self.when.column.clone(),
                column_type: ValueType::Boolean,
            }),
            columns: vec![RowColumn {
                x: Length::ZERO,
                width: bounds.width,
                value: Expr::RowField {
                    column: self.value.column.clone(),
                    column_type: ValueType::Text,
                },
                style: TypographyStyle {
                    size: Length::new(4.0, Unit::Mm).map_err(|_| Error::Document)?,
                    align: Align::Left,
                    direction: TextDirection::Ltr,
                    overflow: TextOverflow::Error,
                    font: font.digest().clone(),
                    fallback: vec![],
                },
            }],
        };
        let element = Element {
            id: "details".into(),
            name: String::new(),
            bounds,
            rotation: Default::default(),
            ink: Default::default(),
            reverse: false,
            show_when: None,
            position: None,
            content: Content::RepeatRows { layout },
        };
        let source = fragment("details", node, enabled, std::slice::from_ref(&element));
        if enabled {
            template.fonts.insert(font.digest().clone(), font);
            template.elements.push(element);
        }
        Ok(source)
    }
}

fn fragment(id: &str, node: Node<'_, '_>, enabled: bool, elements: &[Element]) -> SourceFragment {
    let range = node.range();
    SourceFragment {
        id: id.into(),
        span: SourceSpan {
            start: range.start as u64,
            end: range.end as u64,
        },
        state: if enabled {
            FragmentState::Active
        } else {
            FragmentState::Inactive
        },
        bindings: elements
            .iter()
            .flat_map(Element::dependencies)
            .map(BindingUse::from)
            .collect(),
        element_ids: elements.iter().map(|e| e.id.clone()).collect(),
        diagnostics: vec![],
    }
}
