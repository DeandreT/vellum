use resvg::{tiny_skia, usvg};

use super::Result;

pub(super) const UNAVAILABLE: &str =
    "Can't show the complete published preview. Ask your supervisor to check the label.";

// Accept only the embedded PNG profile emitted by formats::svg. Count the
// original elements too: usvg can omit an image it couldn't resolve.
pub(super) fn render(svg: &str) -> Result<Vec<u8>> {
    let doc = usvg::roxmltree::Document::parse(svg).map_err(|_| UNAVAILABLE)?;
    let root = doc.root_element();
    if root.attribute("width") != Some("101.6mm")
        || root.attribute("height") != Some("152.4mm")
        || doc.descendants().filter(|n| n.is_element()).any(|n| {
            !matches!(
                n.tag_name().name(),
                "svg" | "title" | "g" | "path" | "rect" | "ellipse" | "line" | "text" | "image"
            )
        })
    {
        return Err(UNAVAILABLE);
    }
    let mut images = 0;
    for node in doc.descendants().filter(|n| n.has_tag_name("image")) {
        if node.attribute("preserveAspectRatio") != Some("none")
            || node.attribute("image-rendering") != Some("pixelated")
            || !node
                .attribute("href")
                .is_some_and(|s| s.starts_with("data:image/png;base64,"))
        {
            return Err(UNAVAILABLE);
        }
        images += 1;
    }
    let mut options = usvg::Options::default();
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    options.image_href_resolver.resolve_data =
        Box::new(|mime, data, _| (mime == "image/png").then_some(usvg::ImageKind::PNG(data)));
    let texts = doc
        .descendants()
        .filter(|n| n.has_tag_name("text") && !n.text().unwrap_or_default().trim().is_empty())
        .count();
    if texts > 0 {
        let db = options.fontdb_mut();
        db.load_system_fonts();
        let family = db
            .faces()
            .find(|face| face.monospaced)
            .and_then(|face| face.families.first())
            .map(|f| f.0.clone())
            .ok_or(UNAVAILABLE)?;
        db.set_monospace_family(family);
    }
    let tree = usvg::Tree::from_str(svg, &options).map_err(|_| UNAVAILABLE)?;
    if count_text(tree.root()) < texts {
        return Err(UNAVAILABLE);
    }
    let mut pixels = tiny_skia::Pixmap::new(812, 1218).ok_or(UNAVAILABLE)?;
    let scale = 812. / tree.size().width();
    let transform = tiny_skia::Transform::from_scale(scale, scale);
    if images == 0 {
        resvg::render(&tree, transform, &mut pixels.as_mut());
    } else {
        let mut remaining = ir::MAX_RETAINED_PIXELS;
        if paint(tree.root(), transform, &mut pixels, &mut remaining, false)? != images {
            return Err(UNAVAILABLE);
        }
    }
    if !pixels
        .pixels()
        .iter()
        .any(|p| p.alpha() > 0 && p.red().min(p.green()).min(p.blue()) < 128)
    {
        return Err(UNAVAILABLE);
    }
    pixels.encode_png().map_err(|_| UNAVAILABLE)
}

fn has_image(group: &usvg::Group) -> bool {
    group.children().iter().any(|node| match node {
        usvg::Node::Image(_) => true,
        usvg::Node::Group(g) => has_image(g),
        _ => false,
    })
}

// Walk only groups containing images. Keep the original painter's order and
// transforms, delegating complete vector, text and barcode subtrees to resvg.
fn paint(
    group: &usvg::Group,
    transform: tiny_skia::Transform,
    pixels: &mut tiny_skia::Pixmap,
    remaining: &mut usize,
    reverse: bool,
) -> Result<usize> {
    let mut painted = 0;
    for node in group.children() {
        match node {
            usvg::Node::Group(g) if has_image(g) => {
                let difference = g.blend_mode() == usvg::BlendMode::Difference;
                if g.opacity() != usvg::Opacity::ONE
                    || g.clip_path().is_some()
                    || g.mask().is_some()
                    || !g.filters().is_empty()
                    || (difference && (reverse || g.children().len() != 1))
                    || (!difference && g.blend_mode() != usvg::BlendMode::Normal)
                {
                    return Err(UNAVAILABLE);
                }
                painted += paint(
                    g,
                    transform.pre_concat(g.transform()),
                    pixels,
                    remaining,
                    reverse || difference,
                )?;
            }
            usvg::Node::Image(image) => {
                let usvg::ImageKind::PNG(data) = image.kind() else {
                    return Err(UNAVAILABLE);
                };
                // Only the renderer's 8-bit grayscale and RGB profiles.
                if !image.is_visible()
                    || !matches!(data.get(24..26), Some([8, 0 | 2]))
                    || !data.ends_with(b"\0\0\0\0IEND\xaeB`\x82")
                {
                    return Err(UNAVAILABLE);
                }
                let size = image.size().to_int_size();
                let count = (size.width() as usize)
                    .checked_mul(size.height() as usize)
                    .ok_or(UNAVAILABLE)?;
                *remaining = remaining.checked_sub(count).ok_or(UNAVAILABLE)?;
                let raster = tiny_skia::Pixmap::decode_png(data).map_err(|_| UNAVAILABLE)?;
                if raster.width() != size.width() || raster.height() != size.height() {
                    return Err(UNAVAILABLE);
                }
                let paint = tiny_skia::PixmapPaint {
                    quality: tiny_skia::FilterQuality::Nearest,
                    blend_mode: if reverse {
                        tiny_skia::BlendMode::Difference
                    } else {
                        tiny_skia::BlendMode::SourceOver
                    },
                    ..Default::default()
                };
                pixels.draw_pixmap(0, 0, raster.as_ref(), &paint, transform, None);
                painted += 1;
            }
            _ => {
                // render_node normally moves the layer to the origin. Cancel
                // that offset so it stays registered to the published page.
                let bounds = node.abs_layer_bounding_box().ok_or(UNAVAILABLE)?;
                resvg::render_node(
                    node,
                    transform.pre_translate(bounds.x(), bounds.y()),
                    &mut pixels.as_mut(),
                )
                .ok_or(UNAVAILABLE)?;
            }
        }
    }
    Ok(painted)
}

fn count_text(group: &usvg::Group) -> usize {
    group
        .children()
        .iter()
        .map(|node| match node {
            usvg::Node::Group(g) => count_text(g),
            usvg::Node::Text(t) if !t.flattened().children().is_empty() => 1,
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use formats::{CompileOptions, OutputFormat, compile};
    use ir::{Content, Length, Rotation, Template, Unit};

    fn published(template: &Template) -> String {
        let record =
            serde_json::from_slice(include_bytes!("../../../../examples/carton-data.json"))
                .unwrap();
        let result = compile(
            template,
            &record,
            OutputFormat::Svg,
            CompileOptions::default(),
        )
        .unwrap();
        String::from_utf8(result.bytes).unwrap()
    }

    fn proof(svg: &str) -> tiny_skia::Pixmap {
        tiny_skia::Pixmap::decode_png(&render(svg).unwrap()).unwrap()
    }

    #[test]
    fn published_rgb_preserves_channel_order_and_row_orientation() {
        let mut carton =
            Template::from_json(include_bytes!("../../../../examples/carton-4x6.vellum")).unwrap();
        let mm = |v| Length::new(v, Unit::Mm).unwrap();
        let mut logo = carton.elements[0].clone();
        logo.bounds = ir::Bounds {
            x: mm(10.),
            y: mm(10.),
            width: mm(20.),
            height: mm(20.),
        };
        logo.content = Content::rgb_raster(1, 2, vec![255, 0, 32, 255, 128, 0]).unwrap();
        carton.elements = vec![logo];
        let image = proof(&published(&carton));
        for (y, expected) in [(120, [255, 0, 32]), (200, [255, 128, 0])] {
            let p = image.pixel(160, y).unwrap();
            assert_eq!([p.red(), p.green(), p.blue()], expected);
        }
    }

    #[test]
    fn published_mixed_carton_keeps_gray_levels_layer_order_and_barcode() {
        let mut carton =
            Template::from_json(include_bytes!("../../../../examples/carton-4x6.vellum")).unwrap();
        let original = proof(&published(&carton));
        let mm = |v| Length::new(v, Unit::Mm).unwrap();
        let mut logo = carton.elements[0].clone();
        logo.id = "logo".into();
        logo.bounds = ir::Bounds {
            x: mm(10.),
            y: mm(130.),
            width: mm(20.),
            height: mm(8.),
        };
        logo.content = Content::Raster {
            width: 2,
            height: 2,
            grayscale: vec![0, 73, 159, 255],
        };
        let mut rotated = logo.clone();
        rotated.id = "rotated".into();
        rotated.bounds.x = mm(50.);
        rotated.bounds.width = mm(8.);
        rotated.rotation = Rotation::Degree90;
        carton.elements.insert(0, logo);
        carton.elements.push(rotated);
        let svg = published(&carton);
        let mixed = proof(&svg);
        let gray = |x, y| mixed.pixel(x, y).unwrap().red();
        assert_eq!(
            [
                gray(120, 1055),
                gray(200, 1055),
                gray(120, 1087),
                gray(200, 1087)
            ],
            [0, 73, 159, 255]
        );
        assert_eq!(
            [
                gray(384, 1055),
                gray(352, 1055),
                gray(384, 1087),
                gray(352, 1087)
            ],
            [0, 159, 73, 255]
        );
        let barcode = (665 * 812 * 4)..(930 * 812 * 4);
        assert_eq!(&mixed.data()[barcode.clone()], &original.data()[barcode]);
        let covered = svg.replace(
            "</svg>",
            r#"<rect x="14" y="131" width="3" height="2" fill="white"/></svg>"#,
        );
        assert_eq!(proof(&covered).pixel(120, 1055).unwrap().red(), 255);
        for bad in [
            "file:///missing.png",
            "data:image/jpeg;base64,AA==",
            "data:image/png;base64,AA==",
        ] {
            let start = svg.find("data:image/png;base64,").unwrap();
            let end = start + svg[start..].find('"').unwrap();
            let mut broken = svg.clone();
            broken.replace_range(start..end, bad);
            assert_eq!(render(&broken), Err(UNAVAILABLE));
        }
    }
}
