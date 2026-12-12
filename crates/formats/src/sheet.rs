use std::collections::BTreeSet;

use ir::{Record, Sha256Digest, SheetCell, SheetPreset, Template};

use crate::{Compiled, FormatError, OutputFormat, pdf, scene::Scene};

/// The starting slot and previously used slots on the first sheet of one export.
/// Following sheets always begin at the first slot and use the whole grid.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SheetSelection {
    pub first_cell: Option<SheetCell>,
    pub used_cells: BTreeSet<SheetCell>,
}

/// Place one label per record in row-major order and export a multi-page PDF.
/// This does not change single-label compile or direct-print behavior.
pub fn compile_sheet_pdf(
    template: &Template,
    records: &[Record],
    selection: &SheetSelection,
) -> Result<Compiled, FormatError> {
    compile(template, records, selection, pdf::Pdf::for_batch())
}

fn compile<'a>(
    template: &'a Template,
    records: &[Record],
    selection: &SheetSelection,
    mut pdf: pdf::Pdf<'a>,
) -> Result<Compiled, FormatError> {
    template.validate()?;
    let sheet = template
        .sheet
        .ok_or_else(|| FormatError::render("sheet", "configure a sheet preset first"))?;
    if records.is_empty() {
        return Err(FormatError::render("sheet", "include at least one record"));
    }
    if records.len() > pdf::MAX_BATCH_RECORDS {
        return Err(FormatError::render(
            "sheet",
            format!(
                "export no more than {} records at a time",
                pdf::MAX_BATCH_RECORDS
            ),
        ));
    }
    let open_cells = first_sheet(sheet, selection)?;
    let all_cells = cells(sheet).collect::<Vec<_>>();
    let mut diagnostics = Vec::new();
    let mut remaining = records.iter().enumerate().peekable();
    let mut current_cells = open_cells.as_slice();
    while remaining.peek().is_some() {
        let mut page = pdf.page(sheet.width.mm(), sheet.height.mm())?;
        for (cell, (index, record)) in current_cells.iter().zip(remaining.by_ref()) {
            let origin = sheet.cell_origin(*cell)?;
            let at_record =
                |error| FormatError::render(format!("sheet record {}", index + 1), error);
            let mut scene = Scene::from_validated(template, record, OutputFormat::Pdf, |bytes| {
                pdf.charge(bytes)
            })
            .map_err(at_record)?;
            pdf.paint(&mut page, &mut scene, Some(origin))
                .map_err(at_record)?;
            for mut item in scene.diagnostics {
                item.location = format!("record {} · {}", index + 1, item.location);
                diagnostics.push(item);
            }
        }
        pdf.add_page(page)?;
        current_cells = &all_cells;
    }
    let bytes = pdf.finish()?;
    Ok(Compiled {
        format: OutputFormat::Pdf,
        sha256: Sha256Digest::of(&bytes),
        bytes,
        diagnostics,
    })
}

fn first_sheet(
    sheet: SheetPreset,
    selection: &SheetSelection,
) -> Result<Vec<SheetCell>, FormatError> {
    for cell in selection.first_cell.iter().chain(&selection.used_cells) {
        sheet.cell_origin(*cell).map_err(|_| {
            FormatError::render(
                "sheet",
                format!(
                    "row {}, column {} are outside the grid",
                    cell.row, cell.column
                ),
            )
        })?;
    }
    let free = cells(sheet)
        .filter(|cell| selection.first_cell.is_none_or(|start| *cell >= start))
        .filter(|cell| !selection.used_cells.contains(cell))
        .collect::<Vec<_>>();
    if free.is_empty() {
        return Err(FormatError::render(
            "sheet",
            "the first sheet has no free cells",
        ));
    }
    Ok(free)
}

fn cells(sheet: SheetPreset) -> impl Iterator<Item = SheetCell> {
    (1..=sheet.rows)
        .flat_map(move |row| (1..=sheet.columns).map(move |column| SheetCell { row, column }))
}

#[cfg(test)]
mod tests {
    use ir::{
        Content, EmbeddedFont, Expr, Length, Point, RevisionPackage, TYPOGRAPHY_SCHEMA_VERSION,
        TextDirection, TextOverflow, TypographyStyle, Unit,
    };
    use lopdf::{Document, Object, content::Content as PdfContent};

    use super::*;

    fn mm(value: f64) -> Length {
        Length::new(value, Unit::Mm).unwrap()
    }

    fn sheet_label() -> Template {
        let mut template =
            Template::from_json(include_bytes!("../../../examples/bin-location.vellum")).unwrap();
        template.stock.width = mm(90.0);
        template.stock.height = mm(55.0);
        template.sheet = Some(SheetPreset {
            width: mm(210.0),
            height: mm(297.0),
            origin: Point {
                x: mm(10.0),
                y: mm(10.0),
            },
            rows: 1,
            columns: 2,
            row_pitch: mm(55.0),
            column_pitch: mm(95.0),
        });
        template.elements.truncate(1);
        template
    }

    fn artwork() -> Template {
        let mut template = sheet_label();
        let mut image = template.elements[0].clone();
        image.content = Content::Raster {
            width: 64,
            height: 64,
            grayscale: (0..4096).map(|index| (index % 253) as u8).collect(),
        };
        template.elements[0] = image.clone();
        image.id = "identical-art".into();
        image.bounds.y = mm(20.0);
        template.elements.push(image.clone());
        image.id = "distinct-art".into();
        image.bounds.y = mm(30.0);
        if let Content::Raster { grayscale, .. } = &mut image.content {
            grayscale[0] = 255;
        }
        template.elements.push(image.clone());
        image.id = "reversed-art".into();
        image.bounds.y = mm(40.0);
        image.reverse = true;
        template.elements.push(image);
        template
    }

    #[test]
    fn sheet_reuses_identical_image_streams_across_pages_and_keeps_distinct_art() {
        let template = artwork();
        let count = 5;
        let selection = SheetSelection::default();
        let records = vec![Record::new(); count];
        let result = compile_sheet_pdf(&template, &records, &selection).unwrap();
        let document = Document::load_mem(&result.bytes).unwrap();
        let pages = document.get_pages();
        assert_eq!(pages.len(), 3);
        let mut first_page = Vec::new();
        for (number, id) in pages {
            let content = PdfContent::decode(&document.get_page_content(id).unwrap()).unwrap();
            let resources = document
                .get_dictionary(id)
                .unwrap()
                .get(b"Resources")
                .unwrap()
                .as_dict()
                .unwrap()
                .get(b"XObject")
                .unwrap()
                .as_dict()
                .unwrap();
            let images: Vec<_> = content
                .operations
                .iter()
                .filter(|op| op.operator == "Do")
                .map(|op| {
                    resources
                        .get(op.operands[0].as_name().unwrap())
                        .unwrap()
                        .as_reference()
                        .unwrap()
                })
                .collect();
            assert_eq!(images.len(), if number == 3 { 4 } else { 8 });
            if number == 1 {
                first_page.extend_from_slice(&images[..4]);
            }
            let (cells, _) = images.as_chunks::<4>();
            for cell in cells {
                assert_eq!(cell.as_slice(), first_page.as_slice());
            }
        }
        assert_eq!(first_page[0], first_page[1]);
        assert_ne!(first_page[1], first_page[2]);
        assert_ne!(first_page[2], first_page[3]);
        for (index, object) in first_page.iter().enumerate() {
            let Content::Raster { grayscale, .. } = &template.elements[index].content else {
                panic!("expected fixture raster");
            };
            let actual = document
                .get_object(*object)
                .unwrap()
                .as_stream()
                .unwrap()
                .get_plain_content()
                .unwrap();
            let expected: Vec<_> = grayscale
                .iter()
                .map(|&pixel| if index == 3 { 255 - pixel } else { pixel })
                .collect();
            assert_eq!(actual, expected);
        }
        let image_count = document.objects.values().filter(|object| {
            matches!(object, Object::Stream(stream)
                if stream.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|name| name == b"Image"))
        }).count();
        assert_eq!(image_count, 3);
    }

    #[test]
    fn sheet_refuses_insufficient_work_and_output_budgets() {
        let template = artwork();
        let records = [Record::new()];
        let selection = SheetSelection::default();
        for (work, output) in [(8 * 1024, usize::MAX), (usize::MAX, 512)] {
            let Err(error) = compile(
                &template,
                &records,
                &selection,
                pdf::Pdf::bounded_batch(work, output),
            ) else {
                panic!("sheet export must refuse its exhausted budget");
            };
            assert!(
                error.to_string().contains("export fewer records"),
                "{error}"
            );
        }
    }

    #[test]
    fn sheet_charges_row_cells_and_checks_the_registered_row_region() {
        let mut label = Template::from_json(include_bytes!(
            "../../../qualification/f03/order-lines.vellum"
        ))
        .unwrap();
        label.elements.retain(|element| element.id == "detail");
        label.sheet = sheet_label().sheet;
        let records = [serde_json::from_slice::<Record>(include_bytes!(
            "../../../qualification/f03/order-lines.json"
        ))
        .unwrap()];
        let selection = SheetSelection::default();
        let mut shifted = label.clone();
        shifted.stock_profile = Some(ir::StockProfile {
            offset: Point {
                x: mm(1.0),
                y: Length::ZERO,
            },
            ..Default::default()
        });
        label.elements[0].bounds.x = mm(9.0);
        assert_eq!(
            compile_sheet_pdf(&shifted, &records, &selection)
                .unwrap()
                .bytes,
            compile_sheet_pdf(&label, &records, &selection)
                .unwrap()
                .bytes
        );
        // Isolate cell shaping from PDF writing, which also consumes work.
        let pdf = pdf::Pdf::bounded_batch(4096, usize::MAX);
        let Err(error) = Scene::from_validated(&shifted, &records[0], OutputFormat::Pdf, |bytes| {
            pdf.charge(bytes)
        }) else {
            panic!("row outlines must consume the sheet work budget");
        };
        assert!(
            error.to_string().contains("export fewer records"),
            "{error}"
        );
        shifted.stock_profile.as_mut().unwrap().offset.x = mm(12.0);
        let Err(error) = compile_sheet_pdf(&shifted, &records, &selection) else {
            panic!("registered row region extends past the label edge");
        };
        assert!(
            error
                .to_string()
                .contains("repeating row region crosses the stock edge"),
            "{error}"
        );
    }

    #[test]
    fn rich_sheet_charges_underlined_glyphs_on_registered_stock() {
        let mut template = sheet_label();
        let font = EmbeddedFont::new(
            "Latin".into(),
            include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf").to_vec(),
        )
        .unwrap();
        let digest = font.digest().clone();
        template.fonts.insert(digest.clone(), font);
        template.schema_version = ir::RICH_TEXT_SCHEMA_VERSION;
        template.elements[0].content = Content::RichText {
            spans: vec![ir::TextSpan {
                text: "0042".into(),
                font: None,
                underline: true,
            }],
            style: TypographyStyle {
                size: mm(3.0),
                align: Default::default(),
                direction: TextDirection::Auto,
                overflow: TextOverflow::Error,
                font: digest,
                fallback: vec![],
            },
        };
        template.stock_profile = Some(ir::StockProfile {
            offset: Point {
                x: mm(2.),
                y: mm(1.),
            },
            ..Default::default()
        });
        let records = [Record::new()];
        let selection = SheetSelection::default();
        let registered = compile_sheet_pdf(&template, &records, &selection).unwrap();
        template.elements[0].bounds = template.placed_bounds(template.elements[0].bounds).unwrap();
        template.stock_profile = None;
        assert_eq!(
            registered.bytes,
            compile_sheet_pdf(&template, &records, &selection)
                .unwrap()
                .bytes
        );
        let Err(error) = compile(
            &template,
            &records,
            &selection,
            pdf::Pdf::bounded_batch(4096, usize::MAX),
        ) else {
            panic!("rich glyph outlines must exhaust the low work budget");
        };
        assert!(
            error.to_string().contains("export fewer records"),
            "{error}"
        );
    }

    #[test]
    fn shaped_sheet_round_trips_and_refuses_a_low_work_budget() {
        let legacy =
            Template::from_json(include_bytes!("../../../examples/bin-location.vellum")).unwrap();
        assert!(legacy.sheet.is_none());
        assert!(legacy.fonts.is_empty());
        let legacy = serde_json::to_value(legacy).unwrap();
        assert!(legacy.get("sheet").is_none());
        assert!(legacy.get("fonts").is_none());

        let mut template = sheet_label();
        let bytes = include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf");
        let font = EmbeddedFont::new("Vellum F03 Latin".into(), bytes.to_vec()).unwrap();
        let digest = font.digest().clone();
        template.fonts.insert(digest.clone(), font);
        template.schema_version = TYPOGRAPHY_SCHEMA_VERSION;
        template.elements[0].content = Content::ShapedText {
            value: Expr::Field("zone".into()),
            style: TypographyStyle {
                size: mm(3.0),
                align: Default::default(),
                direction: TextDirection::Auto,
                overflow: TextOverflow::Error,
                font: digest.clone(),
                fallback: vec![],
            },
        };

        let saved = template.canonical_json().unwrap();
        let reopened = Template::from_json(&saved).unwrap();
        assert_eq!(reopened.canonical_json().unwrap(), saved);
        assert_eq!(reopened.sheet, template.sheet);
        assert_eq!(reopened.fonts[&digest].bytes(), bytes);
        let package = RevisionPackage::new(&reopened).unwrap();
        let package: RevisionPackage =
            serde_json::from_slice(&serde_json::to_vec(&package).unwrap()).unwrap();
        let reopened = package.verify().unwrap();
        assert_eq!(reopened, template);

        let selection = SheetSelection::default();
        let records = [Record::new()];
        let original = compile_sheet_pdf(&template, &records, &selection).unwrap();
        let result = compile_sheet_pdf(&reopened, &records, &selection).unwrap();
        assert_eq!(result.bytes, original.bytes);
        let document = Document::load_mem(&result.bytes).unwrap();
        let content = document.get_page_content(document.get_pages()[&1]).unwrap();
        let page = PdfContent::decode(&content).unwrap();
        assert!(page.operations.iter().any(|op| op.operator == "m"));

        let Err(error) = compile(
            &reopened,
            &records,
            &selection,
            pdf::Pdf::bounded_batch(4 * 1024, usize::MAX),
        ) else {
            panic!("shaped text must exhaust the low work budget without a PDF");
        };
        let message = error.to_string();
        assert!(message.contains("sheet record 1"), "{message}");
        assert!(message.contains("export fewer records"), "{message}");
    }
}
