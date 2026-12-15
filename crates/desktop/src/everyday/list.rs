//! A list owns a separate preview editor. Neither corrections nor row changes
//! enter the label's history, preview inputs, saved defaults or recent files.
use std::{collections::BTreeSet, path::Path, sync::Arc};

use editor::{
    Editor,
    studio::{
        Artifact, Sample, Studio, StudioError,
        batch::batch_artifact,
        list::{Cell, ListError, RecordList, affected_layers},
    },
};
use formats::{FormatError, OutputFormat, Severity};
use gpui::{
    Context, Div, Entity, Image, ImageFormat, ObjectFit, PathPromptOptions, RenderImage, Window,
    div, img, prelude::*, px, rgb,
};
use ir::{Template, Value};

use super::{action, caption, column, dark, gold, hint, priority, row, title};
use crate::{
    app::{ACCENT, BLUE, BORDER, Desktop, SURFACE, TEXT},
    input::{FieldEvent, InputLine},
    io, panels,
};

const ERROR: u32 = 0xa73524;
const COLUMNS: usize = 4;

#[derive(Debug)]
struct Review {
    rows: Vec<usize>,
    pdf: Artifact,
}

pub(crate) struct WorkingList {
    name: String,
    link: Option<(u64, String)>,
    records: Arc<RecordList>,
    studio: Studio,
    fields: Vec<String>,
    field: usize,
    render_field: Option<usize>,
    row: usize,
    input: Entity<InputLine>,
    focus_input: bool,
    scroll: gpui::ScrollHandle,
    matching: Option<usize>,
    defaults: BTreeSet<String>,
    selected: BTreeSet<usize>,
    all: bool,
    review: Option<Review>,
    checking: bool,
    leaving: bool,
    image: Option<Arc<RenderImage>>,
    pending: Option<Option<Arc<RenderImage>>>,
    issue: Option<String>,
    pub(crate) message: String,
    pub(crate) saved_path: Option<std::path::PathBuf>,
    show_path: bool,
}

fn read(path: &Path) -> Result<RecordList, String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if !ext.eq_ignore_ascii_case("csv") && !ext.eq_ignore_ascii_case("json") {
        return Err("Choose a CSV file with column names or a typed JSON list.".into());
    }
    let data = io::read_label(path).map_err(|_| "Cannot read this list. Choose a local file.")?;
    if ext.eq_ignore_ascii_case("csv") {
        RecordList::from_csv(&data)
    } else {
        RecordList::from_json(&data)
    }
    .map_err(|e| e.to_string())
}

fn cell_text(cell: Option<&Cell>) -> String {
    match cell {
        Some(Cell::Input(v) | Cell::Typed(Value::Text(v) | Value::Date(v))) => v.clone(),
        Some(Cell::Typed(Value::Integer(v))) => v.to_string(),
        Some(Cell::Typed(Value::Decimal(v))) => v.to_string(),
        Some(Cell::Typed(Value::Boolean(v))) => v.to_string(),
        Some(Cell::Typed(Value::LookupTable(t))) => format!("{} rows", t.rows.len()),
        None => String::new(),
    }
}

fn example(text: &str) -> String {
    if text.trim().is_empty() {
        return "Missing".into();
    }
    let mut value = text
        .chars()
        .take(36)
        .collect::<String>()
        .replace(['\r', '\n'], " ");
    if value.len() < text.len() {
        value.push('…');
    }
    value
}

// Batch diagnostics number output pages. Translate them back to the original
// source rows, including for sparse selections.
fn source_row(message: &str, rows: &[usize]) -> Option<usize> {
    let n = message
        .strip_prefix("record ")?
        .split_whitespace()
        .next()?
        .parse::<usize>()
        .ok()?;
    rows.get(n.checked_sub(1)?).copied()
}

fn describe(error: &ListError) -> String {
    if let ListError::Cell {
        row,
        field,
        message,
    } = error
    {
        let label = caption(field);
        if message == "Missing value." || message.starts_with("Fill in ") {
            return format!("Row {row} · Enter the {}.", label.to_lowercase());
        }
        return format!("Row {row} · {label}: {message}");
    }
    error.to_string()
}

#[derive(Debug)]
struct Problem {
    row: Option<usize>,
    field: Option<String>,
    message: String,
}

fn prepare(records: &RecordList, template: &Template, rows: Vec<usize>) -> Result<Review, Problem> {
    let bytes = records.export_json(template, &rows).map_err(|e| {
        let (row, field) = match &e {
            ListError::Cell { row, field, .. } => (Some(*row), Some(field.clone())),
            _ => (None, None),
        };
        Problem {
            row,
            field,
            message: describe(&e),
        }
    })?;
    let pdf = batch_artifact(template, &bytes, None, None).map_err(|e| {
        if let StudioError::Format(FormatError::Render { location, message }) = &e
            && let Some(row) = source_row(location, &rows)
        {
            return Problem {
                row: Some(row),
                field: None,
                message: format!("Row {row} · {message}"),
            };
        }
        Problem {
            row: None,
            field: None,
            message: e.to_string(),
        }
    })?;
    Ok(Review { rows, pdf })
}

impl WorkingList {
    pub(super) fn new(
        name: String,
        records: RecordList,
        original: &Studio,
        link: Option<(u64, String)>,
        cx: &mut Context<Desktop>,
    ) -> Result<Self, String> {
        let mut studio = Studio::new(Sample::Carton).map_err(|e| e.to_string())?;
        studio.editor =
            Editor::new(original.editor.template().clone()).map_err(|e| e.to_string())?;
        studio.dpi = original.dpi;
        let mut fields: Vec<_> = studio.editor.template().variables.keys().cloned().collect();
        if link.is_some() {
            let selector = studio
                .editor
                .template()
                .operator_form
                .as_ref()
                .and_then(|form| form.fields.first())
                .ok_or("Reopen the mapped form.")?;
            fields.retain(|key| key != &selector.variable);
        }
        fields.sort_by_key(|s| priority(s));
        if fields.is_empty() || records.columns().next().is_none() {
            return Err("Choose a label with fields and a list with named columns.".into());
        }
        let input = cx.new(|cx| {
            let mut line = InputLine::new(String::new(), "Enter a value for this row", cx);
            line.roomy = true;
            line
        });
        cx.subscribe(&input, |v, input, event, cx| {
            let Some(list) = v.list.as_mut() else { return };
            if input != list.input || list.review.is_some() || list.checking || list.leaving {
                return;
            }
            if let FieldEvent::Changed(text) = event {
                let column = list.column().to_owned();
                match Arc::make_mut(&mut list.records).correct(list.row, &column, text) {
                    Ok(()) => {
                        list.message.clear();
                        list.preview(cx);
                    }
                    Err(e) => list.message = e.to_string(),
                }
                cx.notify();
            }
        })
        .detach();
        let mut list = Self {
            name,
            link,
            records: Arc::new(records),
            studio,
            fields,
            field: 0,
            render_field: None,
            row: 1,
            input,
            focus_input: false,
            scroll: gpui::ScrollHandle::new(),
            matching: None,
            defaults: BTreeSet::new(),
            selected: BTreeSet::new(),
            all: true,
            review: None,
            checking: false,
            leaving: false,
            image: None,
            pending: None,
            issue: None,
            message: String::new(),
            saved_path: None,
            show_path: false,
        };
        list.show(1, None, cx);
        Ok(list)
    }

    fn column(&self) -> &str {
        self.records.column(&self.fields[self.field])
    }

    fn mapped(&self, field: &str) -> bool {
        self.records
            .columns()
            .any(|c| c == self.records.column(field))
    }

    fn unmatched(&self) -> Option<usize> {
        self.fields
            .iter()
            .position(|f| !self.defaults.contains(f) && !self.mapped(f))
    }

    fn show(&mut self, number: usize, field: Option<usize>, cx: &mut Context<Desktop>) {
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.row = number;
        self.message.clear();
        self.saved_path = None;
        self.show_path = false;
        self.matching = None;
        let errors = self
            .records
            .row_errors(self.studio.editor.template(), number);
        self.field = field
            .or_else(|| self.unmatched())
            .or_else(|| {
                self.fields.iter().position(|name| {
                    errors
                        .iter()
                        .any(|e| matches!(e, ListError::Cell { field, .. } if field == name))
                })
            })
            .unwrap_or(self.field);
        self.preview(cx);
        if field.is_none()
            && let Some(index) = self.render_field
        {
            self.field = index;
        }
        let text = cell_text(self.records.cell(number, self.column()));
        self.input.update(cx, |line, cx| line.set_text(text, cx));
    }

    fn preview(&mut self, cx: &Context<Desktop>) {
        // Queue a blank paper even if validation, rendering or decoding fails.
        self.pending = Some(None);
        self.render_field = None;
        if self.link.is_some() {
            // The selector is injected only after the operator picks a linked set.
            return;
        }
        let result = self.records.preview(&mut self.studio, self.row);
        if let Some(i) = self.unmatched() {
            self.issue = Some(format!("Match {} to a column.", caption(&self.fields[i])));
            return;
        }
        if let Err(e) = result {
            self.issue = Some(describe(&e));
            return;
        }
        let image = self
            .studio
            .render(OutputFormat::Png)
            .map_err(|e| {
                if let StudioError::Editor(editor::EditError::Format(
                    FormatError::Barcode { element, .. } | FormatError::Binding { element, .. },
                )) = &e
                {
                    self.render_field = self.fields.iter().position(|name| {
                        affected_layers(self.studio.editor.template(), name)
                            .contains(&element.as_str())
                    });
                }
                e.to_string()
            })
            .and_then(|p| {
                Image::from_bytes(ImageFormat::Png, p.bytes)
                    .to_image_data(cx.svg_renderer())
                    .map_err(|e| e.to_string())
            });
        match image {
            Ok(img) => {
                self.pending = Some(Some(super::display_image(
                    &self.studio,
                    img,
                    super::decoder(cx),
                )));
                self.issue = None;
            }
            Err(e) => self.issue = Some(format!("Row {} · {e}", self.row)),
        }
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Desktop>) {
        let number = if let Some(review) = &self.review {
            let i = review.rows.binary_search(&self.row).expect("reviewed row");
            review.rows[if forward {
                (i + 1).min(review.rows.len() - 1)
            } else {
                i.saturating_sub(1)
            }]
        } else if forward {
            (self.row + 1).min(self.records.row_count())
        } else {
            self.row.saturating_sub(1).max(1)
        };
        self.show(number, None, cx);
    }
}

impl Desktop {
    pub(crate) fn choose_list(&mut self, cx: &mut Context<Self>) {
        self.choose_list_for(None, cx);
    }

    pub(super) fn choose_list_for(&mut self, link: Option<(u64, String)>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.ui.picker = true;
        let linking = link.is_some();
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                if link.is_some() {
                    "Link CSV to choice"
                } else {
                    "Use a list · CSV or JSON"
                }
                .into(),
            ),
        });
        cx.spawn(async move |entity, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(paths))) => {
                    cx.background_executor()
                        .spawn(async move {
                            let path = paths.first().ok_or("Choose a list.")?;
                            if linking
                                && !path
                                    .extension()
                                    .is_some_and(|ext| ext.eq_ignore_ascii_case("csv"))
                            {
                                return Err("Choose a CSV file with column names.".to_owned());
                            }
                            let name = path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned();
                            read(path).map(|records| Some((name, records)))
                        })
                        .await
                }
                Ok(Ok(None)) => Ok(None),
                _ => Err("Could not open the file chooser.".into()),
            };
            let _ = entity.update(cx, |v, cx| {
                v.busy = false;
                v.ui.picker = false;
                match result.and_then(|picked| {
                    picked
                        .map(|(name, records)| WorkingList::new(name, records, &v.studio, link, cx))
                        .transpose()
                }) {
                    Ok(list) => v.list = list,
                    Err(e) => v.notice = e,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn check_rows(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let list = self.list.as_mut().unwrap();
        w.focus(&self.focus);
        if !list.all && list.selected.is_empty() {
            list.message = "Select at least one row or choose All rows.".into();
            cx.notify();
            return;
        }
        if let Some(i) = list.unmatched() {
            list.show(list.row, Some(i), cx);
            list.matching = Some(0);
            cx.notify();
            return;
        }
        let rows = if list.all {
            (1..=list.records.row_count()).collect()
        } else {
            list.selected.iter().copied().collect()
        };
        list.checking = true;
        let records = list.records.clone();
        let template = list.studio.editor.template().clone();
        let task = cx
            .background_executor()
            .spawn(async move { prepare(&records, &template, rows) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |v, cx| {
                let Some(list) = &mut v.list else { return };
                list.checking = false;
                match result {
                    Ok(mut review) => {
                        review
                            .pdf
                            .diagnostics
                            .extend_from_slice(v.studio.editor.import_diagnostics());
                        list.show(review.rows[0], None, cx);
                        list.review = Some(review);
                    }
                    Err(problem) if v.numbering.is_some() => {
                        v.numbering.as_mut().unwrap().error = problem.message;
                        v.list = None;
                    }
                    Err(problem) => {
                        if let Some(row) = problem.row {
                            let field = list
                                .fields
                                .iter()
                                .position(|s| Some(s) == problem.field.as_ref());
                            list.show(row, field, cx);
                            list.focus_input = field.is_some() || list.render_field.is_some();
                        }
                        list.message = problem.message;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn list_key(
        &mut self,
        key: &str,
        shift: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list = self.list.as_mut().unwrap();
        if list.checking {
            return;
        }
        if key == "escape" && !list.leaving && self.numbering.is_some() {
            self.edit_numbering(w, cx);
            return;
        }
        match key {
            "tab" if shift => w.focus_prev(),
            "tab" => w.focus_next(),
            "down" | "up" if list.review.is_some() => {
                let mut offset = list.scroll.offset();
                offset.y += px(if key == "down" { -72. } else { 72. });
                list.scroll.set_offset(offset);
            }
            "escape" => {
                if list.leaving {
                    list.leaving = false;
                } else if list.matching.take().is_none() && list.review.take().is_none() {
                    list.leaving = true;
                }
                self.focus.focus(w);
            }
            "pageup" | "pagedown" if !list.leaving && list.matching.is_none() => {
                list.step(key == "pagedown", cx)
            }
            _ => return,
        }
        if key == "tab" && list.input.read(cx).focus.is_focused(w) {
            list.scroll.scroll_to_bottom();
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn edit_numbering(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(image) = self.list.take().and_then(|l| l.image) {
            let _ = w.drop_image(image);
        }
        self.focus.focus(w);
        cx.notify();
    }
}

fn change(
    cx: &Context<Desktop>,
    f: impl Fn(&mut WorkingList, &mut Context<Desktop>) + 'static,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
    cx.listener(move |v, _, w, cx| {
        if let Some(list) = &mut v.list {
            let screen = (list.leaving, list.matching, list.review.is_some());
            f(list, cx);
            if screen != (list.leaving, list.matching, list.review.is_some()) {
                v.focus.focus(w);
                list.scroll.set_offset(gpui::point(px(0.), px(0.)));
            }
            cx.notify();
        }
    })
}

fn preview(list: &WorkingList, w: &Window, cx: &Context<Desktop>) -> Div {
    let viewport = w.viewport_size();
    let width = f32::from(viewport.width) * 0.41;
    let (pw, ph) = list.studio.editor.template().stock.page_size();
    let scale =
        ((width - 54.) / pw.mm() as f32).min((f32::from(viewport.height) - 235.) / ph.mm() as f32);
    let mut paper = div()
        .relative()
        .flex_shrink_0()
        .shadow_lg()
        .bg(rgb(SURFACE))
        .w(px(pw.mm() as f32 * scale))
        .h(px(ph.mm() as f32 * scale));
    if let Some(image) = &list.image {
        paper = paper.child(
            img(image.clone())
                .size_full()
                .object_fit(ObjectFit::Contain),
        );
    }
    let template = list.studio.editor.template();
    let active = affected_layers(template, &list.fields[list.field]);
    let hidden = list.image.as_ref().map(|_| list.studio.hidden_layers());
    for layer in &template.elements {
        if !active.contains(&layer.id.as_str())
            || hidden.as_ref().is_some_and(|h| h.contains(&layer.id))
        {
            continue;
        }
        if let Some(([x, y, width, height], _)) = list.studio.placed_element_frame(layer) {
            paper = paper.child(
                div()
                    .absolute()
                    .border_2()
                    .rounded(px(3.))
                    .border_color(rgb(if list.issue.is_some() { ERROR } else { BLUE }))
                    .left(px(x as f32 * scale))
                    .top(px(y as f32 * scale))
                    .w(px(width as f32 * scale))
                    .h(px(height as f32 * scale)),
            );
        }
    }
    column()
        .w(px(width))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(16.))
        .bg(rgb(0xefefea))
        .child(if list.issue.is_some() {
            hint("Preview paused · Check this row").text_color(rgb(ERROR))
        } else {
            hint(format!(
                "Label preview · {}",
                caption(&list.fields[list.field])
            ))
        })
        .child(paper)
        .child(
            row()
                .child(action("prev-row", "←").on_click(change(cx, |l, cx| l.step(false, cx))))
                .child(title(
                    format!("Row {} of {}", list.row, list.records.row_count()),
                    16.,
                ))
                .child(action("next-row", "→").on_click(change(cx, |l, cx| l.step(true, cx)))),
        )
}

fn matches_panel(list: &WorkingList, start: usize, cx: &Context<Desktop>) -> Div {
    let field = &list.fields[list.field];
    let mut panel = column()
        .gap(px(9.))
        .child(title(format!("Match {}", caption(field)), 22.))
        .child(hint(format!(
            "Choose a column · Examples from row {}",
            list.row
        )));
    for (i, name) in list.records.columns().enumerate().skip(start).take(COLUMNS) {
        let value = cell_text(list.records.cell(list.row, name));
        let label = format!("{}   ·   {}", example(name), example(&value));
        let column = name.to_owned();
        panel = panel.child(
            panels::button(("match", i), label, list.column() == name)
                .text_size(px(15.))
                .py(px(8.))
                .whitespace_nowrap()
                .overflow_hidden()
                .on_click(change(cx, move |l, cx| {
                    let field = &l.fields[l.field];
                    match Arc::make_mut(&mut l.records).map_column(field, &column) {
                        Ok(()) => {
                            l.defaults.remove(field);
                            l.show(l.row, None, cx);
                        }
                        Err(e) => l.message = e.to_string(),
                    }
                })),
        );
    }
    if !list.mapped(field)
        && list
            .fields
            .iter()
            .any(|name| name != field && !list.defaults.contains(name))
        && list.studio.editor.template().variables[field]
            .default
            .is_some()
    {
        panel = panel.child(
            action("keep-value", "Keep this label value for every row").on_click(change(
                cx,
                |l, cx| {
                    l.defaults.insert(l.fields[l.field].clone());
                    l.show(l.row, None, cx);
                },
            )),
        );
    }
    panel.child(
        row()
            .when(start > 0, |d| {
                d.child(
                    action("prev-columns", "Previous")
                        .on_click(change(cx, move |l, _| l.matching = Some(start - COLUMNS))),
                )
            })
            .when(list.records.columns().nth(start + COLUMNS).is_some(), |d| {
                d.child(
                    action("more-columns", "More columns")
                        .on_click(change(cx, move |l, _| l.matching = Some(start + COLUMNS))),
                )
            })
            .child(action("cancel-match", "Back").on_click(change(cx, |l, _| l.matching = None))),
    )
}

#[cfg(test)]
mod tests;

fn rows_panel(list: &WorkingList, cx: &Context<Desktop>) -> Div {
    let mut panel = column().gap(px(5.)).flex_shrink_0();
    let first = list
        .row
        .saturating_sub(1)
        .min(list.records.row_count().saturating_sub(2))
        .max(1);
    for n in first..=(first + 2).min(list.records.row_count()) {
        let errors = list.records.row_errors(list.studio.editor.template(), n);
        let mut values = list
            .fields
            .iter()
            .filter(|name| list.mapped(name))
            .take(3)
            .map(|name| example(&cell_text(list.records.cell(n, list.records.column(name)))))
            .collect::<Vec<_>>()
            .join("   ·   ");
        if values.is_empty() {
            values = list
                .records
                .columns()
                .take(3)
                .map(|name| example(&cell_text(list.records.cell(n, name))))
                .collect::<Vec<_>>()
                .join("   ·   ");
        }
        let selected = list.selected.contains(&n);
        panel = panel.child(
            row()
                .child(
                    panels::button(("row", n), format!("{n}     {values}"), n == list.row)
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(15.))
                        .on_click(change(cx, move |l, cx| l.show(n, None, cx))),
                )
                .when(!errors.is_empty(), |d| {
                    d.child(
                        panels::button(("fix", n), "Fix row", false)
                            .text_color(rgb(ERROR))
                            .on_click(change(cx, move |l, cx| {
                                l.show(n, None, cx);
                                if l.unmatched().is_some() {
                                    l.matching = Some(0);
                                } else {
                                    l.focus_input = true;
                                }
                            })),
                    )
                })
                .child(
                    panels::button(
                        ("select", n),
                        if selected { "✓ Selected" } else { "Select" },
                        selected,
                    )
                    .w(px(88.))
                    .on_click(change(cx, move |l, _| {
                        l.all = false;
                        if !l.selected.insert(n) {
                            l.selected.remove(&n);
                        }
                        l.message.clear();
                    })),
                ),
        );
    }
    panel
}

fn editor(list: &WorkingList, cx: &Context<Desktop>) -> Div {
    let field = &list.fields[list.field];
    let mapped = list.mapped(field);
    let source = if mapped {
        example(list.column())
    } else if list.defaults.contains(field) {
        "Label value".into()
    } else {
        "Match column".into()
    };
    let mut panel = column()
        .gap(px(10.))
        .child(title("Use a list", 24.))
        .child(hint(format!(
            "{} · {} rows · Select a row to preview",
            example(&list.name),
            list.records.row_count()
        )))
        .child(rows_panel(list, cx))
        .child(
            row()
                .child(action("prev-field", "←").on_click(change(cx, |l, cx| {
                    l.show(
                        l.row,
                        Some((l.field + l.fields.len() - 1) % l.fields.len()),
                        cx,
                    );
                })))
                .child(
                    title(
                        format!(
                            "{}  {}/{}",
                            caption(field),
                            list.field + 1,
                            list.fields.len()
                        ),
                        16.,
                    )
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap(),
                )
                .child(action("next-field", "→").on_click(change(cx, |l, cx| {
                    l.show(l.row, Some((l.field + 1) % l.fields.len()), cx);
                })))
                .child(
                    action("match-column", format!("{source} ▾"))
                        .max_w(px(185.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .on_click(change(cx, |l, _| l.matching = Some(0))),
                ),
        )
        .child(hint(format!("Row {} · {}", list.row, caption(field))));
    if mapped {
        if matches!(
            list.records.cell(list.row, list.column()),
            Some(Cell::Typed(Value::LookupTable(_)))
        ) {
            panel = panel.child(hint(
                "Table data · Edit the source file to change its rows.",
            ));
        } else {
            panel = panel.child(list.input.clone());
        }
    }
    if let Some(issue) = &list.issue {
        panel = panel.child(hint(issue.clone()).text_color(rgb(ERROR)));
    }
    if !list.message.is_empty() && list.issue.as_ref() != Some(&list.message) {
        panel = panel.child(hint(list.message.clone()).text_color(rgb(ERROR)));
    }
    panel
}

fn review_panel(list: &WorkingList, review: &Review, cx: &Context<Desktop>) -> Div {
    let mut panel = column()
        .gap(px(14.))
        .child(title("Review your list", 24.))
        .child(title(
            format!(
                "{} {} · {}",
                review.rows.len(),
                if review.rows.len() == 1 {
                    "label"
                } else {
                    "labels"
                },
                if list.all {
                    "All rows"
                } else {
                    "Selected rows"
                }
            ),
            19.,
        ))
        .child(hint("Destination · PDF file on this device"))
        .when(!list.all, |d| {
            d.child(hint(format!(
                "Included rows: {}",
                review
                    .rows
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )))
        })
        .child(hint(
            "One label per page, in list order. Use the arrows to check each included row.",
        ))
        .child(title(
            format!(
                "Row {} · Page {}",
                list.row,
                review.rows.partition_point(|r| *r <= list.row)
            ),
            18.,
        ));
    if !list.message.is_empty() {
        panel = panel.child(title(list.message.clone(), 16.));
    }
    if let Some(path) = &list.saved_path {
        panel = panel.child(
            panels::button(
                "save-details",
                if list.show_path {
                    "Hide location"
                } else {
                    "Show location"
                },
                false,
            )
            .on_click(change(cx, |l, _| l.show_path = !l.show_path)),
        );
        if list.show_path {
            panel = panel.child(hint(path.display().to_string()));
        }
    }
    if let Some(issue) = &list.issue {
        panel = panel.child(hint(issue.clone()).text_color(rgb(ERROR)));
    }
    for name in &list.fields {
        panel = panel.child(hint(format!(
            "{} · {}",
            caption(name),
            list.studio.variable_text(name)
        )));
    }
    for d in review
        .pdf
        .diagnostics
        .iter()
        .filter(|d| d.severity != Severity::Info)
    {
        let location = source_row(&d.location, &review.rows)
            .map_or_else(|| d.location.clone(), |n| format!("Row {n}"));
        panel = panel.child(hint(format!("{location} · {}", d.message)).text_color(rgb(0x854400)));
    }
    panel
}

fn footer(list: &WorkingList, numbered: bool, cx: &Context<Desktop>) -> Div {
    let bar = row()
        .flex_shrink_0()
        .justify_between()
        .border_t_1()
        .border_color(rgb(BORDER))
        .pt(px(10.));
    if let Some(review) = &list.review {
        return bar
            .when(numbered, |d| {
                d.child(
                    action("edit-numbering", "Edit numbering")
                        .on_click(cx.listener(|v, _, w, cx| v.edit_numbering(w, cx))),
                )
            })
            .when(!numbered, |d| {
                d.child(
                    action("back-list", "Back to list").on_click(change(cx, |l, _| {
                        l.review = None;
                        l.message.clear();
                    })),
                )
            })
            .when(
                list.issue.is_none()
                    && !review
                        .pdf
                        .diagnostics
                        .iter()
                        .any(|d| d.severity == Severity::Unsupported),
                |d| {
                    d.child(
                        gold("list-pdf", "Save PDF").on_click(cx.listener(|v, _, _, cx| {
                            let Some(review) = v.list.as_ref().and_then(|l| l.review.as_ref())
                            else {
                                return;
                            };
                            let bytes = review.pdf.bytes.clone();
                            if let Some(list) = &mut v.list {
                                list.saved_path = None;
                                list.show_path = false;
                            }
                            v.save_bytes("Labels", "pdf", bytes, cx);
                        })),
                    )
                },
            );
    }
    bar.child(
        row()
            .child(
                panels::button(
                    "all",
                    format!("All rows ({})", list.records.row_count()),
                    list.all,
                )
                .text_size(px(14.))
                .on_click(change(cx, |l, _| {
                    l.all = true;
                    l.message.clear();
                })),
            )
            .child(
                panels::button(
                    "selected",
                    format!("Selected ({})", list.selected.len()),
                    !list.all,
                )
                .text_size(px(14.))
                .on_click(change(cx, |l, _| {
                    l.all = false;
                    l.message.clear();
                })),
            ),
    )
    .child(
        gold(
            "check-list",
            if list.unmatched().is_some() {
                "Match fields →"
            } else {
                "Review →"
            },
        )
        .on_click(cx.listener(|v, _, w, cx| v.check_rows(w, cx))),
    )
}

fn link_panel(list: &WorkingList, name: &str, cx: &Context<Desktop>) -> Div {
    let mut panel = column()
        .gap(px(10.))
        .child(title(format!("Link {name}"), 22.))
        .child(hint(format!(
            "{} · {} rows · Match columns for every row. The choice supplies the selector.",
            list.name,
            list.records.row_count()
        )));
    if let Some(start) = list.matching {
        return panel.child(matches_panel(list, start, cx));
    }
    for (i, field) in list.fields.iter().enumerate() {
        let column = if list.mapped(field) {
            list.records.column(field)
        } else {
            "Choose column"
        };
        panel = panel.child(
            panels::button(
                ("link-field", i),
                format!("{} · {column} ▾", caption(field)),
                false,
            )
            .on_click(change(cx, move |l, _| {
                l.field = i;
                l.matching = Some(0);
            })),
        );
    }
    panel
        .child(hint(list.message.clone()).text_color(rgb(ERROR)))
        .child(
            gold("link-rows", "Link rows").on_click(cx.listener(|v, _, w, cx| {
                let Some(list) = &mut v.list else { return };
                if let Some(i) = list.unmatched() {
                    list.field = i;
                    list.matching = Some(0);
                    cx.notify();
                    return;
                }
                let Some((token, name)) = &mut list.link else {
                    return;
                };
                match v.studio.add_btw_source(*token, name, &list.records) {
                    Ok(()) => {
                        v.list = None;
                        v.choice_name
                            .update(cx, |line, cx| line.set_text(String::new(), cx));
                        v.focus.focus(w);
                        v.source_changed("Choose a record set to preview.".into(), cx);
                    }
                    Err(error) => {
                        list.message = error.to_string();
                        *token = v.studio.begin_btw_add(name);
                        v.source_changed(String::new(), cx);
                    }
                }
            })),
        )
}

pub(super) fn render(v: &mut Desktop, w: &mut Window, cx: &mut Context<Desktop>) -> Div {
    let list = v.list.as_mut().unwrap();
    if let Some(next) = list.pending.take()
        && let Some(old) = std::mem::replace(&mut list.image, next)
    {
        let _ = w.drop_image(old);
    }
    let root = column().size_full().text_size(px(16.));
    if list.checking {
        return root
            .items_center()
            .justify_center()
            .child(title("Checking every included row…", 22.));
    }
    if list.leaving {
        return root
            .items_center()
            .justify_center()
            .gap(px(18.))
            .child(title("Leave your working copy?", 24.))
            .child(hint(
                "List corrections will be discarded. Your original file and label are unchanged.",
            ))
            .child(
                row()
                    .child(
                        gold("stay", "Keep working").on_click(change(cx, |l, _| l.leaving = false)),
                    )
                    .child(
                        action("leave", "Discard and return to label").on_click(cx.listener(
                            |v, _, w, cx| {
                                v.numbering = None;
                                if let Some(image) = v.list.take().and_then(|l| l.image) {
                                    let _ = w.drop_image(image);
                                }
                                v.focus.focus(w);
                                cx.notify();
                            },
                        )),
                    ),
            );
    }
    if std::mem::take(&mut list.focus_input) {
        list.input.read(cx).focus.focus(w);
        list.scroll.scroll_to_bottom();
    }
    let header = row()
        .bg(rgb(0x18212d))
        .text_color(rgb(SURFACE))
        .px(px(24.))
        .h(px(68.))
        .flex_shrink_0()
        .child(
            row()
                .size(px(36.))
                .rounded(px(9.))
                .bg(rgb(ACCENT))
                .text_color(rgb(TEXT))
                .justify_center()
                .child(title("V", 25.)),
        )
        .child(title("Vellum Studio", 20.))
        .child(
            dark("return-label", "← Back to label").on_click(change(cx, |l, _| l.leaving = true)),
        )
        .child(div().flex_1())
        .child("Working copy · Preview only");
    if let Some((_, name)) = &list.link {
        return root.child(header).child(
            div()
                .id("link-columns")
                .track_scroll(&list.scroll)
                .overflow_y_scroll()
                .p(px(24.))
                .flex_1()
                .min_h(px(0.))
                .child(link_panel(list, name, cx)),
        );
    }
    let content = match (&list.review, list.matching) {
        (Some(review), _) => review_panel(list, review, cx),
        (_, Some(start)) => matches_panel(list, start, cx),
        _ => editor(list, cx),
    };
    let panel = column()
        .flex_1()
        .min_w(px(0.))
        .bg(rgb(SURFACE))
        .p(px(18.))
        .gap(px(8.))
        .child(
            div()
                .id("list-details")
                .track_scroll(&list.scroll)
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .child(content),
        )
        .child(hint("Changes here won’t update your file or saved label."))
        .when(list.matching.is_none(), |d| {
            d.child(footer(list, v.numbering.is_some(), cx))
        });
    root.child(header)
        .when_some(v.ui.print_status, |root, status| {
            root.child(
                hint(status)
                    .p(px(8.))
                    .bg(rgb(0xffebcf))
                    .text_color(rgb(0x854400)),
            )
        })
        .child(
            div()
                .flex()
                .flex_1()
                .min_h(px(0.))
                .child(preview(list, w, cx))
                .child(panel),
        )
}
