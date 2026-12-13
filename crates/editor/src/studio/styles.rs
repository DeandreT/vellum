use ir::{Content, EmbeddedFont, TextStyle, TypographyStyle};

use super::{Studio, StudioError};

#[derive(Clone, Copy)]
pub enum StyleSlot {
    Text,
    Column(usize),
}

impl StyleSlot {
    pub fn title(self) -> String {
        match self {
            Self::Text => "Text style".into(),
            Self::Column(index) => format!("Column {} style", index + 1),
        }
    }
}

pub(super) enum CopiedStyle {
    Legacy(TextStyle),
    OpenType {
        style: TypographyStyle,
        fonts: Vec<EmbeddedFont>,
    },
}

impl Studio {
    pub fn style_slots(&self) -> Vec<StyleSlot> {
        if self.editor.selection().len() != 1 {
            return Vec::new();
        }
        match self.selected().map(|element| &element.content) {
            Some(Content::RepeatRows { layout }) => {
                (0..layout.columns.len()).map(StyleSlot::Column).collect()
            }
            Some(
                Content::Text { .. }
                | Content::Field { .. }
                | Content::ShapedText { .. }
                | Content::RichText { .. },
            ) => {
                vec![StyleSlot::Text]
            }
            _ => Vec::new(),
        }
    }

    pub fn has_copied_style(&self) -> bool {
        self.copied_style.is_some()
    }

    pub fn copy_style(&mut self, slot: StyleSlot) -> Result<(), StudioError> {
        if self.editor.selection().len() != 1 {
            return Err(StudioError::NoSelection);
        }
        let element = self.selected().ok_or(StudioError::NoSelection)?;
        let copied = match (&element.content, slot) {
            (Content::Text { style, .. } | Content::Field { style, .. }, StyleSlot::Text) => {
                CopiedStyle::Legacy(*style)
            }
            (
                Content::ShapedText { style, .. } | Content::RichText { style, .. },
                StyleSlot::Text,
            ) => self.copy_typography(style)?,
            (Content::RepeatRows { layout }, StyleSlot::Column(index)) => {
                let column = layout.columns.get(index).ok_or_else(incompatible)?;
                self.copy_typography(&column.style)?
            }
            _ => return Err(incompatible()),
        };
        self.copied_style = Some(copied);
        Ok(())
    }

    fn copy_typography(&self, style: &TypographyStyle) -> Result<CopiedStyle, StudioError> {
        let table = &self.editor.template().fonts;
        let fonts = std::iter::once(&style.font)
            .chain(&style.fallback)
            .map(|digest| {
                table
                    .get(digest)
                    .cloned()
                    .ok_or_else(|| StudioError::Input {
                        field: "Text style".into(),
                        expected: "all primary and fallback fonts embedded in the design",
                    })
            })
            .collect::<Result<_, _>>()?;
        Ok(CopiedStyle::OpenType {
            style: style.clone(),
            fonts,
        })
    }

    pub fn apply_style(&mut self, slot: StyleSlot) -> Result<(), StudioError> {
        if self.editor.selection().len() != 1 {
            return Err(StudioError::NoSelection);
        }
        let mut element = self.selected().ok_or(StudioError::NoSelection)?.clone();
        let copied = self
            .copied_style
            .as_ref()
            .ok_or_else(|| StudioError::Input {
                field: "Text style".into(),
                expected: "a style copied from a text layer or table column",
            })?;
        let assets: &[EmbeddedFont] = match (copied, &mut element.content, slot) {
            (
                CopiedStyle::Legacy(source),
                Content::Text { style, .. } | Content::Field { style, .. },
                StyleSlot::Text,
            ) => {
                *style = *source;
                &[]
            }
            (
                CopiedStyle::OpenType {
                    style: source,
                    fonts,
                },
                Content::ShapedText { style, .. } | Content::RichText { style, .. },
                StyleSlot::Text,
            ) => {
                style.clone_from(source);
                fonts
            }
            (
                CopiedStyle::OpenType { style, fonts },
                Content::RepeatRows { layout },
                StyleSlot::Column(index),
            ) => {
                let column = layout.columns.get_mut(index).ok_or_else(incompatible)?;
                column.style.clone_from(style);
                fonts
            }
            _ => return Err(incompatible()),
        };
        if self.selected() != Some(&element)
            || assets
                .iter()
                .any(|font| !self.editor.template().fonts.contains_key(font.digest()))
        {
            self.editor.replace_with_fonts(element, assets)?;
        }
        Ok(())
    }
}

fn incompatible() -> StudioError {
    StudioError::Input {
        field: "Text style".into(),
        expected: "a matching text layer or repeating-table column; legacy and OpenType styles stay separate",
    }
}
