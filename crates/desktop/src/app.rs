mod refresh;

use std::{path::PathBuf, sync::Arc};

use editor::studio::{Artifact, Output, Property, Sample, Studio, StudioError, stock_length};
use gpui::{
    ClipboardItem, Context, Entity, FocusHandle, KeyDownEvent, Render, RenderImage, Window, div,
    prelude::*, px, rgb,
};
use ir::{Dpi, Unit, ValueType};

use crate::{
    batch_panel::BatchPanel,
    everyday::{self, Screen},
    input::{FieldEvent, InputLine},
    io,
    sheet_panel::SheetPanel,
    stage::{self, Drag},
    stock_panel::StockPanel,
};

pub(crate) const SURFACE: u32 = 0xffffff;
pub(crate) const BASE: u32 = 0xf8f8f5;
pub(crate) const BORDER: u32 = 0xcbd3da;
pub(crate) const TEXT: u32 = 0x182434;
pub(crate) const MUTED: u32 = 0x546577;
pub(crate) const ACCENT: u32 = 0xf1bf6a;
pub(crate) const BLUE: u32 = 0x145aba;

#[derive(Clone)]
enum Field {
    Search,
    Variable(String),
    Property(Property),
    Dpi,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SidePanel {
    Inspector,
    NewLabel,
    Import,
    Sheet,
    Stock,
    Batch,
}

pub struct Desktop {
    pub ui: everyday::Workspace,
    pub list: Option<everyday::list::WorkingList>,
    pub font_review: Option<everyday::font_review::Panel>,
    pub numbering: Option<everyday::numbering::Job>,
    pub studio: Studio,
    pub search: Entity<InputLine>,
    pub guide_position: Entity<InputLine>,
    pub properties: Vec<(Property, Entity<InputLine>)>,
    pub variables: Vec<(String, Entity<InputLine>)>,
    pub input: Entity<InputLine>,
    pub mappings: Entity<InputLine>,
    pub choice_name: Entity<InputLine>,
    pub png_reference: Entity<InputLine>,
    pub png_path: Entity<InputLine>,
    pub text_font: Entity<InputLine>,
    pub fallback: Entity<InputLine>,
    pub tokens: Entity<InputLine>,
    pub dpi_field: Entity<InputLine>,
    pub export: Entity<InputLine>,
    pub printer: Entity<InputLine>,
    pub panel: SidePanel,
    pub sheet: Option<SheetPanel>,
    pub presentation: Option<crate::presentation::Panel>,
    pub stock: Option<StockPanel>,
    pub batch: Option<BatchPanel>,
    pub label_name: Entity<InputLine>,
    pub label_width: Entity<InputLine>,
    pub label_height: Entity<InputLine>,
    pub label_unit: Unit,
    pub adding_variable: bool,
    pub variable_name: Entity<InputLine>,
    pub variable_kind: ValueType,
    pub query: String,
    pub notice: String,
    pub import_error: Option<String>,
    pub focus: FocusHandle,
    pub image: Option<Arc<RenderImage>>,
    pending_image: Option<Option<Arc<RenderImage>>>,
    live: refresh::Live,
    pub preview_issues: Vec<String>,
    pub artifact: Result<Artifact, String>,
    pub digest: String,
    pub drag: Option<Drag>,
    pub busy: bool,
}

impl Desktop {
    pub fn new(studio: Studio, cx: &mut Context<Self>) -> Self {
        let search = field(
            Field::Search,
            String::new(),
            "Elements, bindings, properties…",
            cx,
        );
        let dpi_field = field(Field::Dpi, studio.dpi.get().to_string(), "203", cx);
        let mut view = Self {
            ui: everyday::Workspace::new(cx),
            list: None,
            font_review: None,
            numbering: None,
            studio,
            search,
            guide_position: box_field("12.5", cx),
            dpi_field,
            properties: Vec::new(),
            text_font: box_field("Path to a .ttf or .otf file", cx),
            variables: Vec::new(),
            input: box_field("Local label file path", cx),
            mappings: box_field("Optional local mapping JSON path", cx),
            choice_name: box_field("Choice name", cx),
            png_reference: box_field("Exact SVG image reference", cx),
            png_path: box_field("Optional local PNG file path", cx),
            fallback: box_field("Optional .zpl / .prn path", cx),
            tokens: box_field("JSON token map or TOKEN=variable", cx),
            export: box_field("Local export path", cx),
            printer: box_field("Host or IP[:9100]", cx),
            panel: SidePanel::Inspector,
            sheet: None,
            presentation: None,
            stock: None,
            batch: None,
            label_name: cx.new(|cx| InputLine::new("Untitled label".into(), "Label name", cx)),
            label_width: cx.new(|cx| InputLine::new("101.6".into(), "Width", cx)),
            label_height: cx.new(|cx| InputLine::new("50.8".into(), "Height", cx)),
            label_unit: Unit::Mm,
            adding_variable: false,
            variable_name: box_field("item_id", cx),
            variable_kind: ValueType::Text,
            query: String::new(),
            notice: String::new(),
            import_error: None,
            focus: cx.focus_handle(),
            image: None,
            pending_image: None,
            live: refresh::Live::default(),
            preview_issues: Vec::new(),
            artifact: Err(String::new()),
            digest: String::new(),
            drag: None,
            busy: false,
        };
        view.rebuild_fields(cx);
        view.refresh(cx);
        view
    }

    pub fn refresh_output(&mut self) {
        self.artifact = if let Some(message) = self.problem().and_then(|name| self.repair(name)) {
            Err(message)
        } else {
            self.studio.artifact().map_err(|error| error.to_string())
        };
    }

    pub fn open_sample(&mut self, sample: Sample, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        match self.studio.open_sample(sample) {
            Ok(()) => self.changed_document(cx),
            Err(error) => self.notice = error.to_string(),
        }
        cx.notify();
    }

    pub fn open_imported(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.studio.is_imported() {
            return;
        }
        self.studio.open_imported();
        self.changed_document(cx);
        cx.notify();
    }

    pub fn open_blank(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.studio.is_blank() {
            return;
        }
        self.studio.open_blank();
        self.changed_document(cx);
        cx.notify();
    }

    pub fn set_label_unit(&mut self, unit: Unit, cx: &mut Context<Self>) {
        for input in [&self.label_width, &self.label_height] {
            if let Ok(length) = stock_length("Stock", input.read(cx).text(), self.label_unit) {
                input.update(cx, |input, cx| {
                    input.set_text(length.in_unit(unit).to_string(), cx)
                });
            }
        }
        self.label_unit = unit;
        cx.notify();
    }

    pub fn create_blank(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        match self.studio.create_blank(
            self.label_name.read(cx).text(),
            self.label_width.read(cx).text(),
            self.label_height.read(cx).text(),
            self.label_unit,
        ) {
            Ok(()) => {
                self.panel = SidePanel::Inspector;
                self.changed_document(cx);
            }
            Err(error) => self.notice = error.to_string(),
        }
        cx.notify();
    }

    pub fn add_variable(&mut self, cx: &mut Context<Self>) {
        match self
            .studio
            .add_variable(self.variable_name.read(cx).text(), self.variable_kind)
        {
            Ok(()) => {
                self.ui.dirty = true;
                self.adding_variable = false;
                self.variable_name
                    .update(cx, |input, cx| input.set_text(String::new(), cx));
                self.sync_fields(cx);
                self.refresh(cx);
                self.notice.clear();
            }
            Err(error) => self.notice = error.to_string(),
        }
        cx.notify();
    }

    pub(crate) fn changed_document(&mut self, cx: &mut Context<Self>) {
        self.numbering = None;
        self.import_error = None;
        self.ui.mapping_source = None;
        self.choice_name
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        self.ui.active = true;
        self.ui.dirty = self.studio.is_blank()
            || self.studio.editor.can_undo()
            || !self.studio.editor.preview_record().is_empty();
        self.ui.screen = Screen::Edit;
        self.ui.output = false;
        self.ui.pending = None;
        self.ui.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.presentation = None;
        self.drag = None;
        if matches!(
            self.panel,
            SidePanel::Sheet | SidePanel::Stock | SidePanel::Batch
        ) {
            self.panel = SidePanel::Inspector;
        }
        self.sheet = None;
        self.stock = None;
        self.batch = None;
        self.query.clear();
        self.search
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        self.adding_variable = false;
        self.rebuild_fields(cx);
        if !self.variables.is_empty() && self.panel == SidePanel::Inspector {
            self.ui.screen = Screen::Fill;
            self.ui.focus_first = true;
        }
        self.refresh(cx);
        self.notice.clear();
    }

    pub fn open_sheet(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.panel == SidePanel::Sheet {
            self.panel = SidePanel::Inspector;
            self.sheet = None;
        } else {
            match self.studio.sheet_form() {
                Ok(preset) => {
                    self.sheet = Some(SheetPanel::new(preset, cx));
                    self.panel = SidePanel::Sheet;
                    self.notice.clear();
                }
                Err(error) => self.notice = error.to_string(),
            }
        }
        cx.notify();
    }

    pub fn open_stock(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.panel == SidePanel::Stock {
            self.stock = None;
            self.panel = SidePanel::Inspector;
        } else {
            self.stock = Some(StockPanel::new(self.studio.editor.template(), cx));
            self.panel = SidePanel::Stock;
        }
        self.notice.clear();
        cx.notify();
    }

    pub fn apply_stock(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &self.stock else {
            return;
        };
        let (orientation, profile, fields) = panel.values(cx);
        self.edit(cx, |studio| {
            studio.configure_stock(orientation, profile, |field| fields[field as usize].clone())
        });
    }

    pub fn open_batch(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.panel == SidePanel::Batch {
            self.batch = None;
            self.panel = SidePanel::Inspector;
        } else {
            self.batch = Some(BatchPanel::new(cx));
            self.panel = SidePanel::Batch;
        }
        self.notice.clear();
        cx.notify();
    }

    pub fn export_batch(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &self.batch else {
            return;
        };
        if self.busy {
            return;
        }
        let request = match panel.request(self.studio.editor.template(), cx) {
            Ok(request) => request,
            Err(error) => {
                self.notice = error;
                cx.notify();
                return;
            }
        };
        self.busy = true;
        self.notice = "Writing batch PDF…".into();
        let task = cx.background_executor().spawn(async move { request.run() });
        finish_task(task, cx);
    }

    pub fn apply_sheet(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &self.sheet else {
            return;
        };
        let fields = panel.text(cx);
        match self
            .studio
            .configure_sheet(|property| fields[property as usize].clone())
        {
            Ok(()) => {
                self.ui.dirty = true;
                if let Some(preset) = self.studio.editor.template().sheet {
                    panel.sync(preset, cx);
                }
                self.refresh(cx);
                self.notice = "Sheet preset applied. Save the design to retain it.".into();
            }
            Err(error) => self.notice = error.to_string(),
        }
        cx.notify();
    }

    pub fn remove_sheet(&mut self, cx: &mut Context<Self>) {
        self.edit(cx, |s| Ok(s.editor.set_sheet_preset(None)?));
    }

    pub fn export_sheet(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &self.sheet else {
            return;
        };
        if self.busy || !panel.saved(&self.studio, cx) {
            return;
        }
        let request = match panel.request(self.studio.editor.template(), cx) {
            Ok(request) => request,
            Err(error) => {
                self.notice = error.to_string();
                cx.notify();
                return;
            }
        };
        self.busy = true;
        self.notice = "Writing sheet PDF…".into();
        let task = cx.background_executor().spawn(async move { request.run() });
        finish_task(task, cx);
    }

    pub fn select(&mut self, id: Option<&str>, extend: bool, cx: &mut Context<Self>) -> bool {
        match self.studio.editor.choose_layer(id, extend) {
            Ok(()) => {
                self.rebuild_properties(cx);
                self.notice.clear();
                cx.notify();
                true
            }
            Err(error) => {
                self.notice = error.to_string();
                cx.notify();
                false
            }
        }
    }

    pub fn edit<F>(&mut self, cx: &mut Context<Self>, edit: F)
    where
        F: FnOnce(&mut Studio) -> Result<(), StudioError>,
    {
        self.apply_edit(cx, edit, false);
    }

    fn apply_edit<F>(&mut self, cx: &mut Context<Self>, edit: F, typing: bool)
    where
        F: FnOnce(&mut Studio) -> Result<(), StudioError>,
    {
        match edit(&mut self.studio) {
            Ok(()) => {
                self.ui.dirty = true;
                self.notice.clear();
                self.sync_fields(cx);
                if typing {
                    self.queue_preview(cx);
                } else {
                    self.refresh(cx);
                }
            }
            Err(error) => {
                // Live properties have no raw draft in Studio. If the editor
                // rejects a change, keep the field aligned with the accepted edit.
                if typing || self.studio.is_btw_form() {
                    self.sync_fields(cx);
                }
                self.notice = error.to_string();
            }
        }
        cx.notify();
    }

    pub(crate) fn sync_fields(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.presentation {
            panel.sync(self.studio.editor.template(), cx);
        }
        let next = self.studio.properties();
        if next
            .iter()
            .map(|(key, _)| key)
            .eq(self.properties.iter().map(|(key, _)| key))
        {
            for ((_, input), (_, value)) in self.properties.iter().zip(next) {
                input.update(cx, |input, cx| input.set_text(value, cx));
            }
        } else {
            self.rebuild_properties(cx);
        }
        if self
            .studio
            .editor
            .template()
            .variables
            .iter()
            .filter(|(_, variable)| variable.kind != ValueType::LookupTable)
            .map(|(name, _)| name)
            .eq(self.variables.iter().map(|(name, _)| name))
        {
            for (name, input) in &self.variables {
                let value = self.studio.variable_text(name);
                input.update(cx, |input, cx| input.set_text(value, cx));
            }
        } else {
            self.rebuild_variables(cx);
        }
    }

    fn rebuild_fields(&mut self, cx: &mut Context<Self>) {
        self.rebuild_properties(cx);
        self.rebuild_variables(cx);
    }

    fn rebuild_variables(&mut self, cx: &mut Context<Self>) {
        self.variables = self
            .studio
            .editor
            .template()
            .variables
            .iter()
            .filter(|(_, variable)| variable.kind != ValueType::LookupTable)
            .map(|(name, _)| {
                let input = field(
                    Field::Variable(name.clone()),
                    self.studio.variable_text(name),
                    "Enter a value",
                    cx,
                );
                (name.clone(), input)
            })
            .collect();
    }

    fn rebuild_properties(&mut self, cx: &mut Context<Self>) {
        self.properties = self
            .studio
            .properties()
            .into_iter()
            .map(|(key, value)| {
                (
                    key,
                    field(
                        Field::Property(key),
                        value,
                        if matches!(key, Property::Binding | Property::ShowWhen) {
                            "Enter variable name"
                        } else {
                            "Enter to apply"
                        },
                        cx,
                    ),
                )
            })
            .collect();
    }

    pub fn history(&mut self, redo: bool, cx: &mut Context<Self>) {
        self.edit(cx, |s| s.history(redo));
        if self.panel == SidePanel::Stock {
            self.stock = Some(StockPanel::new(self.studio.editor.template(), cx));
        }
    }

    pub fn select_output(&mut self, output: Output, cx: &mut Context<Self>) {
        self.studio.output = output;
        if !self.updating_preview() {
            self.refresh_output();
        }
        cx.notify();
    }

    fn field_event(&mut self, field: &Field, event: &FieldEvent, cx: &mut Context<Self>) {
        let (text, committed) = match event {
            FieldEvent::Focus => {
                cx.notify();
                return;
            }
            FieldEvent::Changed(text) => (text, false),
            FieldEvent::Commit(text) => (text, true),
        };
        match field {
            Field::Search => self.query.clone_from(text),
            Field::Variable(name) if !committed => {
                self.ui.dirty = true;
                self.notice = self
                    .studio
                    .set_variable(name, text)
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_default();
                self.queue_preview(cx);
            }
            Field::Property(key) if committed || (!self.ui.precision() && everyday::live(*key)) => {
                self.apply_edit(cx, |state| state.set_property(*key, text), !committed);
                if *key == Property::MatrixGrid {
                    self.sync_fields(cx);
                }
            }
            Field::Dpi if committed => match text
                .trim()
                .parse::<u16>()
                .ok()
                .and_then(|v| Dpi::try_from(v).ok())
            {
                Some(dpi) => {
                    self.studio.dpi = dpi;
                    self.refresh(cx);
                    self.notice = format!("Output DPI: {}", dpi.get());
                }
                None => self.notice = "DPI must be a whole number in 1–4800.".into(),
            },
            _ => (),
        }
        cx.notify();
    }

    pub fn import(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let path = PathBuf::from(self.input.read(cx).text().trim());
        self.import_error = None;
        if path.as_os_str().is_empty() {
            self.notice = "Enter the path of a local label file.".into();
            self.import_error = Some(self.notice.clone());
            cx.notify();
            return;
        }
        // Capture and linked SVG settings can be left over from another import.
        let btw = crate::documents::is_btw(&path);
        let fallback = self.fallback.read(cx).text().trim().to_owned();
        let mappings = self.mappings.read(cx).text().trim().to_owned();
        let png_reference = self.png_reference.read(cx).text().to_owned();
        let png_path = self.png_path.read(cx).text().trim().to_owned();
        let tokens = if btw {
            String::new()
        } else {
            self.tokens.read(cx).text().to_owned()
        };
        let Some(dpi) = self
            .dpi_field
            .read(cx)
            .text()
            .trim()
            .parse::<u16>()
            .ok()
            .and_then(|v| Dpi::try_from(v).ok())
        else {
            self.notice = "DPI must be a whole number in 1–4800.".into();
            self.import_error = Some(self.notice.clone());
            cx.notify();
            return;
        };
        self.busy = true;
        self.notice = "Reading label file…".into();
        self.ui.picker = true;
        let load = cx.background_executor().spawn(async move {
            let mapping = (!mappings.is_empty()).then(|| std::path::Path::new(&mappings));
            let (bytes, mappings) = crate::documents::read_inputs(&path, mapping)?;
            let fallback = (!btw && !fallback.is_empty())
                .then(|| io::read_label(&PathBuf::from(fallback)))
                .transpose()?;
            let png = (!btw && !png_path.is_empty())
                .then(|| {
                    io::read_label(&PathBuf::from(png_path)).map_err(|error| {
                        std::io::Error::new(
                            error.kind(),
                            format!("Could not read linked PNG: {error}"),
                        )
                    })
                })
                .transpose()?;
            Ok::<_, std::io::Error>((path, bytes, fallback, mappings, png))
        });
        cx.spawn(async move |entity, cx| {
            let result = load.await;
            let _ = entity.update(cx, |view, cx| {
                view.busy = false;
                view.ui.picker = false;
                match result {
                    Ok((name, bytes, fallback, mappings, png)) => {
                        match view.begin_review(&name, &bytes, mappings.as_deref(), dpi, cx) {
                            Ok(true) => return,
                            Err(error) => {
                                view.notice = error.to_string();
                                view.import_error = Some(view.notice.clone());
                                cx.notify();
                                return;
                            }
                            Ok(false) => (),
                        }
                        let previous = view.studio.dpi;
                        view.studio.dpi = dpi;
                        match view.studio.import_with_mappings(
                            &name.to_string_lossy(),
                            &bytes,
                            &tokens,
                            fallback,
                            mappings.as_deref(),
                            png.as_deref().map(|bytes| (png_reference.as_str(), bytes)),
                        ) {
                            Ok(()) => {
                                view.changed_document(cx);
                                view.notice = if btw {
                                    crate::documents::BTW_OPENED
                                } else {
                                    "Imported into the draft."
                                }
                                .into();
                            }
                            Err(error) => {
                                view.studio.dpi = previous;
                                view.notice = error.to_string();
                                view.import_error = Some(view.notice.clone());
                            }
                        }
                    }
                    Err(error) => {
                        view.notice = error.to_string();
                        view.import_error = Some(view.notice.clone());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn embed_text_font(&mut self, cx: &mut Context<Self>) {
        if self.busy || !self.studio.can_embed_text_font() {
            return;
        }
        let path = PathBuf::from(self.text_font.read(cx).text().trim());
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            self.notice = "Enter a TTF or OTF file path.".into();
            cx.notify();
            return;
        };
        let selection = self.studio.selected().cloned();
        self.busy = true;
        let load = cx
            .background_executor()
            .spawn(async move { io::read_label(&path) });
        cx.spawn(async move |entity, cx| {
            let result = load.await;
            let _ = entity.update(cx, |view, cx| {
                view.busy = false;
                match result {
                    Ok(bytes)
                        if view.studio.can_embed_text_font()
                            && view.studio.selected() == selection.as_ref() =>
                    {
                        view.edit(cx, |studio| studio.embed_text_font(&name, bytes));
                    }
                    Ok(_) => view.notice = "Layer changed. Select the text and try again.".into(),
                    Err(error) => view.notice = error.to_string(),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn load_preview_data(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if !self.studio.btw_choices().is_empty() {
            self.notice = "Choose Manual entry before loading a single preview record.".into();
            cx.notify();
            return;
        }
        let path = PathBuf::from(self.input.read(cx).text().trim());
        if path.as_os_str().is_empty() {
            self.notice = "Enter the path of a typed JSON record.".into();
            cx.notify();
            return;
        }
        self.busy = true;
        self.notice = "Reading preview data…".into();
        let load = cx
            .background_executor()
            .spawn(async move { io::read_label(&path) });
        cx.spawn(async move |entity, cx| {
            let result = load.await;
            let _ = entity.update(cx, |view, cx| {
                view.busy = false;
                let result = result.map_err(|error| error.to_string()).and_then(|bytes| {
                    view.studio
                        .load_preview_data(&bytes)
                        .map_err(|error| error.to_string())
                });
                match result {
                    Ok(()) => {
                        view.ui.dirty = true;
                        view.panel = SidePanel::Inspector;
                        view.sync_fields(cx);
                        view.refresh(cx);
                        view.notice = "Loaded for preview only.".into();
                    }
                    Err(error) => view.notice = error,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn insert_artwork(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let path = PathBuf::from(self.input.read(cx).text().trim());
        if path.as_os_str().is_empty() {
            self.notice = "Enter a local SVG artwork path.".into();
            cx.notify();
            return;
        }
        self.busy = true;
        self.notice = "Reading artwork…".into();
        let read = cx
            .background_executor()
            .spawn(async move { io::read_label(&path).map(|bytes| (path, bytes)) });
        cx.spawn(async move |entity, cx| {
            let result = read.await;
            let _ = entity.update(cx, |view, cx| {
                view.busy = false;
                match result
                    .map_err(|error| error.to_string())
                    .and_then(|(path, bytes)| {
                        view.studio
                            .insert_artwork(&path.to_string_lossy(), &bytes)
                            .map_err(|error| error.to_string())
                    }) {
                    Ok(diagnostics) => {
                        view.ui.dirty = true;
                        view.panel = SidePanel::Inspector;
                        view.sync_fields(cx);
                        view.refresh(cx);
                        view.notice = diagnostics.first().map_or_else(
                            || "Inserted editable artwork.".into(),
                            |issue| {
                                format!("Inserted artwork · {} · {}", issue.location, issue.message)
                            },
                        );
                    }
                    Err(error) => view.notice = error,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn export(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let path = PathBuf::from(self.export.read(cx).text().trim());
        let Ok(artifact) = &self.artifact else {
            return;
        };
        if path.as_os_str().is_empty() {
            self.notice = format!(
                "Choose an export path such as {}.",
                self.studio.output.filename()
            );
            cx.notify();
            return;
        }
        let bytes = artifact.bytes.clone();
        self.busy = true;
        self.notice = "Writing file…".into();
        let task = cx.background_executor().spawn(async move {
            io::export(&path, &bytes)
                .map(|()| io::saved_notice(&path))
                .map_err(|e| e.to_string())
        });
        finish_task(task, cx);
    }

    pub fn print_blocker(&self) -> Option<&'static str> {
        if self.ui.print_status.is_some() {
            return Some("Check the previous test before sending another.");
        }
        if !matches!(self.studio.output, Output::Render(f) if f.is_thermal()) {
            return Some("Choose a thermal format for a test print.");
        }
        if !self.studio.editor.preview_record().is_empty() {
            return Some("Clear preview data before test printing.");
        }
        let Ok(artifact) = &self.artifact else {
            return Some("Fix the output errors before printing.");
        };
        if artifact
            .diagnostics
            .iter()
            .chain(self.studio.editor.import_diagnostics())
            .any(|d| d.severity == formats::Severity::Unsupported)
        {
            return Some("Printing blocked: this label has unsupported features.");
        }
        None
    }

    pub fn print(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.print_blocker().is_some() {
            return;
        }
        let Output::Render(format) = self.studio.output else {
            return;
        };
        let compiled = match self.studio.render_for_print(format) {
            Ok(value) => value,
            Err(error) => {
                self.notice = error.to_string();
                cx.notify();
                return;
            }
        };
        let printer = self.printer.read(cx).text().to_owned();
        self.busy = true;
        self.ui.print_status = Some("Sending one test label. Wait for the result.");
        self.notice = "Sending once to printer…".into();
        let task = cx.background_executor().spawn(async move {
            io::print(&compiled, &printer).map(|receipt| {
                format!(
                    "Sent {} bytes · {}",
                    receipt.bytes,
                    &receipt.sha256.as_str()[..12]
                )
            })
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |view, cx| {
                view.busy = false;
                view.ui.print_status = match &result {
                    Ok(_) => Some("Test sent. Physical printing is not confirmed."),
                    Err(spooler::PrintError::DeliveryUnknown(_)) => {
                        Some("Test delivery is uncertain. Check the printer before trying again.")
                    }
                    Err(_) => None,
                };
                view.notice = result.unwrap_or_else(|e| e.to_string());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self
            .artifact
            .as_ref()
            .ok()
            .and_then(|artifact| artifact.text(self.studio.output))
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
            self.notice = "Copied output text.".into();
            cx.notify();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke.key;
        let modifiers = event.keystroke.modifiers;
        if self.ui.picker {
            return;
        }
        if self.font_review.is_some() {
            match key.as_str() {
                "escape" => self.cancel_review(cx),
                "tab" if modifiers.shift => window.focus_prev(),
                "tab" => window.focus_next(),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if self.list.is_some() {
            self.list_key(key, modifiers.shift, window, cx);
            return;
        }
        if self.numbering.is_some() {
            match key.as_str() {
                "tab" if modifiers.shift => window.focus_prev(),
                "tab" => window.focus_next(),
                "escape" => {
                    self.numbering = None;
                    self.focus.focus(window);
                    cx.notify();
                }
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if key == "tab" {
            self.ui.reveal_focus = true;
            if modifiers.shift {
                window.focus_prev();
            } else {
                window.focus_next();
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if key == "escape" {
            self.drag = None;
            if self.ui.pending.take().is_none() {
                match self.ui.screen {
                    Screen::Size => self.ui.screen = Screen::Home,
                    Screen::Review => self.ui.screen = self.ui.previous,
                    Screen::Home if self.ui.active => self.ui.screen = self.ui.previous,
                    _ => self.ui.output = false,
                }
            }
            self.panel = SidePanel::Inspector;
            self.focus.focus(window);
            cx.notify();
            return;
        }
        if self.ui.pending.is_some() {
            return;
        }
        if (modifiers.control || modifiers.platform) && key == "o" {
            self.request(crate::documents::Action::Open, cx);
            return;
        }
        if matches!(self.ui.screen, Screen::Home | Screen::Size) {
            return;
        }
        if (modifiers.control || modifiers.platform) && key == "s" {
            self.save_copy(false, cx);
        } else if (modifiers.control || modifiers.platform) && matches!(key.as_str(), "z" | "y") {
            self.history(modifiers.shift || key == "y", cx);
            cx.stop_propagation();
        } else if self.ui.screen == Screen::Edit
            && self.studio.selected().is_some()
            && !modifiers.control
            && !modifiers.platform
        {
            let step = if modifiers.shift { 5.0 } else { 1.0 };
            let (dx, dy) = match key.as_str() {
                "left" => (-step, 0.0),
                "right" => (step, 0.0),
                "up" => (0.0, -step),
                "down" => (0.0, step),
                _ => return,
            };
            self.edit(cx, |state| state.nudge(dx, dy));
            cx.stop_propagation();
        }
    }
}

fn finish_task(task: gpui::Task<Result<String, String>>, cx: &mut Context<Desktop>) {
    cx.spawn(async move |entity, cx| {
        let result = task.await;
        let _ = entity.update(cx, |view, cx| {
            view.busy = false;
            view.notice = result.unwrap_or_else(|error| error);
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

fn box_field(placeholder: &'static str, cx: &mut Context<Desktop>) -> Entity<InputLine> {
    cx.new(|cx| InputLine::new(String::new(), placeholder, cx))
}

fn field(
    key: Field,
    text: String,
    placeholder: &'static str,
    cx: &mut Context<Desktop>,
) -> Entity<InputLine> {
    let field = cx.new(|cx| InputLine::new(text, placeholder, cx));
    cx.subscribe(&field, move |view, _, event, cx| {
        view.field_event(&key, event, cx)
    })
    .detach();
    field
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(next) = self.pending_image.take()
            && let Some(previous) = std::mem::replace(&mut self.image, next)
        {
            let _ = window.drop_image(previous);
        }
        let content = everyday::render(self, window, cx);
        div()
            .id("vellum-desktop")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BASE))
            .text_color(rgb(TEXT))
            .text_size(px(13.0))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(stage::motion))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(stage::finish))
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if view.drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(content)
    }
}
