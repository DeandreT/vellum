use super::*;
use crate::{Diagnostic, Severity};

const GUIDANCE: &str = "Render the label in NiceLabel with representative data and a Zebra ZPL driver, print to .zpl/.prn, then supply that capture as the fallback.";

pub(super) fn import(bytes: &[u8], options: &ImportOptions) -> Result<Imported, FormatError> {
    let format = InputFormat::Nicelabel;
    let attempted = (|| {
        let mut archive = archive(format, bytes)?;
        let defined = entry(
            &mut archive,
            format,
            &["label.xml", "labeldefinition.xml", "layout.xml"],
            false,
        )?;
        let source = defined.ok_or_else(|| {
            FormatError::parse(
                format,
                "ZIP",
                format!("no recognized XML layout member. {GUIDANCE}"),
            )
        })?;
        let source = decode_xml(format, &source)?;
        read(&source, options.dpi)
    })();
    let (diagnostics, reason) = match attempted {
        Ok(mut result) => {
            if !result
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Unsupported)
            {
                return Ok(result);
            }
            let diagnostic = Diagnostic::warning("migration_capture_guidance", "layout", GUIDANCE);
            if options.nicelabel_fallback.is_none() {
                result.diagnostics.push(diagnostic);
                return Ok(result);
            }
            (
                result.diagnostics,
                "Unsupported layout behavior; the ZPL capture replaces the imported XML layout."
                    .to_owned(),
            )
        }
        Err(error) if options.nicelabel_fallback.is_some() => (Vec::new(), error.to_string()),
        Err(error) => return Err(error),
    };
    let capture = options
        .nicelabel_fallback
        .as_ref()
        .ok_or_else(|| FormatError::parse(format, "fallback", GUIDANCE))?;
    let mut result = crate::import(InputFormat::Prn, capture, options)?;
    result.diagnostics.extend(diagnostics);
    result
        .diagnostics
        .push(Diagnostic::warning("nicelabel_fallback", "layout", reason));
    Ok(result)
}

fn read(source: &str, dpi: Dpi) -> Result<Imported, FormatError> {
    let format = InputFormat::Nicelabel;
    let doc = xml(format, source)?;
    let root = doc.root_element();
    let label = if is(root, &["Label", "LabelDefinition"])
        && child(root, &["Objects", "LabelObjects", "Elements"]).is_some()
    {
        root
    } else {
        descendant(root, &["Label"]).ok_or_else(|| {
            FormatError::parse(
                format,
                "XML",
                format!("unrecognized NiceLabel layout. {GUIDANCE}"),
            )
        })?
    };
    let units = property(label, &["Unit", "Units", "MeasurementUnit"]).unwrap_or("micrometre");
    let scale = match units.to_ascii_lowercase().as_str() {
        "micrometre" | "micrometer" | "um" | "1/1000mm" => 0.001,
        "mm" | "millimeter" => 1.0,
        "cm" => 10.0,
        "in" | "inch" => 25.4,
        "pt" => POINT,
        "dot" | "dots" => 25.4 / f64::from(dpi.get()),
        _ => {
            return Err(FormatError::parse(
                format,
                "stock",
                format!("unrecognized NiceLabel units '{units}'. {GUIDANCE}"),
            ));
        }
    };
    let layout = Layout {
        builder_format: format,
        location: "stock",
        scale,
        dpi,
    };
    let geometry = child(
        label,
        &["LabelSize", "Size", "Page", "LabelProperties", "Original"],
    )
    .unwrap_or(label);
    let (w, h) = layout.dimensions(geometry)?;
    if w <= 0.0 || h <= 0.0 {
        return Err(FormatError::parse(
            format,
            "stock",
            format!("missing label dimensions. {GUIDANCE}"),
        ));
    }
    let title = property(label, &["name", "title"]).unwrap_or("NiceLabel document");
    let mut builder = Builder::new(format, title, w, h)?;
    if let Some(orientation) =
        property(geometry, &["Orientation"]).filter(|v| !v.eq_ignore_ascii_case("portrait"))
    {
        builder.unsupported("stock", format!("Device orientation '{orientation}' was omitted; stored object coordinates and dimensions were retained."));
    }
    let mut script_list = Vec::new();
    for node in label.descendants().filter(|node| {
        is(
            *node,
            &[
                "Script",
                "ScriptObject",
                "VBScript",
                "PythonScript",
                "Actions",
                "Functions",
                "Database",
            ],
        )
    }) {
        let name = super::name(node);
        if !script_list.contains(&name) {
            script_list.push(name);
            builder.unsupported(
                name,
                "Vendor script, counter, data source or action was not evaluated.",
            );
        }
    }
    for node in label
        .descendants()
        .filter(|node| is(*node, &["Counter", "SerialCounter", "PrinterCounter"]))
    {
        builder.require_counter_mapping(super::name(node));
    }
    if let Some(variables) = child(label, &["Variables", "DataSources"]) {
        for node in variables.children().filter(Node::is_element) {
            nice_variable(&mut builder, node)?;
        }
    }
    let objects = child(label, &["Objects", "LabelObjects", "Elements"])
        .ok_or_else(|| builder.error("layout", format!("no standard object list. {GUIDANCE}")))?;
    for node in objects.children().filter(Node::is_element) {
        object(&mut builder, node, layout)?;
    }
    if root.descendants().filter(|n| is(*n, &["Label"])).count() > 1 {
        builder.unsupported(
            "layout",
            "Additional NiceLabel labels in this archive were omitted.",
        );
    }
    Ok(builder.finish())
}

fn nice_variable(builder: &mut Builder, node: Node<'_, '_>) -> Result<(), FormatError> {
    let Some(name) = property(node, &["name", "id"]).filter(|v| !v.trim().is_empty()) else {
        builder.unsupported(
            node.tag_name().name(),
            "Unnamed or non-variable data source was omitted.",
        );
        return Ok(());
    };
    if !is(node, &["Variable"]) {
        builder.unsupported(name, "External or computed data source was not evaluated.");
        return Ok(());
    }
    let data_type = property(node, &["DataType", "type"]).unwrap_or("Text");
    let data_type_key = data_type.to_ascii_lowercase();
    let kind = match data_type_key.as_str() {
        "0" | "text" | "string" | "counter" | "serialcounter" => ValueType::Text,
        "integer" | "int" => ValueType::Integer,
        "decimal" | "numeric" | "number" => ValueType::Decimal,
        "boolean" | "bool" => ValueType::Boolean,
        "date" => ValueType::Date,
        _ => {
            builder.unsupported(
                name,
                format!("NiceLabel data type '{data_type}' was mapped to Text."),
            );
            ValueType::Text
        }
    };
    let dynamic = matches!(data_type_key.as_str(), "counter" | "serialcounter")
        || property(node, &["IsDynamicValue"]).is_some_and(is_true)
        || property(node, &["IncrementType"]).is_some_and(|v| !matches!(v, "0" | "None" | "none"));
    if dynamic {
        builder.require_counter_mapping(name);
    }
    let raw = if dynamic {
        None
    } else {
        property(node, &["default", "DefaultValue", "InitialValue"]).filter(|v| !v.is_empty())
    };
    let default = raw
        .and_then(|raw| match kind {
            ValueType::Text => Some(Value::Text(raw.into())),
            ValueType::Date => Some(Value::Date(raw.into())),
            ValueType::Integer => raw.parse().ok().map(Value::Integer),
            ValueType::Decimal => raw.parse().ok().map(Value::Decimal),
            ValueType::Boolean => match raw.to_ascii_lowercase().as_str() {
                "true" | "1" => Some(Value::Boolean(true)),
                "false" | "0" => Some(Value::Boolean(false)),
                _ => None,
            },
            ValueType::LookupTable => None,
        })
        .filter(Value::valid);
    if raw.is_some() && default.is_none() {
        builder.unsupported(name, "Invalid variable default was omitted.");
    }
    if builder
        .template
        .variables
        .insert(name.to_owned(), Variable { kind, default })
        .is_some()
    {
        return Err(builder.error(name, "duplicate NiceLabel variable"));
    }
    Ok(())
}

fn object(
    builder: &mut Builder,
    node: Node<'_, '_>,
    layout: Layout<'_>,
) -> Result<(), FormatError> {
    let location = super::name(node);
    let layout = Layout { location, ..layout };
    let kind = if is(node, &["Object", "LabelObject"]) {
        property(node, &["Type", "ObjectType"]).unwrap_or("unknown")
    } else {
        node.tag_name().name()
    };
    let kind = kind.trim().to_ascii_lowercase();
    let frame = child(node, &["Bounds", "Rectangle", "Layout"]).unwrap_or(node);
    let (x, y, mut w, mut h) = layout.region(frame)?;
    if matches!(kind.as_str(), "line" | "lineobject") {
        w = layout.value(frame, &["X2", "EndX"], x + w)? - x;
        h = layout.value(frame, &["Y2", "EndY"], y + h)? - y;
    }
    let style = ObjectStyle::new(
        builder,
        location,
        (x, y, w, h),
        property(node, &["rotation", "angle"]),
    );
    let sample = property(node, &["Text", "Value", "Data", "FixedText"]).unwrap_or_default();
    let reference = property(node, &["Variable", "VariableName", "DataSource", "Field"])
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            child(node, &["DataSource", "Variable"])
                .and_then(|n| property(n, &["name", "ref", "id"]))
        });
    let value = if let Some(reference) = reference {
        field(builder, reference, None)
    } else {
        Expr::Literal(sample.to_owned())
    };
    if descendant(node, &["Expression", "Script", "Counter", "DatabaseField"]).is_some() {
        builder.unsupported(location, "Object expression or vendor script was not evaluated; only literal data or a direct binding was retained.");
    }
    match kind.as_str() {
        "text" | "textobject" | "textbox" | "textboxobject" | "variable" => {
            let bold = descendant(node, &["Font"])
                .and_then(|f| property(f, &["bold"]))
                .is_some_and(is_true);
            if descendant(node, &["Font"]).is_some() {
                builder.warn(
                    "nicelabel_font",
                    location,
                    "Font face and advanced effects were mapped to the base Vellum text style.",
                );
            }
            style.add_text(
                builder,
                value,
                sample,
                font_size(node, layout),
                property(node, &["align", "HorizontalAlignment"]),
                bold,
            )
        }
        "barcode" | "barcodeobject" => {
            let configuration = child(node, &["BarcodeSettings", "BarcodeType"]).unwrap_or(node);
            let symbol = property(configuration, &["Symbology", "BarcodeType", "Code", "Name"])
                .unwrap_or("unknown");
            let module = property(configuration, &["ModuleWidth", "NarrowBarWidth"])
                .map(|_| layout.value(configuration, &["ModuleWidth", "NarrowBarWidth"], 0.0))
                .transpose()?;
            let caption =
                property(configuration, &["HumanReadable", "ShowText"]).is_some_and(is_true);
            style.add_barcode(builder, value, symbol, module, caption, layout.dpi)
        }
        "line" | "lineobject" | "rect" | "rectangle" | "box" | "boxobject" | "ellipse"
        | "ellipseobject" => {
            let shape = if kind.starts_with("line") {
                "line"
            } else if kind.starts_with("ellipse") {
                "ellipse"
            } else {
                "rectangle"
            };
            style.add_shape(
                builder,
                shape,
                property(node, &["fill", "filled"]).is_some_and(is_true),
                stroke(node, layout)?,
            )
        }
        _ => {
            builder.unsupported(
                location,
                format!("NiceLabel object type '{kind}' was omitted."),
            );
            Ok(())
        }
    }
}
