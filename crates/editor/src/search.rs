use ir::{Content, Record, Template};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchTarget {
    Document,
    Element(String),
    Variable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub target: SearchTarget,
    pub property: String,
    pub text: String,
}

pub(super) fn find_hits(template: &Template, preview: &Record, query: &str) -> Vec<SearchHit> {
    let terms: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut document = vec![("name".into(), template.name.clone())];
    properties(
        &mut document,
        "stock",
        serde_json::to_value(template.stock).ok(),
    );
    append(&mut hits, SearchTarget::Document, document, &terms);
    let bindings = expr::Bindings::new(&template.variables, preview).ok();
    for element in &template.elements {
        let mut fields = vec![
            ("id".into(), element.id.clone()),
            ("name".into(), element.name.clone()),
        ];
        properties(
            &mut fields,
            "bounds",
            serde_json::to_value(element.bounds).ok(),
        );
        properties(
            &mut fields,
            "rotation",
            serde_json::to_value(element.rotation).ok(),
        );
        properties(&mut fields, "ink", serde_json::to_value(element.ink).ok());
        fields.push(("reverse".into(), element.reverse.to_string()));
        if let Some(condition) = &element.show_when {
            properties(
                &mut fields,
                "show_when",
                serde_json::to_value(condition).ok(),
            );
        }
        match &element.content {
            // Index image metadata, never serialize the pixel buffer into search terms.
            Content::Raster { width, height, .. } | Content::RgbRaster { width, height, .. } => {
                let kind = if matches!(element.content, Content::RgbRaster { .. }) {
                    "rgb_raster"
                } else {
                    "raster"
                };
                fields.extend([
                    ("kind".into(), kind.into()),
                    ("image.width".into(), width.to_string()),
                    ("image.height".into(), height.to_string()),
                ]);
            }
            other => properties(&mut fields, "", serde_json::to_value(other).ok()),
        }
        if let Some(value) = element
            .content
            .expression()
            .and_then(|e| bindings.as_ref()?.evaluate(e).ok())
        {
            fields.push(("preview".into(), value));
        }
        append(
            &mut hits,
            SearchTarget::Element(element.id.clone()),
            fields,
            &terms,
        );
    }
    for (name, variable) in &template.variables {
        let mut fields = vec![("name".into(), name.clone())];
        properties(&mut fields, "", serde_json::to_value(variable).ok());
        properties(
            &mut fields,
            "preview",
            preview
                .get(name)
                .filter(|value| !matches!(value, ir::Value::LookupTable(_)))
                .and_then(|v| serde_json::to_value(v).ok()),
        );
        append(
            &mut hits,
            SearchTarget::Variable(name.clone()),
            fields,
            &terms,
        );
    }
    hits
}

fn properties(fields: &mut Vec<(String, String)>, prefix: &str, value: Option<Value>) {
    let Some(value) = value else {
        return;
    };
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let name = if prefix.is_empty() {
                    k
                } else {
                    format!("{prefix}.{k}")
                };
                properties(fields, &name, Some(v));
            }
        }
        Value::Array(list) => {
            for (index, v) in list.into_iter().enumerate() {
                properties(fields, &format!("{prefix}[{index}]"), Some(v));
            }
        }
        Value::String(value) => fields.push((prefix.into(), value)),
        Value::Null => (),
        other => fields.push((prefix.into(), other.to_string())),
    }
}

fn append(
    hits: &mut Vec<SearchHit>,
    target: SearchTarget,
    properties: Vec<(String, String)>,
    terms: &[String],
) {
    let mut seen = vec![false; terms.len()];
    let matching: Vec<_> = properties
        .into_iter()
        .filter(|(property, value)| {
            let text = format!("{property} {value}").to_lowercase();
            let mut matched = false;
            for (index, term) in terms.iter().enumerate() {
                if text.contains(term) {
                    matched = true;
                    seen[index] = true;
                }
            }
            matched
        })
        .collect();
    if seen.into_iter().all(|v| v) {
        hits.extend(matching.into_iter().map(|(property, text)| SearchHit {
            target: target.clone(),
            property,
            text,
        }));
    }
}
