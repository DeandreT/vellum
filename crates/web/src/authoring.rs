//! Presentation only. Field order, labels and highlights never change the template.
use editor::studio::Studio;
use ir::{Element, ValueType};

pub mod list;

pub fn size(s: &Studio) -> String {
    let (w, h) = s.editor.template().stock.page_size();
    if (w.mm() - 101.6).abs() < 0.001 && (h.mm() - 152.4).abs() < 0.001 {
        return "4 × 6 in".into();
    }
    format!("{} × {} mm", w.mm(), h.mm())
}

pub fn title(s: &Studio) -> String {
    s.sample.map_or_else(
        || s.editor.template().name.clone(),
        |sample| sample.title().into(),
    )
}

pub fn fields(s: &Studio) -> Vec<String> {
    let t = s.editor.template();
    let mut names = Vec::new();
    if let Some(form) = &t.operator_form {
        names.extend(form.fields.iter().map(|field| field.variable.clone()));
    }
    for name in [
        "destination",
        "order",
        "route",
        "units",
        "sscc",
        "sku",
        "lot",
        "expiry",
        "gtin",
    ] {
        if t.variables.contains_key(name) && !names.iter().any(|n| n == name) {
            names.push(name.into());
        }
    }
    for name in t.variables.keys() {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names.retain(|name| t.variables[name].kind != ValueType::LookupTable);
    names
}

pub fn caption(s: &Studio, name: &str) -> String {
    if let Some(field) = s
        .editor
        .template()
        .operator_form
        .as_ref()
        .and_then(|f| f.fields.iter().find(|f| f.variable == name))
    {
        return field.label.clone();
    }
    match name {
        "order" => "Order number".into(),
        "sscc" => "Shipping container number".into(),
        "sku" => "SKU".into(),
        "gtin" => "Product number".into(),
        "expiry" => "Expiry date".into(),
        _ => {
            let mut label = name.replace(['_', '-'], " ");
            if let Some(c) = label.get_mut(..1) {
                c.make_ascii_uppercase();
            }
            label
        }
    }
}

pub fn uses(el: &Element, name: &str) -> bool {
    let mut linked = false;
    for expr in el
        .content
        .expression()
        .into_iter()
        .chain(el.show_when.as_ref())
    {
        expr.visit_fields(&mut |key| linked |= name == key);
    }
    linked
}

pub fn problem(s: &Studio, name: &str) -> Option<String> {
    let value = s.variable_text(name);
    if s.variable_error(name).is_some() {
        return Some(
            match s.editor.template().variables[name].kind {
                ValueType::Integer => "Enter a whole number.",
                ValueType::Decimal => "Enter a number.",
                ValueType::Boolean => "Enter true or false.",
                ValueType::Date => "Use a date like 2027-12-31.",
                _ => "Check this value.",
            }
            .into(),
        );
    }
    // A reusable file may legitimately contain unused or hidden, empty fields.
    let t = s.editor.template();
    if value.trim().is_empty()
        && t.elements
            .iter()
            .any(|el| uses(el, name) && !matches!(s.editor.preview_value(&el.id), Ok(None)))
    {
        return Some(format!(
            "Enter {} to finish this label.",
            caption(s, name).to_lowercase()
        ));
    }
    let container = t.elements.iter().find(|e| {
        let Some(ir::Expr::Gs1(parts)) = e.content.expression() else {
            return false;
        };
        parts.len() == 1
            && parts[0].ai == "00"
            && matches!(&parts[0].input, ir::Expr::Field(n) if n == name)
            && !matches!(s.editor.preview_value(&e.id), Ok(None))
    });
    if let Some(container) = container {
        if value.len() != 18 || !value.bytes().all(|b| b.is_ascii_digit()) {
            return Some("Enter all 18 digits, including leading zeros.".into());
        }
        if s.editor.preview_value(&container.id).is_err() {
            return Some("Check the shipping container number and its final digit.".into());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor::studio::Sample;
    use formats::OutputFormat;

    #[test]
    fn home_and_review_follow_the_active_drafts_name_and_stock() {
        let mut s = Studio::new(Sample::Carton).unwrap();
        assert_eq!(title(&s), "Shipping carton");
        assert_eq!(size(&s), "4 × 6 in");
        s.create_blank("Dock tags", "75", "32", ir::Unit::Mm)
            .unwrap();
        s.open_sample(Sample::Bin).unwrap();
        assert_eq!(size(&s), "100 × 45 mm");
        s.open_blank();
        assert_eq!(title(&s), "Dock tags");
        assert_eq!(size(&s), "75 × 32 mm");
    }

    #[test]
    fn invalid_container_numbers_have_a_direct_repair() {
        let mut s = Studio::new(Sample::Carton).unwrap();
        for input in ["000042", "000123456789012344"] {
            s.set_variable("sscc", input).unwrap();
            assert!(problem(&s, "sscc").is_some());
        }
        s.set_variable("sscc", "000123456789012343").unwrap();
        assert!(problem(&s, "sscc").is_none());
    }

    #[test]
    fn fill_targets_follow_real_bindings_without_selecting_or_rewriting_artwork() {
        let mut s = Studio::new(Sample::Carton).unwrap();
        s.editor.select(["heading"]).unwrap();
        let before = s.render(OutputFormat::Pdf).unwrap().bytes;
        assert_eq!(
            fields(&s),
            ["destination", "order", "route", "units", "sscc"]
        );
        assert!(fields(&s).iter().all(|n| problem(&s, n).is_none()));
        assert_eq!(
            s.editor
                .template()
                .elements
                .iter()
                .filter(|el| uses(el, "sscc"))
                .count(),
            2
        );
        assert_eq!(s.selected().unwrap().id, "heading");
        assert_eq!(before, s.render(OutputFormat::Pdf).unwrap().bytes);
        s.set_variable("destination", "").unwrap();
        assert!(problem(&s, "destination").is_some());
        s.history(false).unwrap();
        assert!(problem(&s, "destination").is_none());
        s.set_variable("order", "000042").unwrap();
        let file = serde_json::to_vec(&s.revision().unwrap()).unwrap();
        s.import("draft.vpack", &file, "", None).unwrap();
        assert_eq!(s.variable_text("order"), "000042");
        assert_eq!(
            s.editor.preview_value("order").unwrap().unwrap(),
            "ORDER 000042"
        );
    }
}
