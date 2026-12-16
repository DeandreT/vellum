use super::*;
use crate::FontTarget;
use flate2::{Compression, write::ZlibEncoder};
use std::io::Write;

fn wide(out: &mut Vec<u8>, s: &str) {
    out.extend(WIDE);
    out.push(s.encode_utf16().count().try_into().unwrap());
    out.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
}

fn class(out: &mut Vec<u8>, name: &str) {
    out.extend([255, 255, 1, 0]);
    out.extend((name.len() as u16).to_le_bytes());
    out.extend(name.as_bytes());
}

fn event(out: &mut Vec<u8>, name: &str) {
    wide(out, name);
    out.extend([5, 128]);
    wide(out, "");
    out.extend([255; 2]);
}

fn container(body: &[u8]) -> Vec<u8> {
    let mut file = SIGNATURE.to_vec();
    file.extend(
        b"Document: Test; ArchiveVersion=111055\r\n<Templates>1</Templates>\r\n----\r\n\x1a",
    );
    file.extend(
        [VERSION, 2, 0, VERSION, 100, 10002]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    wide(&mut file, "");
    file.extend([0; 4]);
    for _ in 0..2 {
        // Deliberately not decodable as an image.
        file.extend(16u32.to_le_bytes());
        file.extend(b"\x89PNG\r\n\x1a\nIEND\xaeB`\x82");
    }
    file.extend([0, 1]);
    let mut zip = ZlibEncoder::new(file, Compression::fast());
    zip.write_all(body).unwrap();
    zip.finish().unwrap()
}

fn design() -> Vec<u8> {
    design_with_regular(false)
}

fn design_with_regular(mixed: bool) -> Vec<u8> {
    let mut d = vec![];
    wide(&mut d, "BarTender");
    wide(&mut d, "idbtlf");
    let page = d.len();
    d.extend(PAGE);
    d.extend(
        [2000, 1000, 0, 0, 0, 0, 0, 2000, 1000, 1, 1]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    d.resize(page + 1357, 0);
    class(&mut d, "FormatData");
    d.extend([0; 3236]);
    event(&mut d, "Procedures for All Events");
    event(&mut d, "Functions and Subs");
    d.extend([0; 35]);
    d.extend(1u32.to_le_bytes());
    wide(&mut d, "Demo");
    d.extend(1u32.to_le_bytes());
    wide(&mut d, "");
    let count = if mixed { 2 } else { 1 };
    d.extend([0, 0, 0, 0, 1, 2, 0, 0, 0, count, 0]);
    class(&mut d, "TextData");
    let object = d.len();
    d.extend([250, 125, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes));
    wide(&mut d, "");
    wide(&mut d, "");
    d.push(1);
    wide(&mut d, "");
    d.extend([0; 4]);
    wide(&mut d, "");
    d.extend([0, 1]);
    d.extend([0; 22]);
    wide(&mut d, "Title");
    d.extend(objects::GUID);
    d.extend([0, 255, 255, 0]);
    wide(&mut d, "");
    d.extend([0, 0, 0, 0, 1, 0, 3, 128]);
    wide(&mut d, "");
    d.extend([0; 4]);
    wide(&mut d, "");
    d.extend(1u32.to_le_bytes());
    for s in ["1", "999999", "1"] {
        wide(&mut d, s);
    }
    d.extend(
        [0, 1, 0, 0, 0, 0, 0, 0, 1]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    d.extend([0; 450]);
    event(&mut d, "OnProcessData");
    event(&mut d, "OnPostSerialize");
    event(&mut d, "Functions and Subs");
    d.extend([0; 521]);
    wide(&mut d, "(???) ???-????");
    wide(&mut d, "");
    d.extend([255; 4]);
    wide(&mut d, "Demo 0007");
    d.push(1);
    wide(&mut d, "");
    d.extend([255, 255, 255, 254, 255, 0, 0, 0]);
    d.extend([255; 8]);
    let start = d.len();
    d.extend([0; 90]);
    d.extend((-200i32).to_le_bytes());
    d.extend([0; 12]);
    d.extend(700u32.to_le_bytes());
    d.extend([0; 8]);
    d.extend("Test Face".encode_utf16().flat_map(u16::to_le_bytes));
    d.resize(start + 528, 0);
    wide(&mut d, "<ErrorHandling></ErrorHandling>\n");
    d.extend([255, 255]);
    if mixed {
        let mut second = d[object..].to_vec();
        second[4..8].copy_from_slice(&500u32.to_le_bytes());
        let weight = start - object + 106;
        second[weight..weight + 4].copy_from_slice(&400u32.to_le_bytes());
        d.extend(0x800du16.to_le_bytes());
        d.extend(second);
    }
    d.extend([count, 0, 14, 0]);
    if mixed {
        d.extend([15, 0]);
    }
    d.extend([255; 6]);
    d.extend([0; 26]);
    let tail = d.len();
    class(&mut d, "BackgroundData");
    d.resize(tail + 6914, 0);
    class(&mut d, "DialogData");
    d.resize(tail + 15706, 0);
    wide(&mut d, "");
    d.extend([255, 255, 1]);
    d
}

#[test]
#[cfg(feature = "workstation")]
fn mixed_family_needs_both_weights_and_preserves_mapping_keys() {
    use crate::{ImportMappings, preflight_btw, workstation};
    let source = container(&design_with_regular(true));
    let mut maps = ImportMappings::default();
    let initial = preflight_btw(&source, &maps);
    assert!(initial.blocked);
    assert_eq!(initial.resources.len(), 2);
    assert_eq!(initial.resources[0].family, "Test Face");
    assert_eq!(initial.resources[0].requested, "Test Face Bold");
    assert_eq!(initial.resources[1].requested, "Test Face");
    let regular = FontTarget::Substitute(workstation::carlito(400).unwrap());
    maps.fonts.insert("Test Face".into(), regular.clone());
    assert!(preflight_btw(&source, &maps).blocked);
    maps.fonts.insert("Test Face Bold".into(), regular);
    assert!(preflight_btw(&source, &maps).blocked);
    maps.fonts.insert(
        "Test Face Bold".into(),
        FontTarget::Substitute(workstation::carlito(700).unwrap()),
    );
    let result = maps
        .import(InputFormat::Btw, &source, &Default::default(), None)
        .unwrap();
    result.require_resolved().unwrap();
    let saved = ir::Template::from_json(&result.template.canonical_json().unwrap()).unwrap();
    assert_eq!(crate::relink(&saved, &maps.fonts).unwrap(), saved);
    let report = crate::preflight(&saved);
    assert!(!report.blocked);
    for (original, row) in initial.resources.iter().zip(report.resources) {
        assert_eq!(original.requested, row.requested);
        assert_eq!(original.weight, row.resolved.unwrap().weight);
    }
}

#[test]
#[cfg(feature = "workstation")]
fn offline_substitution_keeps_text_and_only_exports_glyph_pixels() {
    use crate::{ImportMappings, OutputFormat, compile, preflight_btw, workstation};
    let original = container(&design());
    let mut maps = ImportMappings::default();
    let missing = preflight_btw(&original, &maps);
    assert!(missing.blocked);
    assert_eq!(missing.resources[0].requested, "Test Face");
    let bold = workstation::carlito(700).unwrap();
    maps.fonts
        .insert("Test Face".into(), FontTarget::Linked(bold.clone()));
    assert!(preflight_btw(&original, &maps).blocked);
    maps.fonts
        .insert("Test Face".into(), FontTarget::Substitute(bold.clone()));
    let result = maps
        .import(InputFormat::Btw, &original, &Default::default(), None)
        .unwrap();
    result.require_resolved().unwrap();
    let package = ir::RevisionPackage::new(&result.template).unwrap();
    let data = serde_json::to_vec(&package).unwrap();
    assert!(data.len() < 4096);
    let template = ir::RevisionPackage::reopen(&data, &ir::Sha256Digest::of(&data)).unwrap();
    assert_eq!(template, result.template);
    assert!(template.fonts[&bold.sha256].bytes().is_empty());
    let report = crate::preflight(&template);
    assert!(!report.blocked);
    assert_eq!(report.resources[0].status, "substituted");
    assert_eq!(report.resources[0].source, "builtin");
    assert_eq!(report.resources[0].resolved.as_ref(), Some(&bold));
    for format in [
        OutputFormat::Svg,
        OutputFormat::Html,
        OutputFormat::Pdf,
        OutputFormat::Png,
        OutputFormat::Zpl,
    ] {
        let output = compile(&template, &Default::default(), format, Default::default()).unwrap();
        assert!(!output.bytes.is_empty());
        let text = String::from_utf8_lossy(&output.bytes);
        if matches!(format, OutputFormat::Svg | OutputFormat::Html) {
            assert!(text.contains("data:image/png;base64,"));
            assert!(!text.contains("<path"));
        }
        if format == OutputFormat::Pdf {
            assert!(text.contains("/SMask"));
            assert!(!text.contains("/FontFile"));
        }
    }
}

#[test]
#[cfg(feature = "workstation")]
fn session_link_must_be_restored_after_reopen() {
    use crate::{ImportMappings, OutputFormat, compile, workstation};
    let font = include_bytes!("../../../../qualification/f03/fonts/VellumF03Latin.ttf");
    let id = workstation::register(font.to_vec()).unwrap();
    let mut body = design();
    let name = "Test Face"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let pos = body.windows(name.len()).position(|s| s == name).unwrap();
    body[pos - 12..pos - 8].copy_from_slice(&400u32.to_le_bytes());
    let family: Vec<_> = id
        .family
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    body[pos..pos + family.len()].copy_from_slice(&family);
    let mut maps = ImportMappings::default();
    maps.fonts
        .insert(id.family.clone(), FontTarget::Linked(id.clone()));
    let result = maps
        .import(
            InputFormat::Btw,
            &container(&body),
            &Default::default(),
            None,
        )
        .unwrap();
    result.require_resolved().unwrap();
    let bytes = result.template.canonical_json().unwrap();
    assert!(bytes.len() < 4096);
    workstation::clear();
    let template = ir::Template::from_json(&bytes).unwrap();
    assert!(crate::preflight(&template).blocked);
    for format in [
        OutputFormat::Png,
        OutputFormat::Svg,
        OutputFormat::Html,
        OutputFormat::Pdf,
        OutputFormat::Zpl,
    ] {
        assert!(compile(&template, &Default::default(), format, Default::default()).is_err());
    }
    assert_eq!(workstation::register(font.to_vec()).unwrap(), id);
    assert_eq!(crate::preflight(&template).resources[0].status, "exact");
    assert_eq!(crate::relink(&template, &maps.fonts).unwrap(), template);
    compile(
        &template,
        &Default::default(),
        OutputFormat::Svg,
        Default::default(),
    )
    .unwrap();
    workstation::clear();
    maps.fonts.insert(
        id.family,
        FontTarget::Substitute(workstation::carlito(400).unwrap()),
    );
    let replacement = crate::relink(&template, &maps.fonts).unwrap();
    compile(
        &replacement,
        &Default::default(),
        OutputFormat::Pdf,
        Default::default(),
    )
    .unwrap();
    assert!(crate::preflight(&template).blocked);
}

#[test]
fn reads_editable_text() {
    let file = container(&design());
    let blocked = import(&file, &FontMap::new()).unwrap();
    assert!(blocked.require_resolved().is_err());
    let result = import(
        &file,
        &FontMap::from([("Test Face".into(), FontTarget::Monospace)]),
    )
    .unwrap();
    result.require_resolved().unwrap();
    let mut t = result.template;
    assert_eq!(t.stock.width.mm(), 50.8);
    assert_eq!(t.elements.len(), 1);
    assert_eq!(t.elements[0].bounds.x.mm(), 6.35);
    let ir::Content::Text { text, style } = &mut t.elements[0].content else {
        panic!()
    };
    assert_eq!(text, "Demo 0007");
    assert!(style.bold);
    *text = "Changed".into();
    assert_eq!(
        ir::Template::from_json(&t.canonical_json().unwrap()).unwrap(),
        t
    );
}

#[test]
fn rejects_invalid_containers() {
    let file = container(&design());
    for end in [0, 12, 80, file.len() - 1] {
        assert!(unpack(&file[..end]).is_err());
    }
    let mut damaged = file.clone();
    *damaged.last_mut().unwrap() ^= 1;
    assert!(unpack(&damaged).is_err());
    let mut extra = file;
    extra.push(0);
    assert!(unpack(&extra).is_err());
    assert!(unpack(b"<Label/>").is_err());
}

#[test]
fn saved_grid_retains_gs1_framing_and_separator() {
    use ir::Symbology::{Gs1DataMatrix, Gs1DataMatrixSquare};
    let hri = "(01)09506000134352(10)LOT(21)A1";
    // AI 10 is variable length and needs a separator before AI 21.
    let saved = barcode::encode(Gs1DataMatrixSquare(24), hri).unwrap();
    assert_eq!((saved.width(), saved.height()), (24, 24));
    assert_eq!(saved.human_readable(), hri);
    for family in [Gs1DataMatrix, Gs1DataMatrixSquare(24)] {
        let code = barcode::encode(family, hri).unwrap();
        assert_eq!(code.human_readable(), hri);
        assert!(barcode::encode(family, "(01)09506000134353(21)A1").is_err());
    }
    assert!(barcode::encode(Gs1DataMatrixSquare(10), hri).is_err());
    let gs1 = expr::gs1::Gs1Data::parse_hri(hri).unwrap();
    assert_eq!(gs1.wire(), "010950600013435210LOT\u{1d}21A1");
}

#[test]
fn blocked_layout_cannot_be_cleared_by_rebinding() {
    let mut builder = Builder::new(InputFormat::Btw, "Demo", 30., 20.).unwrap();
    builder.migration_blocker(
        crate::migration::DYNAMIC_LAYOUT,
        "art",
        "Missing required layer behavior.",
    );
    let mapped = builder.finish().map_fields(&Default::default()).unwrap();
    assert!(mapped.require_resolved().is_err());
    assert!(mapped.require_conversion(false).is_err());
    assert!(mapped.require_conversion(true).is_err());
}

#[test]
fn jpeg_rejects_invalid_dimensions_and_combined_expansion() {
    // Generate an independent baseline frame header with a single quantizer.
    // Its entropy data is intentionally absent: size must fail before decoding.
    let frame = |w: u16, h: u16| {
        let mut bytes = vec![255, 216, 255, 219, 0, 67, 0];
        bytes.extend([1; 64]);
        bytes.extend([255, 192, 0, 17, 8]);
        bytes.extend(h.to_be_bytes());
        bytes.extend(w.to_be_bytes());
        bytes.extend([
            3, 1, 17, 0, 2, 17, 0, 3, 17, 0, 255, 218, 0, 12, 3, 1, 0, 2, 0, 3, 0, 0, 63, 0, 255,
            217,
        ]);
        bytes
    };
    let mut b = Builder::new(InputFormat::Btw, "Art", 50., 50.).unwrap();
    assert!(jpeg_color(&frame(8193, 10), &mut b, "art").is_err());
    assert!(jpeg_color(&frame(4096, 4096), &mut b, "art").is_err());
    assert!(jpeg(&[255, 216, 255, 217], &mut b, "art").is_err());
    b.reserve_raster(ir::MAX_RETAINED_PIXELS as u64 - 1, "first")
        .unwrap();
    let error = jpeg_color(&frame(2, 2), &mut b, "art").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("total decoded raster pixel limit")
    );
}

#[test]
fn rejects_incomplete_designs() {
    let mut d = design();
    let at = d.windows(8).position(|s| s == b"TextData").unwrap();
    d[at - 8] = 2;
    assert!(import(&container(&d), &FontMap::new()).is_err());
    d[at - 8] = 1;
    d[at..at + 8].copy_from_slice(b"FormData");
    assert!(import(&container(&d), &FontMap::new()).is_err());
    let d = design();
    for end in [at, at + 38, d.len() - 15714, d.len() - 1] {
        assert!(import(&container(&d[..end]), &FontMap::new()).is_err());
    }
}
