use std::{io, path::PathBuf};

use clap::{Args, ValueEnum};
use ir::{
    Content, EmbeddedFont, Expr, Length, Sha256Digest, TYPOGRAPHY_SCHEMA_VERSION, Template,
    TextDirection, TextOverflow, TypographyStyle, Unit,
};

use crate::{Result, load_template, read, save, stdout};

#[derive(Args)]
pub(crate) struct Typography {
    input: PathBuf,
    #[arg(short, long)]
    output: PathBuf,
    #[arg(long)]
    element: String,
    /// Embed and select a single-face outline TTF/OTF (only use fonts you can distribute).
    #[arg(
        long,
        conflicts_with = "font_sha256",
        required_unless_present = "font_sha256"
    )]
    font: Option<PathBuf>,
    /// Select a SHA-256 from the label or explicitly request a font that may be unavailable.
    #[arg(long)]
    font_sha256: Option<String>,
    /// Embed a fallback TTF/OTF. Repeat in preference order.
    #[arg(long)]
    fallback_font: Vec<PathBuf>,
    /// Set the size in millimetres, otherwise keep the element's current size.
    #[arg(long)]
    size_mm: Option<f64>,
    #[arg(long, value_enum, default_value = "auto")]
    direction: Direction,
    #[arg(long, value_enum)]
    overflow: Overflow,
}

#[derive(Clone, Copy, ValueEnum)]
enum Direction {
    Auto,
    Ltr,
    Rtl,
}

#[derive(Clone, Copy, ValueEnum)]
enum Overflow {
    Error,
    Shrink,
}

impl Typography {
    pub(crate) fn run(self) -> Result<()> {
        let mut template = load_template(&self.input)?;
        let index = template
            .elements
            .iter()
            .position(|el| el.id == self.element)
            .ok_or_else(|| io::Error::other(format!("no element with ID {}", self.element)))?;
        let (value, size, align) = match &template.elements[index].content {
            Content::Text { text, style } => (Expr::Literal(text.clone()), style.size, style.align),
            Content::Field { value, style } => (value.clone(), style.size, style.align),
            Content::ShapedText { value, style } => (value.clone(), style.size, style.align),
            _ => {
                return Err(
                    io::Error::other("typography requires a text or text-field element").into(),
                );
            }
        };
        let font = match (self.font, self.font_sha256) {
            (Some(path), None) => embed(&mut template, path)?,
            (None, Some(digest)) => Sha256Digest::try_from(digest)
                .map_err(|_| io::Error::other("font SHA-256 must be 64 lowercase hex digits"))?,
            _ => return Err(io::Error::other("select a font file or a SHA-256 digest").into()),
        };
        let fallback = self
            .fallback_font
            .into_iter()
            .map(|path| embed(&mut template, path))
            .collect::<Result<_>>()?;
        let style = TypographyStyle {
            size: self
                .size_mm
                .map(|mm| Length::new(mm, Unit::Mm))
                .transpose()?
                .unwrap_or(size),
            align,
            direction: match self.direction {
                Direction::Auto => TextDirection::Auto,
                Direction::Ltr => TextDirection::Ltr,
                Direction::Rtl => TextDirection::Rtl,
            },
            overflow: match self.overflow {
                Overflow::Error => TextOverflow::Error,
                Overflow::Shrink => TextOverflow::Shrink,
            },
            font,
            fallback,
        };
        template.schema_version = template.schema_version.max(TYPOGRAPHY_SCHEMA_VERSION);
        template.elements[index].content = Content::ShapedText {
            value,
            style: style.clone(),
        };
        save(&self.output, &template.canonical_json()?)?;
        stdout(&style)
    }
}

fn embed(template: &mut Template, path: PathBuf) -> Result<Sha256Digest> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other(format!("invalid font filename: {}", path.display())))?;
    let asset = EmbeddedFont::new(name.to_owned(), read(&path)?)?;
    formats::validate_font(asset.bytes())?;
    let digest = asset.digest().clone();
    template.fonts.entry(digest.clone()).or_insert(asset);
    Ok(digest)
}
