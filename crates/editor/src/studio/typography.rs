use ir::{
    Align, Content, Expr, Length, Sha256Digest, Template, TextDirection, TextOverflow,
    TypographyStyle, Unit,
};

use super::{Property, StudioError};

pub(super) fn properties(
    template: &Template,
    fields: &mut Vec<(Property, String)>,
    value: &Expr,
    style: &TypographyStyle,
) {
    if let Expr::Literal(text) = value {
        fields.push((Property::ShapedLiteral, text.clone()));
    }
    style_properties(template, fields, style);
}

pub(super) fn style_properties(
    template: &Template,
    fields: &mut Vec<(Property, String)>,
    style: &TypographyStyle,
) {
    fields.extend([
        (Property::ShapedSize, style.size.mm().to_string()),
        (Property::ShapedFont, font_label(template, &style.font)),
        (
            Property::ShapedFallback,
            style
                .fallback
                .iter()
                .map(|digest| font_label(template, digest))
                .collect::<Vec<_>>()
                .join(", "),
        ),
        (
            Property::ShapedDirection,
            match style.direction {
                TextDirection::Auto => "auto",
                TextDirection::Ltr => "ltr",
                TextDirection::Rtl => "rtl",
            }
            .into(),
        ),
        (
            Property::ShapedOverflow,
            match style.overflow {
                TextOverflow::Error => "error",
                TextOverflow::Shrink => "shrink",
            }
            .into(),
        ),
        (
            Property::ShapedAlignment,
            match style.align {
                Align::Left => "left",
                Align::Center => "center",
                Align::Right => "right",
            }
            .into(),
        ),
    ]);
}

pub(super) fn edit(
    template: &Template,
    content: &mut Content,
    property: Property,
    input: &str,
) -> Result<(), StudioError> {
    let invalid = |expected| StudioError::Input {
        field: property.title().into(),
        expected,
    };
    let style = match content {
        Content::ShapedText {
            value: Expr::Literal(text),
            ..
        } if property == Property::ShapedLiteral => {
            *text = input.into();
            return Ok(());
        }
        Content::ShapedText { style, .. } | Content::RichText { style, .. } => style,
        _ => return Err(invalid("an OpenType text element")),
    };
    let text = input.trim();
    let font = |value: &str| {
        resolve_font(template, value)
            .ok_or_else(|| invalid("an unambiguous embedded font name or lowercase SHA-256"))
    };
    match property {
        Property::ShapedSize => {
            let mm = text
                .parse()
                .map_err(|_| invalid("a physical length in mm"))?;
            style.size = Length::new(mm, Unit::Mm)?;
        }
        Property::ShapedFont => {
            style.font = font(text)?;
            style.fallback.retain(|digest| digest != &style.font);
        }
        Property::ShapedFallback if text.is_empty() => style.fallback.clear(),
        Property::ShapedFallback => {
            style.fallback = text
                .split(',')
                .map(|name| font(name.trim()))
                .collect::<Result<_, _>>()?;
        }
        Property::ShapedDirection => {
            style.direction = match text {
                "auto" => TextDirection::Auto,
                "ltr" => TextDirection::Ltr,
                "rtl" => TextDirection::Rtl,
                _ => return Err(invalid("auto, ltr or rtl")),
            }
        }
        Property::ShapedOverflow => {
            style.overflow = match text {
                "error" => TextOverflow::Error,
                "shrink" => TextOverflow::Shrink,
                _ => return Err(invalid("error or shrink")),
            }
        }
        Property::ShapedAlignment => {
            style.align = match text {
                "left" => Align::Left,
                "center" => Align::Center,
                "right" => Align::Right,
                _ => return Err(invalid("left, center or right")),
            }
        }
        _ => return Err(invalid("a matching OpenType text property")),
    }
    Ok(())
}

pub(super) fn resolve_font(template: &Template, value: &str) -> Option<Sha256Digest> {
    if let Ok(digest) = Sha256Digest::try_from(value.to_owned()) {
        return Some(digest);
    }
    let mut matches = template
        .fonts
        .iter()
        .filter(|(_, asset)| asset.name() == value);
    let (digest, _) = matches.next()?;
    matches.next().is_none().then(|| digest.clone())
}

pub(super) fn font_label(template: &Template, digest: &Sha256Digest) -> String {
    if let Some(asset) = template.fonts.get(digest) {
        let name = asset.name();
        if name.trim() == name
            && !name.contains(',')
            && resolve_font(template, name).as_ref() == Some(digest)
        {
            return name.into();
        }
    }
    digest.as_str().into()
}
