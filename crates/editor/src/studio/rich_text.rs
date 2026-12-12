use ir::{
    Content, Element, EmbeddedFont, Expr, Template, TextDirection, TextOverflow, TextSpan,
    TypographyStyle,
};

use super::{Property, Studio, StudioError, typography};

impl Studio {
    pub fn can_embed_text_font(&self) -> bool {
        if self.editor.selection().len() != 1 || self.editor.has_locked_selection() {
            return false;
        }
        matches!(
            self.selected().map(|e| &e.content),
            Some(
                Content::Text { .. }
                    | Content::ShapedText {
                        value: Expr::Literal(_),
                        ..
                    }
                    | Content::RichText { .. }
            )
        )
    }

    /// Convert a literal layer in place. Subsequent faces are available to
    /// individual runs and join the end of the line's ordered fallback list.
    pub fn embed_text_font(&mut self, name: &str, bytes: Vec<u8>) -> Result<(), StudioError> {
        if self.editor.selection().len() != 1 {
            return Err(StudioError::NoSelection);
        }
        let mut element = self.selected().ok_or(StudioError::NoSelection)?.clone();
        self.editor.require_unlocked(&element.id)?;
        let asset = EmbeddedFont::new(name.into(), bytes)?;
        formats::validate_font(asset.bytes())?;
        let digest = asset.digest().clone();
        let single = |text| {
            vec![TextSpan {
                text,
                font: None,
                underline: false,
            }]
        };
        let (spans, mut style) = match element.content {
            Content::Text { text, style } => (
                single(text),
                TypographyStyle {
                    size: style.size,
                    align: style.align,
                    direction: TextDirection::Auto,
                    overflow: TextOverflow::Error,
                    font: digest.clone(),
                    fallback: Vec::new(),
                },
            ),
            Content::ShapedText {
                value: Expr::Literal(text),
                style,
            } => (single(text), style),
            Content::RichText { spans, style } => (spans, style),
            _ => {
                return Err(StudioError::Input {
                    field: "Rich text".into(),
                    expected: "a literal text layer",
                });
            }
        };
        if style.font != digest && !style.fallback.contains(&digest) {
            style.fallback.push(digest);
        }
        element.content = Content::RichText { spans, style };
        if self.selected() != Some(&element)
            || !self.editor.template().fonts.contains_key(asset.digest())
        {
            self.editor.replace_with_fonts(element, &[asset])?;
        }
        Ok(())
    }
}

pub(super) fn properties(
    template: &Template,
    fields: &mut Vec<(Property, String)>,
    spans: &[TextSpan],
) {
    fields.push((Property::Emphasize, String::new()));
    for (i, span) in spans.iter().enumerate() {
        fields.push((Property::RunText(i), span.text.clone()));
        fields.push((
            Property::RunFont(i),
            span.font
                .as_ref()
                .map(|d| typography::font_label(template, d))
                .unwrap_or_default(),
        ));
        fields.push((
            Property::RunUnderline(i),
            if span.underline { "yes" } else { "no" }.into(),
        ));
    }
}

pub(super) fn edit(
    template: &Template,
    element: &mut Element,
    property: Property,
    input: &str,
) -> Result<(), StudioError> {
    let invalid = |expected| StudioError::Input {
        field: property.label(),
        expected,
    };
    let Content::RichText { spans, .. } = &mut element.content else {
        return Err(invalid("a rich text layer"));
    };
    if property == Property::Emphasize {
        let phrase = input.trim();
        if phrase.is_empty() {
            return Err(invalid("one or more whole words"));
        }
        let line = spans.iter().map(|s| s.text.as_str()).collect::<String>();
        let edges = formats::span_boundaries(&line);
        let mut matches = edges
            .iter()
            .copied()
            .filter(|&i| line[i..].starts_with(phrase) && edges.contains(&(i + phrase.len())));
        let Some(offset) = matches.next() else {
            return Err(invalid("an exact whole-word phrase"));
        };
        if matches.next().is_some() {
            return Err(invalid("a unique phrase in the line"));
        }
        let mut start = offset;
        let index = spans
            .iter()
            .position(|span| {
                if start < span.text.len() {
                    return true;
                }
                start -= span.text.len();
                false
            })
            .ok_or_else(|| invalid("a phrase within one run"))?;
        let span = &spans[index];
        if start + phrase.len() > span.text.len() {
            return Err(invalid("a phrase within one run"));
        }
        let (before, rest) = span.text.split_at(start);
        let (marked, after) = rest.split_at(phrase.len());
        let parts = [
            (before, span.underline),
            (marked, true),
            (after, span.underline),
        ]
        .into_iter()
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, underline)| TextSpan {
            text: text.into(),
            underline,
            font: span.font.clone(),
        })
        .collect::<Vec<_>>();
        spans.splice(index..=index, parts);
    } else {
        let (Property::RunText(i) | Property::RunFont(i) | Property::RunUnderline(i)) = property
        else {
            return Err(invalid("a run property"));
        };
        let span = spans.get_mut(i).ok_or_else(|| invalid("an existing run"))?;
        match property {
            Property::RunText(_) => span.text = input.into(),
            Property::RunFont(_) => {
                span.font = if input.trim().is_empty() {
                    None
                } else {
                    Some(
                        typography::resolve_font(template, input.trim())
                            .filter(|digest| template.fonts.contains_key(digest))
                            .ok_or_else(|| invalid("an embedded font name or SHA-256"))?,
                    )
                }
            }
            Property::RunUnderline(_) => {
                span.underline = match input.trim() {
                    "yes" => true,
                    "no" => false,
                    _ => return Err(invalid("yes or no")),
                }
            }
            _ => unreachable!(),
        }
    }
    let line = spans.iter().map(|s| s.text.as_str()).collect::<String>();
    formats::validate_span_boundaries(&line, spans, &element.id)?;
    Ok(())
}
