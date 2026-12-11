use base64::{Engine, engine::general_purpose::STANDARD};

use super::*;
use crate::raster::read_png;

pub(super) fn dymo(source: &str, dpi: Dpi) -> Result<Imported, FormatError> {
    let format = InputFormat::Dymo;
    let doc = xml(format, source)?;
    let root = doc.root_element();
    let connect = if is(root, &["DesktopLabel"]) {
        child(root, &["DYMOLabel"])
    } else {
        Some(root).filter(|node| is(*node, &["DYMOLabel"]))
    };
    if let Some(label) = connect {
        return dymo_connect(label, dpi);
    }
    if !is(root, &["DieCutLabel", "ContinuousLabel"]) {
        return Err(FormatError::parse(
            format,
            "root",
            "expected DYMO DesktopLabel, DYMOLabel, DieCutLabel or ContinuousLabel",
        ));
    }
    dymo_legacy(root, dpi)
}

fn dymo_connect(label: Node<'_, '_>, dpi: Dpi) -> Result<Imported, FormatError> {
    let format = InputFormat::Dymo;
    let layout = Layout {
        builder_format: format,
        location: "label",
        scale: 25.4,
        dpi,
    };
    let rect = child(label, &["DYMORect"])
        .ok_or_else(|| FormatError::parse(format, "label", "missing DYMO Connect DYMORect"))?;
    let (x, y, w, h) = layout.region(rect)?;
    let name = property(label, &["LabelName"]).unwrap_or("DYMO Connect label");
    let mut builder = Builder::new(format, name, w, h)?;
    if x != 0.0 || y != 0.0 {
        builder.warn("dymo_printable", "DYMORect", "Stock uses the printable DYMO rectangle; its source origin was subtracted from object coordinates.");
    }
    if descendant(label, &["GrowingDynamicLayoutManager"]).is_some() {
        builder.unsupported(
            "layout",
            "Only the saved bounds of dynamically sized tape were retained.",
        );
    }
    if property(label, &["Show_Border"]).is_some_and(is_true) {
        builder.unsupported("label", "Device stock border styling was omitted.");
    }
    if let Some(objects) = descendant(label, &["LabelObjects"]) {
        for node in objects.children().filter(Node::is_element) {
            let location = super::name(node);
            let layout = Layout { location, ..layout };
            let let_region = || {
                child(node, &["ObjectLayout", "Bounds"])
                    .map(|n| layout.region(n))
                    .transpose()
            };
            if let Some((ox, oy, ow, oh)) = let_region()? {
                let style = ObjectStyle::new(
                    &mut builder,
                    location,
                    (ox - x, oy - y, ow, oh),
                    property(node, &["Rotation"]),
                );
                dymo_object(&mut builder, node, style, layout)?;
            } else {
                builder.unsupported(location, "Object with no saved ObjectLayout was omitted.");
            }
        }
    }
    if let Some(table) = label
        .parent_element()
        .and_then(|root| child(root, &["DataTable"]))
        && table.descendants().any(|n| is(n, &["Column", "Row"]))
    {
        builder.unsupported(
            "DataTable",
            "Saved data table rows and column bindings were omitted.",
        );
    }
    Ok(builder.finish())
}

fn dymo_legacy(root: Node<'_, '_>, dpi: Dpi) -> Result<Imported, FormatError> {
    let format = InputFormat::Dymo;
    let scale = match property(root, &["Units"]).unwrap_or("twips") {
        "twips" => POINT / 20.0,
        "points" => POINT,
        "mm" => 1.0,
        "inches" => 25.4,
        other => {
            return Err(FormatError::parse(
                format,
                "stock",
                format!("unknown DYMO unit '{other}'"),
            ));
        }
    };
    let layout = Layout {
        builder_format: format,
        location: "label",
        scale,
        dpi,
    };
    let outline =
        child(root, &["DrawCommands"]).and_then(|node| node.children().find(Node::is_element));
    let (mut w, mut h) = layout.dimensions(outline.unwrap_or(root))?;
    let name = property(root, &["PaperName", "Id"]).unwrap_or("DYMO legacy label");
    let (mut max_w, mut max_h) = (0.0_f64, 0.0_f64);
    let mut objects = Vec::new();
    for info in root.children().filter(|n| is(*n, &["ObjectInfo"])) {
        let object = info
            .children()
            .find(|n| n.is_element() && !is(*n, &["Bounds"]));
        if let Some(object) = object {
            let region = child(info, &["Bounds"])
                .map(|n| layout.region(n))
                .transpose()?;
            if let Some((x, y, width, height)) = region {
                max_w = max_w.max(x + width);
                max_h = max_h.max(y + height);
            }
            objects.push((object, region));
        }
    }
    let inferred = w <= 0.0 || h <= 0.0;
    if inferred {
        w = if w > 0.0 { w } else { max_w.max(1.0) };
        h = if h > 0.0 { h } else { max_h.max(1.0) };
    } else if matches!(property(root, &["PaperOrientation"]), Some("Landscape")) && w < h
        || matches!(property(root, &["PaperOrientation"]), Some("Portrait")) && w > h
    {
        (w, h) = (h, w);
    }
    let mut builder = Builder::new(format, name, w, h)?;
    if inferred {
        builder.warn(
            "dymo_stock",
            "label",
            "Missing stock dimensions were inferred from saved object bounds.",
        );
    }
    if let Some(outline) = outline
        && !is(outline, &["Rectangle"])
    {
        builder.warn(
            "dymo_outline",
            "stock",
            "Die-cut stock outline was represented as rectangular stock.",
        );
    }
    for (node, region) in objects {
        let location = super::name(node);
        if let Some(region) = region {
            let style = ObjectStyle::new(
                &mut builder,
                location,
                region,
                property(node, &["Rotation"]),
            );
            dymo_object(&mut builder, node, style, Layout { location, ..layout })?;
        } else {
            builder.unsupported(location, "DYMO object with no bounds was omitted.");
        }
    }
    Ok(builder.finish())
}

fn dymo_object(
    builder: &mut Builder,
    node: Node<'_, '_>,
    style: ObjectStyle,
    layout: Layout<'_>,
) -> Result<(), FormatError> {
    let location = layout.location;
    let tag = node.tag_name().name();
    if [
        "IsMirrored",
        "IsOutlined",
        "IsItalic",
        "IsUnderline",
        "ShrinkToFit",
        "VerticalText",
    ]
    .into_iter()
    .any(|key| {
        descendant(node, &[key])
            .and_then(|n| n.text())
            .is_some_and(is_true)
    }) {
        builder.unsupported(location, "Mirroring, text effects, outlined text or autofit are approximated by the base object.");
    }
    match tag {
        "TextObject" | "AddressObject" => {
            let sample = if let Some(formatted) = child(node, &["FormattedText"]) {
                formatted
                    .children()
                    .filter(|n| is(*n, &["LineTextSpan"]))
                    .map(|line| {
                        line.descendants()
                            .filter(|n| is(*n, &["Text"]))
                            .filter_map(|n| n.text())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            } else if let Some(styled) = child(node, &["StyledText"]) {
                styled
                    .descendants()
                    .filter(|n| is(*n, &["String"]))
                    .filter_map(|n| n.text())
                    .collect()
            } else {
                property(node, &["Text"]).unwrap_or_default().to_owned()
            };
            let size = font_size(node, layout);
            let bold = descendant(node, &["FontInfo", "Font"])
                .and_then(|n| property(n, &["IsBold", "Bold"]))
                .is_some_and(is_true);
            if descendant(node, &["FontName", "Font"]).is_some() {
                builder.warn(
                    "dymo_font",
                    location,
                    "Font family and per-span styles were mapped to the base Vellum text style.",
                );
            }
            if property(node, &["BarcodePosition"]).is_some_and(|p| !p.eq_ignore_ascii_case("none"))
            {
                builder.unsupported(location, "Automatic address/POSTNET barcode was omitted.");
            }
            let value = if property(node, &["IsVariable"]).is_some_and(is_true) {
                field(builder, location, Some(&sample))
            } else if let Some(link) =
                property(node, &["LinkedObjectName"]).filter(|p| !p.trim().is_empty())
            {
                field(builder, link, Some(&sample))
            } else {
                Expr::Literal(sample.clone())
            };
            style.add_text(
                builder,
                value,
                &sample,
                size,
                property(node, &["HorizontalAlignment"]),
                bold,
            )
        }
        "BarcodeObject" | "QRCodeObject" | "QrCodeObject" => {
            let data = descendant(node, &["DataString"])
                .and_then(|n| n.text())
                .or_else(|| property(node, &["Text", "Data"]))
                .unwrap_or_default();
            let data = if let Some(link) =
                property(node, &["LinkedObjectName"]).filter(|p| !p.trim().is_empty())
            {
                field(builder, link, Some(data))
            } else {
                Expr::Literal(data.to_owned())
            };
            let symbol =
                property(node, &["BarcodeFormat", "Type"]).unwrap_or(if tag == "BarcodeObject" {
                    "Code128"
                } else {
                    "QR"
                });
            let caption =
                property(node, &["TextPosition"]).is_some_and(|p| !p.eq_ignore_ascii_case("none"));
            style.add_barcode(builder, data, symbol, None, caption, layout.dpi)
        }
        "ShapeObject" | "LineObject" => {
            let kind = match property(node, &["ShapeType", "Shape"])
                .unwrap_or(tag)
                .to_ascii_lowercase()
                .as_str()
            {
                "line" | "lineobject" => "line",
                "circle" | "ellipse" | "oval" => "ellipse",
                "rectangle" | "rect" | "shapeobject" => "rectangle",
                _ => {
                    builder.unsupported(location, "Unsupported DYMO shape.");
                    return Ok(());
                }
            };
            style.add_shape(builder, kind, false, POINT)
        }
        "ImageObject" => {
            let data =
                descendant(node, &["Image", "ImageData", "Base64Image"]).and_then(|n| n.text());
            let Some(data) = data else {
                builder.unsupported(location, "External or unavailable image was omitted.");
                return Ok(());
            };
            let cleaned: String = data.chars().filter(|c| !c.is_whitespace()).collect();
            let png = STANDARD
                .decode(cleaned)
                .ok()
                .filter(|bytes| bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
            if let Some(bytes) = png {
                let content = read_png(&bytes, builder, location)?;
                style.push(builder, content)
            } else {
                builder.unsupported(location, "Only embedded PNG images are imported.");
                Ok(())
            }
        }
        _ => {
            builder.unsupported(
                location,
                format!("DYMO object '{tag}' was not evaluated or imported."),
            );
            Ok(())
        }
    }
}

pub(super) fn brother(
    source: &str,
    props: Option<&str>,
    dpi: Dpi,
) -> Result<Imported, FormatError> {
    let format = InputFormat::Brother;
    let doc = xml(format, source)?;
    let props = props.map(|props| xml(format, props)).transpose()?;
    let root = doc.root_element();
    if !is(root, &["document", "label"]) {
        return Err(FormatError::parse(
            format,
            "root",
            "expected a P-touch document",
        ));
    }
    let layout = Layout {
        builder_format: format,
        location: "paper",
        scale: POINT,
        dpi,
    };
    let paper = descendant(root, &["paper"])
        .ok_or_else(|| FormatError::parse(format, "paper", "missing P-touch paper element"))?;
    let (tape, physical_length) = layout.dimensions(paper)?;
    let landscape =
        property(paper, &["orientation"]).is_some_and(|v| v.eq_ignore_ascii_case("landscape"));
    let auto = property(paper, &["autoLength"]).is_some_and(is_true);
    let background_length = descendant(root, &["backGround"])
        .map(|n| layout.dimensions(n))
        .transpose()?
        .map(|(w, h)| if landscape { w } else { h })
        .filter(|v| *v > 0.0);
    let length = if auto {
        background_length.map_or(physical_length, |v| v + 4.0)
    } else {
        physical_length
    };
    let (w, h) = if landscape {
        (length, tape)
    } else {
        (tape, length)
    };
    let name = props
        .as_ref()
        .and_then(|doc| descendant(doc.root_element(), &["title"]))
        .and_then(|n| n.text())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("Brother P-touch label");
    let mut builder = Builder::new(format, name, w, h)?;
    if auto {
        builder.warn("brother_auto_tape", "paper", "The fitted extent was inferred from the saved printable background plus end margins, or from the saved paper length if the background was absent.");
    }
    if props.is_none() {
        builder.warn("brother_props", "ZIP", "No prop.xml metadata was present.");
    }
    for db in root
        .descendants()
        .filter(|n| is(*n, &["database", "databaseLink"]))
    {
        builder.unsupported(
            super::name(db),
            "External P-touch data sources were not opened.",
        );
    }
    let mut maps = root
        .descendants()
        .filter(|n| is(*n, &["objectMap", "objects"]));
    if let Some(objects) = maps.next() {
        for node in objects.children().filter(Node::is_element) {
            let location = super::name(node);
            let layout = Layout { location, ..layout };
            let tag = node.tag_name().name().to_ascii_lowercase();
            let position = child(node, &["objectStyle", "Bounds", "Position"]).unwrap_or(node);
            let region = layout.region(position)?;
            let style = ObjectStyle::new(
                &mut builder,
                location,
                region,
                property(position, &["angle", "rotation"]),
            );
            match tag.as_str() {
                "text" => {
                    let strings = node
                        .descendants()
                        .filter(|n| is(*n, &["string"]))
                        .filter_map(|n| n.text())
                        .collect::<Vec<_>>();
                    let sample = if strings.is_empty() {
                        property(node, &["data", "value"])
                            .unwrap_or_default()
                            .to_owned()
                    } else {
                        strings.join("")
                    };
                    let bold = descendant(node, &["logFont"])
                        .and_then(|n| property(n, &["weight"]))
                        .and_then(|n| n.parse::<u16>().ok())
                        .is_some_and(|n| n >= 700);
                    if descendant(node, &["logFont"]).is_some() {
                        builder.warn("brother_font", location, "Font family and per-run effects were mapped to the base Vellum text style.");
                    }
                    let align = descendant(node, &["textStyle"])
                        .and_then(|n| property(n, &["horizontalAlignment", "align"]));
                    style.add_text(
                        &mut builder,
                        Expr::Literal(sample.clone()),
                        &sample,
                        font_size(node, layout),
                        align,
                        bold,
                    )?;
                }
                "barcode" => {
                    let metadata =
                        descendant(node, &["barcodeStyle", "barCodeStyle"]).unwrap_or(node);
                    let symbol =
                        property(metadata, &["protocol", "symbology", "type"]).unwrap_or("unknown");
                    let data = property(node, &["data", "value"])
                        .or_else(|| descendant(node, &["data"]).and_then(|n| n.text()))
                        .unwrap_or_default();
                    let caption =
                        property(metadata, &["humanReadable", "showText"]).is_some_and(is_true);
                    style.add_barcode(
                        &mut builder,
                        Expr::Literal(data.to_owned()),
                        symbol,
                        None,
                        caption,
                        layout.dpi,
                    )?;
                }
                "rect" | "rectangle" | "line" | "ellipse" => style.add_shape(
                    &mut builder,
                    &tag,
                    property(node, &["fill"]).is_some_and(is_true),
                    stroke(node, layout)?,
                )?,
                _ => builder.unsupported(
                    location,
                    format!("P-touch object '{tag}' was not imported."),
                ),
            }
        }
    }
    if maps.next().is_some() {
        builder.unsupported("objectMap", "Additional P-touch object maps were omitted.");
    }
    Ok(builder.finish())
}

pub(super) fn glabels(source: &str, dpi: Dpi, fonts: &FontMap) -> Result<Imported, FormatError> {
    let format = InputFormat::Glabels;
    let doc = xml(format, source)?;
    let root = doc.root_element();
    if !is(root, &["Glabels-document"]) {
        return Err(FormatError::parse(
            format,
            "root",
            "expected a Glabels-document",
        ));
    }
    let layout = Layout {
        builder_format: format,
        location: "Template",
        scale: POINT,
        dpi,
    };
    let label = descendant(
        root,
        &[
            "Label-rectangle",
            "Label-round",
            "Label-ellipse",
            "Label-continuous",
            "Label-cd",
        ],
    )
    .ok_or_else(|| FormatError::parse(format, "Template", "missing gLabels stock geometry"))?;
    let (mut w, mut h) = layout.dimensions(label)?;
    if is(label, &["Label-round", "Label-cd"]) {
        let radius = layout.value(label, &["radius"], 0.0)?;
        (w, h) = (radius * 2.0, radius * 2.0);
    }
    let id = property(label, &["id"]);
    let sheets = root
        .children()
        .filter(|n| is(*n, &["Objects"]))
        .collect::<Vec<_>>();
    let objects = sheets
        .iter()
        .copied()
        .find(|n| id.is_some() && property(*n, &["id"]) == id)
        .or_else(|| sheets.first().copied());
    let rotate = objects
        .and_then(|n| property(n, &["rotate"]))
        .is_some_and(is_true);
    if rotate {
        (w, h) = (h, w);
    }
    let title = child(root, &["Template"])
        .and_then(|n| property(n, &["description", "_description", "part"]))
        .unwrap_or("gLabels label");
    let mut builder = Builder::new(format, title, w, h)?;
    if !is(label, &["Label-rectangle"]) || property(label, &["round"]).is_some() {
        builder.warn(
            "glabels_outline",
            "stock",
            "Die-cut stock was represented by its rectangular bounds.",
        );
    }
    if sheets.len() > 1 || descendant(label, &["Layout"]).is_some() {
        builder.warn(
            "glabels_sheet",
            "stock",
            "One label was imported; sheet imposition and duplicate labels were omitted.",
        );
    }
    if child(root, &["Merge"]).is_some() {
        builder.migration_blocker(
            crate::migration::EXTERNAL_MERGE,
            "Merge",
            "Map every referenced merge field to a local record key; external merge data was not opened.",
        );
    }
    if let Some(markup) = child(label, &["Markup-margin"]) {
        let margin = mm(layout.value(markup, &["size"], 0.0)?)?;
        builder.template.stock.margins = ir::Margins {
            top: margin,
            right: margin,
            bottom: margin,
            left: margin,
        };
    }
    for (index, counter) in root
        .descendants()
        .filter(|node| counter_node(*node))
        .enumerate()
    {
        let location = property(counter, &["name", "key", "id"])
            .map_or_else(|| format!("Counter {}", index + 1), str::to_owned);
        builder.require_counter_mapping(location);
    }
    if let Some(variables) = child(root, &["Variables"]) {
        for node in variables.children().filter(|n| is(*n, &["Variable"])) {
            if let Some(key) = property(node, &["name", "key"]).filter(|v| !v.trim().is_empty()) {
                field(
                    &mut builder,
                    key,
                    if counter_node(node) {
                        None
                    } else {
                        property(node, &["value", "initial_value"])
                    },
                );
            }
        }
    }
    if let Some(objects) = objects {
        for (index, node) in objects.children().filter(Node::is_element).enumerate() {
            glabels_object(&mut builder, node, index + 1, layout, fonts)?;
        }
    }
    Ok(builder.finish())
}

fn counter_node(node: Node<'_, '_>) -> bool {
    is(node, &["Counter", "SerialCounter"])
        || (is(node, &["Variable"])
            && property(node, &["kind", "type"])
                .is_some_and(|kind| kind.eq_ignore_ascii_case("counter")))
}

fn glabels_object(
    builder: &mut Builder,
    node: Node<'_, '_>,
    index: usize,
    layout: Layout<'_>,
    fonts: &FontMap,
) -> Result<(), FormatError> {
    let fallback;
    let location = if let Some(name) =
        property(node, &["name", "id"]).filter(|name| !name.trim().is_empty())
    {
        name
    } else {
        fallback = format!("{} {}", node.tag_name().name(), index);
        &fallback
    };
    let layout = Layout { location, ..layout };
    let (x, y, mut w, mut h) = layout.region(node)?;
    if node.descendants().filter(Node::is_element).any(|part| {
        attr(
            part,
            &["color_field", "fill_color_field", "line_color_field"],
        )
        .is_some()
    }) {
        builder.unsupported(location, "A data-driven appearance field was not applied.");
    }
    let transformed = [
        ("a0", 1.0),
        ("a1", 0.0),
        ("a2", 0.0),
        ("a3", 1.0),
        ("a4", 0.0),
        ("a5", 0.0),
    ]
    .iter()
    .any(|(key, identity)| {
        attr(node, &[key]).is_some_and(|value| value.parse::<f64>().ok() != Some(*identity))
    });
    if transformed
        || attr(node, &["affine", "matrix"]).is_some()
        || attr(node, &["shadow"]).is_some_and(is_true)
    {
        let message = "Object affine transform or shadow was not applied.";
        if is(node, &["Object-barcode"]) {
            builder.migration_blocker(crate::migration::REQUIRED_SYMBOL, location, message);
        } else {
            builder.unsupported(location, message);
        }
    }
    let tag = node.tag_name().name();
    if tag == "Object-line" {
        w = layout.value(node, &["dx", "w"], w)?;
        h = layout.value(node, &["dy", "h"], h)?;
    }
    let style = ObjectStyle::new(builder, location, (x, y, w, h), attr(node, &["rotation"]));
    match tag {
        "Object-text" => {
            glabels_fonts(builder, node, location, fonts);
            let fragments = node
                .children()
                .filter(|n| n.is_element() || n.is_text())
                .collect::<Vec<_>>();
            let mut parts = Vec::new();
            for fragment in fragments {
                if fragment.is_text() && fragment.text().is_some_and(|s| s.trim().is_empty()) {
                    continue;
                }
                if is(fragment, &["p"]) && !parts.is_empty() {
                    parts.push(Expr::Literal("\n".into()));
                }
                fragments_to_expr(builder, fragment, &mut parts, 0)?;
            }
            let expression = flatten(parts);
            let sample = if let Expr::Literal(text) = &expression {
                text.as_str()
            } else {
                ""
            }
            .to_owned();
            if descendant(node, &["Span", "p"]).is_some() && attr(node, &["font_family"]).is_none()
            {
                builder.warn(
                    "glabels_font",
                    location,
                    "Run and paragraph formatting was flattened to the base Vellum text style.",
                );
            }
            let bold =
                property(node, &["font_weight"]).is_some_and(|w| w.eq_ignore_ascii_case("bold"));
            style.add_text(
                builder,
                expression,
                &sample,
                font_size(node, layout),
                property(node, &["align", "justify"]),
                bold,
            )
        }
        "Object-box" | "Object-ellipse" | "Object-line" => {
            let kind = if tag == "Object-line" {
                "line"
            } else if tag == "Object-box" {
                "rectangle"
            } else {
                "ellipse"
            };
            let fill = property(node, &["fill_color"])
                .is_some_and(|value| !matches!(value, "0" | "0x00000000"));
            style.add_shape(builder, kind, fill, stroke(node, layout)?)
        }
        "Object-barcode" => {
            let symbol = property(node, &["style", "type"]).unwrap_or("unknown");
            if vendor_symbology(symbol) == Some(Symbology::Code39)
                && property(node, &["checksum"]).is_some_and(is_true)
            {
                builder.migration_blocker(
                    crate::migration::REQUIRED_SYMBOL,
                    location,
                    "Code 39 with a required Mod-43 check character was omitted.",
                );
                return Ok(());
            }
            if property(
                node,
                &["quiet_zone", "wide_narrow_ratio", "error_correction"],
            )
            .is_some()
            {
                builder.migration_blocker(
                    crate::migration::REQUIRED_SYMBOL,
                    location,
                    "An explicit quiet zone, bar ratio, or error-correction setting could not be preserved.",
                );
                return Ok(());
            }
            let text = property(node, &["data", "value"]).unwrap_or_default();
            let value = property(node, &["data_field", "field"])
                .filter(|n| !n.trim().is_empty())
                .map_or_else(
                    || Expr::Literal(text.to_owned()),
                    |name| field(builder, name, None),
                );
            let caption = property(node, &["text", "show_text"]).is_some_and(is_true);
            let module = property(node, &["module", "module_width", "modulewidth"])
                .map(|_| layout.value(node, &["module", "module_width", "modulewidth"], 0.0))
                .transpose()?;
            style.add_barcode(builder, value, symbol, module, caption, layout.dpi)
        }
        _ => {
            builder.unsupported(
                location,
                format!("gLabels object '{tag}' was not imported."),
            );
            Ok(())
        }
    }
}

fn glabels_fonts(builder: &mut Builder, node: Node<'_, '_>, location: &str, fonts: &FontMap) {
    let families = node
        .descendants()
        .filter(Node::is_element)
        .filter_map(|part| attr(part, &["font_family", "font-family"]))
        .map(str::trim)
        .filter(|family| !family.is_empty() && !family.eq_ignore_ascii_case("monospace"))
        .collect::<std::collections::BTreeSet<_>>();
    for family in families {
        match fonts.get(family) {
            Some(FontTarget::Monospace) => builder.warn(
                "migration_font_mapped",
                location,
                format!("Mapped source font {family:?} to built-in monospace; source font metrics are not preserved."),
            ),
            None => builder.migration_blocker(
                crate::migration::REQUIRED_FONT,
                location,
                format!("Source font {family:?} requires an explicit font map."),
            ),
        }
    }
}

fn fragments_to_expr(
    builder: &mut Builder,
    node: Node<'_, '_>,
    output: &mut Vec<Expr>,
    depth: usize,
) -> Result<(), FormatError> {
    if depth > 64 {
        return Err(builder.error("text", "text markup exceeds the supported nesting depth"));
    }
    if is(node, &["NL"]) {
        output.push(Expr::Literal("\n".into()));
    } else if is(node, &["field", "var", "variable"]) {
        if let Some(name) = property(node, &["name", "key"]).filter(|n| !n.trim().is_empty()) {
            output.push(field(builder, name, None));
        } else {
            builder.unsupported("text", "Text fragment has an unnamed field.");
        }
    } else if node.is_text() {
        if let Some(text) = node.text() {
            output.push(Expr::Literal(text.to_owned()));
        }
    } else {
        for child in node.children() {
            fragments_to_expr(builder, child, output, depth + 1)?;
        }
    }
    Ok(())
}
