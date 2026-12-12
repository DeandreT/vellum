use std::{io as std_io, path::PathBuf};

use editor::studio::batch::batch_artifact;
use gpui::{App, Context, Entity, div, prelude::*, px, rgb};
use ir::Template;

use crate::{
    app::{BORDER, Desktop, MUTED, SURFACE},
    input::InputLine,
    io,
    panels::{heading, label, primary},
};

pub struct BatchPanel {
    fields: [Entity<InputLine>; 4],
}

const TITLES: [&str; 4] = [
    "Typed records (JSON array)",
    "Back design (optional)",
    "Leading separator (optional)",
    "Batch PDF path",
];

impl BatchPanel {
    pub fn new(cx: &mut Context<Desktop>) -> Self {
        Self {
            fields: TITLES.map(|title| cx.new(|cx| InputLine::new(String::new(), title, cx))),
        }
    }

    pub fn request(&self, front: &Template, cx: &App) -> Result<BatchExport, String> {
        let [records, back, separator, output] = self.fields.each_ref().map(|field| {
            let path = field.read(cx).text().trim();
            (!path.is_empty()).then(|| PathBuf::from(path))
        });
        Ok(BatchExport {
            front: front.clone(),
            records: records.ok_or("Enter a local typed JSON records path.")?,
            back,
            separator,
            output: output.ok_or("Enter the batch PDF output path.")?,
        })
    }
}

pub struct BatchExport {
    front: Template,
    records: PathBuf,
    back: Option<PathBuf>,
    separator: Option<PathBuf>,
    output: PathBuf,
}

fn read_layout(path: PathBuf) -> std_io::Result<(String, Vec<u8>)> {
    let bytes = io::read_label(&path)?;
    Ok((path.to_string_lossy().into_owned(), bytes))
}

impl BatchExport {
    pub fn run(self) -> Result<String, String> {
        let records = io::read_label(&self.records).map_err(|error| error.to_string())?;
        let back = self
            .back
            .map(read_layout)
            .transpose()
            .map_err(|error| error.to_string())?;
        let separator = self
            .separator
            .map(read_layout)
            .transpose()
            .map_err(|error| error.to_string())?;
        let artifact = batch_artifact(
            &self.front,
            &records,
            back.as_ref()
                .map(|(name, bytes)| (name.as_str(), bytes.as_slice())),
            separator
                .as_ref()
                .map(|(name, bytes)| (name.as_str(), bytes.as_slice())),
        )
        .map_err(|error| error.to_string())?;
        io::export(&self.output, &artifact.bytes).map_err(|error| error.to_string())?;
        let saved = format!("Saved {}", self.output.display());
        Ok(match artifact.diagnostics.first() {
            Some(item) => format!("{saved} · {} · {}", item.location, item.message),
            None => saved,
        })
    }
}

pub fn render(view: &Desktop, panel: &BatchPanel, cx: &mut Context<Desktop>) -> impl IntoElement {
    div()
        .id("batch-pdf-panel")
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
        .child(heading("LAYOUT", "Batch PDF"))
        .child(div().text_size(px(11.0)).text_color(rgb(MUTED)).child(
            "The open label is the front. Use the same oriented stock for an optional .vellum or .vpack back and separator. The separator uses saved defaults.",
        ))
        .children(TITLES.into_iter().zip(&panel.fields).map(|(title, input)| label(title, input.clone())))
        .child(primary("export-batch", "Export batch PDF")
            .when(view.busy, |button| button.opacity(0.45))
            .on_click(cx.listener(|view, _, _, cx| view.export_batch(cx))))
}
