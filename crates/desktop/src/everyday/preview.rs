use std::sync::Arc;

use editor::studio::Studio;
use formats::OutputFormat;
use gpui::{Context, Image, ImageFormat, RenderImage};
use ir::{Content, Ink, Rotation};

use super::{Desktop, bitmap_header};

pub(crate) fn decoder(
    cx: &Context<Desktop>,
) -> impl Fn(Image) -> Result<Arc<RenderImage>, String> + Send + 'static + use<> {
    let renderer = cx.svg_renderer();
    move |image| {
        image
            .to_image_data(renderer.clone())
            .map_err(|e| e.to_string())
    }
}

// Keep the actual printer raster, including dot-rounded barcode modules. Only
// replace isolated plain text with the same renderer's antialiased SVG lettering.
pub(crate) fn display_image(
    studio: &Studio,
    raster: Arc<RenderImage>,
    decode: impl Fn(Image) -> Result<Arc<RenderImage>, String>,
) -> Arc<RenderImage> {
    smooth_text(studio, &raster, decode).unwrap_or(raster)
}

fn smooth_text(
    studio: &Studio,
    raster: &RenderImage,
    decode: impl Fn(Image) -> Result<Arc<RenderImage>, String>,
) -> Option<Arc<RenderImage>> {
    let size = raster.size(0);
    let (width, height) = (usize::from(size.width), usize::from(size.height));
    let template = studio.editor.template();
    // Keep complex artwork and large images on the original rendering path.
    if width * height > 4_000_000
        || template.elements.len() > 128
        || template.elements.iter().any(|e| {
            !matches!(
                e.content,
                Content::Text { .. }
                    | Content::Field { .. }
                    | Content::Barcode { .. }
                    | Content::Rectangle { .. }
                    | Content::Line { .. }
            )
        })
    {
        return None;
    }
    let (pw, ph) = template.stock.page_size();
    let sx = width as f64 / pw.mm();
    let sy = height as f64 / ph.mm();
    let frames = template
        .elements
        .iter()
        .map(|e| {
            let ([x, y, w, h], _) = studio.placed_element_frame(e)?;
            Some([
                (x * sx).floor() as usize,
                (y * sy).floor() as usize,
                ((x + w) * sx).ceil() as usize,
                ((y + h) * sy).ceil() as usize,
            ])
        })
        .collect::<Option<Vec<_>>>()?;
    let hidden = studio.hidden_layers();
    let mut regions = Vec::new();
    for (i, el) in template.elements.iter().enumerate() {
        if !matches!(el.content, Content::Text { .. } | Content::Field { .. })
            || el.rotation != Rotation::None
            || el.reverse
            || el.ink != Ink::Black
            || hidden.contains(&el.id)
        {
            continue;
        }
        let [x, y, r, b] = frames[i];
        if r <= width
            && b <= height
            && x < r
            && y < b
            && !frames
                .iter()
                .enumerate()
                .any(|(j, &[left, top, right, bottom])| {
                    i != j && left < r && top < b && right > x && bottom > y
                })
        {
            regions.push(frames[i]);
        }
    }
    if regions.is_empty() {
        return None;
    }
    // Only process our own generated SVG. Preserve the physical viewBox and
    // ask GPUI to rasterize it on the same pixel grid as the PNG.
    let svg = String::from_utf8(studio.render(OutputFormat::Svg).ok()?.bytes).ok()?;
    let (_, body) = svg.split_once(" viewBox=")?;
    let body = body.replace(
        "font-family=\"monospace\"",
        "font-family=\"DejaVu Sans Mono, Liberation Mono, Consolas, Menlo, monospace\"",
    );
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox={body}"#
    );
    let smooth = decode(Image::from_bytes(ImageFormat::Svg, svg.into_bytes())).ok()?;
    if smooth.size(0) != size {
        return None;
    }
    let source = smooth.as_bytes(0)?;
    let mut bmp = bitmap_header(width, height);
    bmp.extend_from_slice(raster.as_bytes(0)?);
    for [x, y, r, b] in regions {
        let span = |row: usize| (row * width + x) * 4..(row * width + r) * 4;
        // A host without a matching font must never erase a populated field.
        if !(y..b).any(|row| source[span(row)].iter().step_by(4).any(|&p| p < 160)) {
            continue;
        }
        for row in y..b {
            bmp[54..][span(row)].copy_from_slice(&source[span(row)]);
        }
    }
    decode(Image::from_bytes(ImageFormat::Bmp, bmp)).ok()
}
