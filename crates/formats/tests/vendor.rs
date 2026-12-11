use std::io::{Cursor, Write};

use flate2::{Compression, write::GzEncoder};
use formats::{ImportOptions, InputFormat, Severity, import};
use ir::{Content, Expr, Symbology, Value, ValueType};
use zip::{ZipWriter, write::SimpleFileOptions};

fn zip(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, xml) in entries {
        archive
            .start_file(
                *path,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        archive.write_all(xml.as_bytes()).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

#[test]
fn dymo_connect_and_legacy_read_real_schema_shapes() {
    let connect = r#"<DesktopLabel Version="1"><DYMOLabel Version="3">
      <LabelName>Dock 7</LabelName>
      <DYMORect><DYMOPoint><X>0.1</X><Y>0.1</Y></DYMOPoint><Size><Width>4</Width><Height>2</Height></Size></DYMORect>
      <DynamicLayoutManager><LabelObjects>
        <TextObject><Name>Heading</Name>
          <FormattedText><LineTextSpan><TextSpan><Text>Dock 7</Text><FontInfo><FontName>Sans</FontName><FontSize>12</FontSize><IsBold>True</IsBold></FontInfo></TextSpan></LineTextSpan></FormattedText>
          <ObjectLayout><DYMOPoint><X>0.2</X><Y>0.2</Y></DYMOPoint><Size><Width>3</Width><Height>0.25</Height></Size></ObjectLayout>
        </TextObject>
        <BarcodeObject><Name>License plate</Name><BarcodeFormat>Code128Auto</BarcodeFormat><Data><MultiDataString><DataString>DOCK-7</DataString></MultiDataString></Data>
          <ObjectLayout><DYMOPoint><X>0.2</X><Y>0.6</Y></DYMOPoint><Size><Width>3</Width><Height>0.5</Height></Size></ObjectLayout>
        </BarcodeObject>
        <CounterObject><Name>Counter</Name><ObjectLayout><DYMOPoint><X>1</X><Y>1</Y></DYMOPoint><Size><Width>1</Width><Height>1</Height></Size></ObjectLayout></CounterObject>
      </LabelObjects></DynamicLayoutManager>
    </DYMOLabel></DesktopLabel>"#;
    let imported = import(
        InputFormat::Dymo,
        connect.as_bytes(),
        &ImportOptions::default(),
    )
    .unwrap();
    assert_eq!(imported.template.stock.width.mm(), 101.6);
    assert_eq!(imported.template.elements[0].bounds.x.mm(), 2.54);
    assert!(
        matches!(&imported.template.elements[0].content, Content::Text { text, style } if text == "Dock 7" && style.bold)
    );
    assert!(
        matches!(&imported.template.elements[1].content, Content::Barcode { style, .. } if style.symbology == Symbology::Code128)
    );
    assert!(
        imported
            .diagnostics
            .iter()
            .any(|d| d.location == "Counter" && d.severity == Severity::Unsupported)
    );

    let legacy = r#"<DieCutLabel Version="8.0" Units="twips">
      <PaperOrientation>Landscape</PaperOrientation><PaperName>Bin stock</PaperName>
      <DrawCommands><RoundRectangle X="0" Y="0" Width="2880" Height="5760" Rx="100" Ry="100"/></DrawCommands>
      <ObjectInfo><TextObject><Name>Bin</Name><Rotation>Rotation0</Rotation><IsVariable>True</IsVariable>
        <StyledText><Element><String>A07-B12</String><Attributes><Font Family="Sans" Size="14" Bold="True"/></Attributes></Element></StyledText>
      </TextObject><Bounds X="144" Y="288" Width="4500" Height="576"/></ObjectInfo>
    </DieCutLabel>"#;
    let imported = import(
        InputFormat::Dymo,
        legacy.as_bytes(),
        &ImportOptions::default(),
    )
    .unwrap();
    assert_eq!(imported.template.stock.width.mm(), 101.6);
    assert_eq!(imported.template.elements[0].bounds.y.mm(), 5.08);
    assert_eq!(
        imported.template.variables["Bin"].default,
        Some(Value::Text("A07-B12".into()))
    );
    assert!(
        matches!(&imported.template.elements[0].content, Content::Field { value: Expr::Field(name), .. } if name == "Bin")
    );
}

#[test]
fn brother_reads_namespaces_tape_dimensions_and_props() {
    let layout = r#"<pt:document xmlns:pt="urn:pt" xmlns:style="urn:style" xmlns:text="urn:text" xmlns:bar="urn:bar">
      <pt:body><style:sheet><style:paper width="24mm" height="100mm" orientation="landscape" autoLength="false"/></style:sheet>
      <pt:objectMap>
        <text:text><pt:objectStyle x="4pt" y="5pt" width="200pt" height="22pt" angle="0"/>
          <text:ptFontInfo><text:logFont name="Sans" weight="700"/><text:fontExt size="14pt"/></text:ptFontInfo>
          <text:stringItem><text:string>DOCK-17</text:string></text:stringItem>
        </text:text>
        <bar:barcode><pt:objectStyle x="4pt" y="30pt" width="240pt" height="26pt"/><bar:barcodeStyle protocol="CODE128"/><pt:data>RNO-17</pt:data></bar:barcode>
        <pt:image><pt:objectStyle x="6pt" y="20pt" width="30pt" height="25pt"/></pt:image>
      </pt:objectMap></pt:body>
    </pt:document>"#;
    let props = r#"<prop xmlns:dc="urn:dc"><dc:title>Dock fixture</dc:title></prop>"#;
    let bytes = zip(&[("label.xml", layout), ("prop.xml", props)]);
    let imported = import(InputFormat::Brother, &bytes, &ImportOptions::default()).unwrap();
    assert_eq!(imported.template.name, "Dock fixture");
    assert_eq!(
        (
            imported.template.stock.width.mm(),
            imported.template.stock.height.mm()
        ),
        (100.0, 24.0)
    );
    assert!(
        matches!(&imported.template.elements[0].content, Content::Text { text, style } if text == "DOCK-17" && style.bold)
    );
    assert!(
        matches!(&imported.template.elements[1].content, Content::Barcode { value: Expr::Literal(data), .. } if data == "RNO-17")
    );
    assert!(imported.diagnostics.iter().any(|d| d.location == "image"));
}

#[test]
fn glabels_imports_xml_and_gzip_with_text_and_geometry() {
    let source = r#"<Glabels-document xmlns="urn:glabels" version="4.0">
      <Template part="BIN" description="Bin position"><Label-rectangle id="0" width="100mm" height="45mm"><Markup-margin size="2mm"/><Layout nx="1" ny="1"/></Label-rectangle></Template>
      <Objects id="0" rotate="False">
        <Object-text x="4mm" y="4mm" w="90mm" h="12mm" font_size="15pt" align="Center"><p>Bin: <field name="location"/></p></Object-text>
        <Object-box x="2mm" y="2mm" w="96mm" h="40mm" line_width="1pt"/>
        <Object-line x="2mm" y="18mm" dx="96mm" dy="0mm" line_width="1pt"/>
        <Object-barcode x="4mm" y="22mm" w="80mm" h="15mm" style="code128" data_field="location"/>
      </Objects><Merge source="not-opened.csv"/>
    </Glabels-document>"#;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(source.as_bytes()).unwrap();
    let gzip = encoder.finish().unwrap();
    let plain = import(
        InputFormat::Glabels,
        source.as_bytes(),
        &ImportOptions::default(),
    )
    .unwrap();
    let zipped = import(InputFormat::Glabels, &gzip, &ImportOptions::default()).unwrap();
    assert_eq!(plain.template, zipped.template);
    assert_eq!(plain.template.elements.len(), 4);
    assert_eq!(plain.template.stock.margins.left.mm(), 2.0);
    assert!(plain.template.variables.contains_key("location"));
    assert!(matches!(
        plain.template.elements[2].content,
        Content::Line { .. }
    ));
    assert!(plain.diagnostics.iter().any(|d| d.location == "Merge"));
}

#[test]
fn glabels_keeps_line_breaks_and_uses_fitting_modules_without_changing_checksum_semantics() {
    let source = br#"<Glabels-document>
     <Template><Label-rectangle id="0" width="100mm" height="60mm"/></Template>
     <Objects id="0" rotate="False">
       <Object-text x="4mm" y="4mm" w="50mm" h="12mm" a0="1.0" a1="0" a2="0" a3="1" a4="0" a5="0" shadow="False"><Span>Dock<NL/>Seven</Span></Object-text>
       <Object-barcode id="retail" x="4mm" y="20mm" w="36mm" h="20mm" style="EAN-13" data="4006381333931"/>
       <Object-barcode id="checksummed" x="45mm" y="20mm" w="50mm" h="20mm" style="Code39" data="DOCK" checksum="True"/>
     </Objects></Glabels-document>"#;
    let doc = import(InputFormat::Glabels, source, &ImportOptions::default()).unwrap();
    assert_eq!(doc.template.elements.len(), 2);
    assert!(
        matches!(&doc.template.elements[0].content, Content::Text { text, .. } if text == "Dock\nSeven")
    );
    assert!(
        doc.diagnostics
            .iter()
            .all(|d| !d.message.contains("affine"))
    );
    assert!(
        doc.diagnostics
            .iter()
            .any(|d| d.location == "checksummed" && d.severity == Severity::Unsupported)
    );
    formats::compile(
        &doc.template,
        &ir::Record::new(),
        formats::OutputFormat::Png,
        Default::default(),
    )
    .unwrap();
}

#[test]
fn nicelabel_reads_standard_objects_and_switches_to_requested_capture() {
    let source = r#"<LabelDefinition><Label name="SKU stock"><Size Width="100000" Height="45000"/>
      <Variables><Variable><Name>lot</Name><DataType>Text</DataType><DefaultValue>LOT77</DefaultValue></Variable>
      <Variable name="count" type="integer" default="24"/></Variables>
      <Objects><TextObject name="Heading" text="PALLET"><Bounds X="4000" Y="2000" Width="50000" Height="7000"/><Font size="12pt"/></TextObject>
      <TextObject name="Lot" variable="lot"><Bounds X="4000" Y="11000" Width="50000" Height="7000"/></TextObject>
      <Box name="Frame" x="2000" y="1000" w="95000" h="42000" stroke="250"/>
      <Line x="2000" y="20000" x2="97000" y2="20000" stroke="250"/>
      <Barcode x="4000" y="23000" w="88000" h="15000" symbology="code128" variable="lot" modulewidth="300"/>
      <Script name="Scripted serialization">never execute</Script></Objects>
    </Label></LabelDefinition>"#;
    let bytes = zip(&[("document/label.xml", source)]);
    let options = ImportOptions::default();
    let parsed = import(InputFormat::Nicelabel, &bytes, &options).unwrap();
    assert_eq!(parsed.template.elements.len(), 5);
    assert_eq!(parsed.template.stock.width.mm(), 100.0);
    assert_eq!(parsed.template.variables["count"].kind, ValueType::Integer);
    assert!(
        matches!(&parsed.template.elements[4].content, Content::Barcode { value: Expr::Field(name), .. } if name == "lot")
    );
    assert!(
        parsed
            .diagnostics
            .iter()
            .any(|d| d.message.contains("print to .zpl/.prn"))
    );

    let options = ImportOptions {
        nicelabel_fallback: Some(b"^XA^PW812^LL350^FO20,30^FDAlready rendered^FS^XZ".to_vec()),
        ..options
    };
    let fallback = import(InputFormat::Nicelabel, &bytes, &options).unwrap();
    assert_eq!(fallback.template.elements.len(), 1);
    assert!(
        fallback
            .diagnostics
            .iter()
            .any(|d| d.code == "nicelabel_fallback")
    );
    assert!(import(InputFormat::Nicelabel, b"opaque binary", &options).is_ok());
}

#[test]
fn counter_migration_does_not_use_the_saved_start_as_live_state() {
    let source = r#"<LabelDefinition><Label name="Serial carton"><Size Width="101600" Height="152400"/>
        <Variables><Variable name="LOT-SEQ" type="integer" IncrementType="1"
            InitialValue="0001" NextValue="0043"/></Variables>
        <Objects><Barcode name="Serial" x="12700" y="48000" w="78000" h="21000"
            symbology="Code39" variable="LOT-SEQ"/></Objects>
    </Label></LabelDefinition>"#;
    let bytes = zip(&[("label.xml", source)]);
    let doc = import(InputFormat::Nicelabel, &bytes, &ImportOptions::default()).unwrap();
    assert_eq!(doc.template.variables["LOT-SEQ"].default, None);
    assert!(
        doc.require_resolved()
            .unwrap_err()
            .to_string()
            .contains("live-state")
    );
    let mapped = doc
        .map_fields(&[("LOT-SEQ".into(), "lot_serial".into())].into())
        .unwrap();
    assert!(mapped.require_resolved().is_err());
}

#[test]
fn xml_external_entities_are_not_read_and_archive_layout_must_be_present() {
    let bad = br#"<!DOCTYPE DesktopLabel [<!ENTITY ref SYSTEM "file:///etc/passwd">]><DesktopLabel>&ref;</DesktopLabel>"#;
    let options = ImportOptions::default();
    assert!(import(InputFormat::Dymo, bad, &options).is_err());
    assert!(
        import(
            InputFormat::Brother,
            &zip(&[("prop.xml", "<prop/>")]),
            &options
        )
        .is_err()
    );
    assert!(
        import(
            InputFormat::Nicelabel,
            &zip(&[("metadata.xml", "<meta/>")]),
            &options
        )
        .unwrap_err()
        .to_string()
        .contains("Print")
            || import(
                InputFormat::Nicelabel,
                &zip(&[("metadata.xml", "<meta/>")]),
                &options
            )
            .unwrap_err()
            .to_string()
            .contains("print to")
    );
}
