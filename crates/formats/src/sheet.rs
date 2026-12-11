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
    template.validate()?;
    let sheet = template
        .sheet
        .ok_or_else(|| FormatError::render("sheet", "configure a sheet preset first"))?;
    if records.is_empty() {
        return Err(FormatError::render("sheet", "include at least one record"));
    }
    let open_cells = first_sheet(sheet, selection)?;
    let all_cells = cells(sheet).collect::<Vec<_>>();
    let mut pdf = pdf::Pdf::new();
    let mut diagnostics = Vec::new();
    let mut remaining = records.iter().enumerate().peekable();
    let mut current_cells = open_cells.as_slice();
    while remaining.peek().is_some() {
        let mut page = pdf::Page::new(sheet.width.mm(), sheet.height.mm());
        for (cell, (index, record)) in current_cells.iter().zip(remaining.by_ref()) {
            let origin = sheet.cell_origin(*cell)?;
            let at_record =
                |error| FormatError::render(format!("sheet record {}", index + 1), error);
            let mut scene = Scene::new(template, record, OutputFormat::Pdf).map_err(at_record)?;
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
