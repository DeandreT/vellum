use std::path::PathBuf;

use editor::studio::{
    Studio, StudioError,
    sheet::{SheetProperty, parse_selection, sheet_artifact},
};
use formats::SheetSelection;
use gpui::{App, Context, Entity, div, prelude::*, px, rgb};
use ir::{SheetPreset, Template};

use crate::{
    app::{BORDER, Desktop, MUTED, SURFACE},
    input::InputLine,
    io,
    panels::{button, heading, label, primary},
};

pub struct SheetPanel {
    fields: [Entity<InputLine>; SheetProperty::ALL.len()],
    records: Entity<InputLine>,
    start: Entity<InputLine>,
    used: Entity<InputLine>,
    output: Entity<InputLine>,
}

impl SheetPanel {
    pub fn new(preset: SheetPreset, cx: &mut Context<Desktop>) -> Self {
        let blank = |prompt, cx: &mut Context<Desktop>| {
            cx.new(|cx| InputLine::new(String::new(), prompt, cx))
        };
        Self {
            fields: SheetProperty::ALL.map(|property| {
                let input =
                    cx.new(|cx| InputLine::new(property.text(preset), property.title(), cx));
                cx.subscribe(&input, |_, _, _, cx| cx.notify()).detach();
                input
            }),
            records: blank("Local JSON file path", cx),
            start: blank("1,1", cx),
            used: blank("1,1; 2,2", cx),
            output: blank("Local sheet PDF path", cx),
        }
    }

    pub fn text(&self, cx: &App) -> [String; SheetProperty::ALL.len()] {
        self.fields
            .each_ref()
            .map(|input| input.read(cx).text().to_owned())
    }

    pub fn sync(&self, preset: SheetPreset, cx: &mut Context<Desktop>) {
        for (property, input) in SheetProperty::ALL.into_iter().zip(&self.fields) {
            input.update(cx, |input, cx| input.set_text(property.text(preset), cx));
        }
    }

    pub fn saved(&self, studio: &Studio, cx: &App) -> bool {
        studio.editor.template().sheet.is_some_and(|preset| {
            SheetProperty::ALL
                .into_iter()
                .zip(&self.fields)
                .all(|(property, input)| input.read(cx).text() == property.text(preset))
        })
    }

    pub fn request(&self, template: &Template, cx: &App) -> Result<SheetExport, StudioError> {
        let selection = parse_selection(self.start.read(cx).text(), self.used.read(cx).text())?;
        let path = |field: &Entity<InputLine>, name: &str| {
            let value = field.read(cx).text().trim();
            if value.is_empty() {
                return Err(StudioError::Input {
                    field: name.into(),
                    expected: "a local file path",
                });
            }
            Ok(PathBuf::from(value))
        };
        Ok(SheetExport {
            records: path(&self.records, "Records file")?,
            output: path(&self.output, "Sheet PDF path")?,
            selection,
            template: template.clone(),
        })
    }
}

pub struct SheetExport {
    records: PathBuf,
    output: PathBuf,
    selection: SheetSelection,
    template: Template,
}

impl SheetExport {
    pub fn run(self) -> Result<String, String> {
        let records = io::read_label(&self.records).map_err(|error| error.to_string())?;
        let artifact = sheet_artifact(&self.template, &records, &self.selection)
            .map_err(|error| error.to_string())?;
        io::export(&self.output, &artifact.bytes).map_err(|error| error.to_string())?;
        let saved = format!("Saved {}", self.output.display());
        Ok(match artifact.diagnostics.first() {
            Some(diagnostic) => {
                format!("{saved} · {} · {}", diagnostic.location, diagnostic.message)
            }
            None => saved,
        })
    }
}

pub fn render(view: &Desktop, panel: &SheetPanel, cx: &mut Context<Desktop>) -> impl IntoElement {
    let can_export = !view.busy && panel.saved(&view.studio, cx);
    div()
        .id("sheet-export-panel")
        .w(px(353.0))
        .flex_shrink_0()
        .overflow_y_scroll()
        .bg(rgb(SURFACE))
        .border_l_1()
        .border_color(rgb(BORDER))
        .p(px(11.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(heading("STOCK", "Sheet PDF"))
        .child(div().text_color(rgb(MUTED)).text_size(px(11.0)).child(
            "Save a reusable grid with the label. Pitch is the distance between neighboring label origins."
        ))
        .child(div().flex().flex_wrap().gap(px(6.0)).children(
            SheetProperty::ALL.into_iter().zip(&panel.fields).map(|(property, input)| {
                div().w(px(148.0)).child(label(property.title(), input.clone()))
            }),
        ))
        .child(
            div().flex().gap(px(5.0))
                .child(button("sheet-apply", "Save preset", false).on_click(
                    cx.listener(|view, _, _, cx| view.apply_sheet(cx)),
                ))
                .when(view.studio.editor.template().sheet.is_some(), |row| {
                    row.child(button("sheet-remove", "Remove preset", false).on_click(
                        cx.listener(|view, _, _, cx| view.remove_sheet(cx)),
                    ))
                }),
        )
        .child(label("Typed records (JSON array)", panel.records.clone()))
        .child(label("Start cell, row,column (optional)", panel.start.clone()))
        .child(label("Used first-sheet cells (optional)", panel.used.clone()))
        .child(label("Sheet PDF path", panel.output.clone()))
        .child(
            primary("export-sheet", "Export sheet PDF")
                .when(!can_export, |button| button.opacity(0.45))
                .on_click(cx.listener(move |view, _, _, cx| {
                    if can_export {
                        view.export_sheet(cx);
                    }
                })),
        )
}
