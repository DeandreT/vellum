use formats::{
    CompileOptions, FormatError, ImportOptions, InputFormat, OutputFormat, compile, import,
};
use ir::{Content, Dpi, Expr, Record, Rotation, Symbology, Value};

// Original fixtures based on public command reference syntax.
const ZPL: &[u8] = b"^XA\n^PW812^LL1218^LH0,0^CI28\n\
^FXVellum test fixture^FS\n\
^FO40,48^A0N,24,14^FH_^FDDock _5E7^FS\n\
^FO88,104^BY4^BCN,264,N,N,N,N^FD>;>800000123456789012343^FS\n\
^FO48,400^GB120,4,4,B,0^FS\n\
^XZ\n";

const ZPL_GOLDEN: &str = "^XA\n^PW812^LL1218^LH0,0^CI28\n\
^FO40,48^A0N,24,14^FH_^FDDock _5E7^FS\n\
^FO88,104^BY4^BCN,264,N,N,N,N^FD>;>800000123456789012343^FS\n\
^FO48,400^GB120,4,4,B,0^FS\n\
^XZ\n";

fn literal(element: &ir::Element) -> &str {
    match &element.content {
        Content::Text { text, .. } => text,
        Content::Barcode {
            value: Expr::Literal(text),
            ..
        } => text,
        content => panic!("not literal: {content:?}"),
    }
}

#[test]
fn zpl_golden_round_trip_preserves_stock_text_gs1_and_box() {
    let parsed = import(InputFormat::Zpl, ZPL, &ImportOptions::default()).unwrap();
    let elements = &parsed.template.elements;
    assert_eq!(elements.len(), 3);
    assert_eq!(parsed.template.stock.width.mm(), 101.6);
    assert_eq!(literal(&elements[0]), "Dock ^7");
    assert_eq!(literal(&elements[1]), "(00)000123456789012343");
    assert!(matches!(
        elements[1].content,
        Content::Barcode {
            style: ir::BarcodeStyle {
                symbology: Symbology::Gs1128,
                ..
            },
            ..
        }
    ));
    let record = Record::new();
    let compiled = compile(
        &parsed.template,
        &record,
        OutputFormat::Zpl,
        CompileOptions::default(),
    )
    .unwrap();
    assert_eq!(compiled.bytes, ZPL_GOLDEN.as_bytes());
    let recovered = import(InputFormat::Zpl, &compiled.bytes, &ImportOptions::default()).unwrap();
    assert_eq!(recovered.template, parsed.template);
    for target in [OutputFormat::Svg, OutputFormat::Html, OutputFormat::Pdf] {
        compile(
            &recovered.template,
            &record,
            target,
            CompileOptions::default(),
        )
        .unwrap();
    }
}

#[test]
fn thermal_code39_uses_validated_ratio_and_clears_underlying_ink() {
    let input = b"^XA^PW812^LL1218^FO100,100^BY2,2^B3N,N,100,N,N^FDAB12345^FS^XZ";
    let mut imported = import(InputFormat::Zpl, input, &ImportOptions::default())
        .unwrap()
        .template;
    let options = CompileOptions::default();
    let data = Record::new();
    let printed = compile(&imported, &data, OutputFormat::Zpl, options).unwrap();
    assert!(
        std::str::from_utf8(&printed.bytes)
            .unwrap()
            .contains("^BY2,2.0^B3")
    );

    let block = import(
        InputFormat::Zpl,
        b"^XA^PW812^LL1218^FO60,80^GB400,140,140^FS^XZ",
        &ImportOptions::default(),
    )
    .unwrap()
    .template
    .elements
    .remove(0);
    imported.elements[0].id = "barcode".into();
    imported.elements.insert(0, block);
    let printed = compile(&imported, &data, OutputFormat::Zpl, options).unwrap();
    assert!(
        printed
            .diagnostics
            .iter()
            .any(|d| d.location == "barcode" && d.message.contains("quiet zones"))
    );
    let recovered = import(InputFormat::Zpl, &printed.bytes, &ImportOptions::default()).unwrap();
    let Content::Raster {
        width, grayscale, ..
    } = &recovered.template.elements[0].content
    else {
        panic!("expected printer graphic");
    };
    let pixel = |x: usize, y: usize| grayscale[y * *width as usize + x];
    assert_eq!(pixel(65, 102), 0);
    assert_eq!(pixel(85, 102), 255);
    assert_eq!(pixel(100, 102), 0);
}

#[test]
fn token_mapping_keeps_matrix_origins_and_other_barcode_types_are_diagnosed() {
    let options = ImportOptions {
        tokens: [("%VAL%".into(), "value".into())].into(),
        ..Default::default()
    };
    let data = Record::from([("value".into(), Value::Text("DOCK17".into()))]);
    let source =
        b"^XA^PW812^LL1218^FO60,100^BQN,2,3^FDMA,%VAL%^FS^FO60,400^BXN,3,200^FD%VAL%^FS^XZ";
    let doc = import(InputFormat::Prn, source, &options).unwrap().template;
    let printed = compile(&doc, &data, OutputFormat::Zpl, CompileOptions::default()).unwrap();
    let printed = std::str::from_utf8(&printed.bytes).unwrap();
    assert!(printed.contains("^FO60,100^BQ"));
    assert!(printed.contains("^FO60,400^BX"));

    let source = b"SIZE 4,6\nCLS\nBARCODE 50,75,\"128M\",50,0,0,2,4,\"12345678\"\nPRINT 1\n";
    let doc = import(InputFormat::Tspl, source, &options).unwrap();
    assert!(doc.template.elements.is_empty());
    assert!(doc.diagnostics.iter().any(|d| d.message.contains("128M")));
    let source = b"! 0 200 200 600 1\nB I2OF5 2 30 50 100 100 12345678\nPRINT\n";
    let doc = import(InputFormat::Cpcl, source, &options).unwrap();
    assert!(doc.template.elements.is_empty());
    assert!(doc.diagnostics.iter().any(|d| d.message.contains("I2OF5")));
}

#[test]
fn zpl_field_number_types_orientation_reverse_and_graphics() {
    let bytes = b"^XA^PW812^LL1218^CF0,24,14^FT100,150^A0R,24,14^FR^FN7^FDsample^FS\
        ^FO50,300^GFA,2,2,1,FF00^FS^XA";
    assert!(import(InputFormat::Zpl, bytes, &ImportOptions::default()).is_err());
    let bytes = b"^XA^PW812^LL1218^CF0,24,14^FT100,150^A0R,24,14^FR^FN7^FDsample^FS\
        ^FO50,300^GFA,2,2,1,!^FS^XZ";
    assert!(import(InputFormat::Zpl, bytes, &ImportOptions::default()).is_err());
    let bytes = b"^XA^PW812^LL1218^CF0,24,14^FT100,150^A0R,24,14^FR^FN7^FDsample^FS\
        ^FO50,300^GFA,2,2,1,!:^FS^FO90,310^FO90,310^FO90,310^FS^XZ";
    let doc = import(InputFormat::Zpl, bytes, &ImportOptions::default())
        .unwrap()
        .template;
    let e = &doc.elements[0];
    assert_eq!(e.rotation, Rotation::Degree90);
    assert!(e.reverse);
    assert_eq!(e.bounds.x.dots(Dpi::THERMAL), 124);
    assert_eq!(
        doc.variables["field_7"].default,
        Some(Value::Text("sample".into()))
    );
    assert!(
        matches!(&doc.elements[1].content, Content::Raster { width: 8, height: 2, grayscale } if *grayscale == vec![0; 16])
    );
}

#[test]
fn zpl_barcode_command_subset_is_editable() {
    let zpl = b"^XA^PW812^LL1218\
        ^FO80,50^BQ N,2,3^FDMA,DOCK-7^FS\
        ^FO80,180^BXN,3,200^FDLOT7^FS\
        ^FO80,300^BY2,3^B3N,N,60,N,N^FDA07^FS\
        ^FO80,440^BEN,60,N,N^FD400638133393^FS\
        ^FO80,560^BUN,60,N,N,Y^FD03600029145^FS^XZ";
    let parsed = import(InputFormat::Zpl, zpl, &ImportOptions::default()).unwrap();
    let symbols = parsed
        .template
        .elements
        .iter()
        .map(|e| match e.content {
            Content::Barcode { style, .. } => style.symbology,
            _ => panic!("expected barcode"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        symbols,
        [
            Symbology::Qr,
            Symbology::DataMatrix,
            Symbology::Code39,
            Symbology::Ean13,
            Symbology::Upca
        ]
    );
    let bytes = compile(
        &parsed.template,
        &Record::new(),
        OutputFormat::Zpl,
        CompileOptions::default(),
    )
    .unwrap()
    .bytes;
    let text = String::from_utf8(bytes).unwrap();
    assert!(
        ["^BQ", "^BX", "^B3", "^BE", "^BU"]
            .into_iter()
            .all(|command| text.contains(command))
    );
}

#[test]
fn epl2_import_compile_native_and_binary_image() {
    let mut sample = b"N\r\nq812\r\nQ1218,20\r\nA40,50,0,3,1,1,N,\"DOCK, 7\"\r\n\
        B60,160,0,1,2,6,70,N,\"A07-B12\"\r\nLO40,260,120,4\r\nX40,290,3,160,350\r\nGW50,400,2,2,"
        .to_vec();
    sample.extend_from_slice(&[0xff, 0x00, 0x0a, 0x0d]);
    sample.extend_from_slice(b"\r\nP1\r\n");
    let doc = import(InputFormat::Epl, &sample, &ImportOptions::default()).unwrap();
    assert_eq!(literal(&doc.template.elements[0]), "DOCK, 7");
    assert_eq!(literal(&doc.template.elements[1]), "A07-B12");
    assert_eq!(doc.template.stock.gap.dots(Dpi::THERMAL), 20);
    assert!(
        matches!(&doc.template.elements[4].content, Content::Raster { grayscale, .. } if grayscale[..16] == [255,255,255,255,255,255,255,255,0,0,0,0,0,0,0,0])
    );
    let mut native = doc.template.clone();
    native.elements.pop();
    let record = Record::new();
    let rendered = compile(
        &native,
        &record,
        OutputFormat::Epl,
        CompileOptions::default(),
    )
    .unwrap();
    let output = String::from_utf8(rendered.bytes).unwrap();
    assert!(
        ["q812", "Q1218,20", "A40,50", "B60,160", "LO", "X", "P1"]
            .into_iter()
            .all(|cmd| output.contains(cmd))
    );
    let rendered = compile(
        &doc.template,
        &record,
        OutputFormat::Epl,
        CompileOptions::default(),
    )
    .unwrap();
    let parsed = import(InputFormat::Epl, &rendered.bytes, &ImportOptions::default()).unwrap();
    assert!(matches!(
        parsed.template.elements[0].content,
        Content::Raster {
            width: 812,
            height: 1218,
            ..
        }
    ));
}

#[test]
fn tspl2_and_cpcl_have_native_and_fallback_paths() {
    let fixtures = [
        (InputFormat::Tspl, OutputFormat::Tspl, &b"SIZE 101.6 mm,152.4 mm\r\nGAP 2 mm,0 mm\r\nDIRECTION 0,0\r\nCLS\r\n\
          TEXT 40,60,\"3\",0,1,1,\"PICK ZONE\"\r\nBARCODE 60,130,\"128\",80,0,0,2,6,\"ZONE-A\"\r\n\
          QRCODE 60,250,M,3,A,0,M2,\"DOCK-7\"\r\nDMATRIX 60,420,40,40,x3,\"LOT7\"\r\n\
          BAR 40,520,100,5\r\nBOX 40,560,300,620,3\r\nPRINT 1,1\r\n"[..],
         &["TEXT ", "BARCODE ", "QRCODE ", "DMATRIX ", "BAR ", "BOX ", "PRINT 1,1"][..], 6),
        (InputFormat::Cpcl, OutputFormat::Cpcl, &b"! 0 200 200 1218 1\r\nPAGE-WIDTH 812\r\nTEXT 7 0 40 60 PICK ZONE\r\n\
          B 128 2 30 80 60 130 ZONE-A\r\nLINE 40 520 140 520 5\r\nBOX 40 560 300 620 4\r\nFORM\r\nPRINT\r\n"[..],
         &["TEXT ", "BARCODE ", "LINE ", "BOX ", "PRINT\r\n"][..], 4),
    ];
    for (input, output, fixture, commands, count) in fixtures {
        let mut doc = import(input, fixture, &ImportOptions::default())
            .unwrap()
            .template;
        assert_eq!(doc.elements.len(), count);
        assert_eq!(literal(&doc.elements[0]), "PICK ZONE");
        assert_eq!(literal(&doc.elements[1]), "ZONE-A");
        let bytes = compile(&doc, &Record::new(), output, CompileOptions::default())
            .unwrap()
            .bytes;
        let output_text = String::from_utf8(bytes.clone()).unwrap();
        for command in commands {
            assert!(
                output_text.contains(command),
                "{output:?} missing {command}"
            );
        }
        assert_eq!(
            import(input, &bytes, &ImportOptions::default())
                .unwrap()
                .template
                .elements
                .len(),
            count
        );
        doc.elements[0].reverse = true;
        let bytes = compile(&doc, &Record::new(), output, CompileOptions::default())
            .unwrap()
            .bytes;
        assert!(matches!(
            import(input, &bytes, &ImportOptions::default())
                .unwrap()
                .template
                .elements[0]
                .content,
            Content::Raster { .. }
        ));
    }
}

#[test]
fn bartenders_tokens_are_exact_editable_and_binaries_are_refused() {
    let options = ImportOptions {
        tokens: [
            ("{{LOC}}".into(), "location".into()),
            ("%ORD%".into(), "order".into()),
            ("{{UNUSED}}".into(), "unused".into()),
        ]
        .into(),
        ..Default::default()
    };
    let fixture = b"^XA^PW812^LL1218^FO40,50^FDTo {{LOC}} / %ORD%^FS^FO100,160^BY2^BCN,60,N,N,N,A^FD%ORD%^FS^XZ";
    let parsed = import(InputFormat::Prn, fixture, &options).unwrap();
    assert!(parsed.diagnostics.iter().any(|d| d.code == "unused_token"));
    assert!(
        matches!(&parsed.template.elements[0].content, Content::Field { value: Expr::Concat(parts), .. } if parts.len() == 4)
    );
    assert!(
        matches!(&parsed.template.elements[1].content, Content::Barcode { value: Expr::Field(name), .. } if name == "order")
    );
    let data = Record::from([
        ("location".into(), Value::Text("RNO".into())),
        ("order".into(), Value::Text("SO123".into())),
    ]);
    let compiled = compile(
        &parsed.template,
        &data,
        OutputFormat::Zpl,
        CompileOptions::default(),
    )
    .unwrap();
    assert!(
        String::from_utf8(compiled.bytes)
            .unwrap()
            .contains("^FDTo RNO / SO123^FS")
    );
    assert!(matches!(
        import(InputFormat::Btw, b"\xffBTWARE\x00", &options),
        Err(FormatError::BarTenderBinary)
    ));
    assert!(
        import(InputFormat::Prn, b"generic print capture", &options)
            .unwrap_err()
            .to_string()
            .contains("Print to File")
    );
}

#[test]
fn malformed_and_unsupported_commands_are_actionable() {
    let options = ImportOptions::default();
    assert!(import(InputFormat::Zpl, b"^XA^FOno,1^FDtest^FS^XZ", &options).is_err());
    assert!(import(InputFormat::Epl, b"N\nGW0,0,10,100,x\nP1\n", &options).is_err());
    assert!(
        import(
            InputFormat::Tspl,
            b"QRCODE 1,1,M,2,\"X\"\nPRINT 1\n",
            &options
        )
        .is_err()
    );
    assert!(import(InputFormat::Cpcl, b"TEXT 7 0 1 2 bad\nPRINT\n", &options).is_err());
    let imported = import(InputFormat::Zpl, b"^XA^B7N^FDunhandled^FS^XZ", &options).unwrap();
    assert!(imported.template.elements.is_empty());
    assert!(
        imported
            .diagnostics
            .iter()
            .any(|d| d.location.contains("^B7"))
    );
}

#[test]
fn zpl_resident_fonts_field_blocks_rotated_origins_gs1_91_and_gfa_without_fs() {
    let zpl = b"^XA^PW812^LL1218^LH0,0\
        ^FO40,40^AQ0,0,0^FDWAREHOUSE HEADER^FS\
        ^FO40,100^A0N,24,14^FB200,3,0,C,0^FDALPHA BETA GAMMA DELTA\\&LINE TWO\\&^FS\
        ^FO20,240^BY2^BCR,100,N,N,N,N^FD>;>891BIN-04>83712^FS\
        ^FO300,240^A0B,24,14^FDSIDE^FS\
        ^FO50,700^GFA,2,2,1,FF00^FO80,700^A0N,20,12^FB180,2,0,D,0^FDAFTER GRAPHIC^FS\
        ^XZ";
    let imported = import(InputFormat::Zpl, zpl, &ImportOptions::default()).unwrap();
    let elements = &imported.template.elements;
    assert_eq!(elements.len(), 6);

    assert_eq!(literal(&elements[0]), "WAREHOUSE HEADER");
    assert!(
        imported
            .diagnostics
            .iter()
            .any(|d| d.code == "zpl_font" && d.location.contains("^AQ"))
    );

    let Content::Text { text, style } = &elements[1].content else {
        panic!("expected field block text");
    };
    assert_eq!(style.align, ir::Align::Center);
    assert!(text.contains('\n'), "expected wrapped ^FB lines: {text:?}");
    assert!(text.ends_with("LINE TWO"));
    assert_eq!(elements[1].bounds.width.dots(Dpi::THERMAL), 200);

    // ^FO20,240 with ^BCR,100 must keep its visual left edge at x = 20 dots (anchor x = 120).
    assert_eq!(elements[2].rotation, Rotation::Degree90);
    assert_eq!(elements[2].bounds.x.dots(Dpi::THERMAL), 120);
    assert_eq!(literal(&elements[2]), "(91)BIN-04(37)12");

    // ^FO300,240 with 270-degree text keeps visual top-left at (300, 240).
    assert_eq!(elements[3].rotation, Rotation::Degree270);
    assert_eq!(elements[3].bounds.x.dots(Dpi::THERMAL), 300);
    assert!(elements[3].bounds.y.dots(Dpi::THERMAL) > 240);

    // ^GFA without ^FS before ^FO80,700 still imports both the graphic and following text.
    assert!(matches!(
        elements[4].content,
        Content::Raster {
            width: 8,
            height: 2,
            ..
        }
    ));
    assert_eq!(literal(&elements[5]), "AFTER GRAPHIC");
    assert!(imported.diagnostics.iter().any(|d| d.code == "missing_fs"));

    // All elements including the near-edge rotated GS1-128 barcode must compile cleanly to PNG and ZPL.
    for target in [OutputFormat::Png, OutputFormat::Zpl] {
        compile(
            &imported.template,
            &Record::new(),
            target,
            CompileOptions::default(),
        )
        .unwrap();
    }
}
