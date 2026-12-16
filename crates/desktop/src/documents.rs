use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use editor::studio::{Output, Sample, Studio, StudioError};
use formats::OutputFormat;
use gpui::{Context, PathPromptOptions};

use crate::{
    app::{Desktop, SidePanel},
    everyday::Screen,
    io,
};

pub enum Action {
    Sample(Sample),
    Blank,
    Import,
    Open,
    MapBtw(PathBuf),
    Recent(PathBuf),
}

pub(crate) const BTW_OPENED: &str =
    "Review the imported layout. Save label creates an editable .vpack copy.";

pub(crate) fn is_btw(path: &Path) -> bool {
    formats::InputFormat::from_path(path).ok() == Some(formats::InputFormat::Btw)
}

pub(crate) fn read_inputs(
    path: &Path,
    mapping: Option<&Path>,
) -> std::io::Result<(Vec<u8>, Option<Vec<u8>>)> {
    let bytes = io::read_label(path)?;
    let json = mapping.map(io::read_label).transpose().map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("Could not read import mapping: {error}"),
        )
    })?;
    Ok((bytes, json))
}

#[derive(Default)]
pub struct Preferences {
    pub advanced: bool,
    pub recent: Vec<PathBuf>,
}

impl Preferences {
    fn file() -> Option<PathBuf> {
        let base = std::env::var_os(if cfg!(windows) {
            "APPDATA"
        } else {
            "XDG_CONFIG_HOME"
        })
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|p| p.join(".config")))?;
        Some(base.join("vellum").join("desktop-preferences"))
    }

    pub fn load() -> Self {
        let Some(data) = Self::file().and_then(|p| fs::read_to_string(p).ok()) else {
            return Self::default();
        };
        let mut lines = data.lines();
        Self {
            advanced: lines.next() == Some("advanced"),
            recent: lines
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .take(6)
                .collect(),
        }
    }

    pub fn store(&self) -> std::io::Result<()> {
        let file = Self::file().ok_or_else(|| std::io::Error::other("No preferences folder"))?;
        let folder = file.parent().unwrap();
        fs::create_dir_all(folder)?;
        let mut temp = tempfile::NamedTempFile::new_in(folder)?;
        writeln!(
            temp,
            "{}",
            if self.advanced { "advanced" } else { "simple" }
        )?;
        for path in &self.recent {
            if let Some(name) = path.to_str().filter(|s| !s.contains(['\r', '\n'])) {
                writeln!(temp, "{name}")?;
            }
        }
        temp.persist(file)?;
        Ok(())
    }
}

// Reuse Studio's canonical encoder without changing the user's technical output choice.
fn encode(studio: &mut Studio, pdf: bool) -> Result<Vec<u8>, StudioError> {
    let previous = studio.output;
    studio.output = if pdf {
        Output::Render(OutputFormat::Pdf)
    } else {
        Output::Package
    };
    let result = studio.artifact();
    studio.output = previous;
    result.map(|a| a.bytes)
}

impl Desktop {
    pub fn request(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.ui.dirty {
            self.ui.pending = Some(action);
            cx.notify();
        } else {
            self.replace(action, cx);
        }
    }

    pub fn replace(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Sample(sample) => match Studio::new(sample) {
                Ok(studio) => {
                    self.studio = studio;
                    self.panel = SidePanel::Inspector;
                    self.changed_document(cx);
                }
                Err(e) => self.notice = e.to_string(),
            },
            Action::Blank => self.create_blank(cx),
            Action::Import => self.import(cx),
            Action::Recent(path) => self.read_document(path, None, cx),
            Action::Open | Action::MapBtw(_) => {
                let source = match action {
                    Action::MapBtw(path) => Some(path),
                    _ => None,
                };
                let title = if source.is_some() {
                    "Choose a field and font mapping (.json)"
                } else {
                    "Open label"
                };
                self.busy = true;
                self.ui.picker = true;
                let prompt = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(title.into()),
                });
                cx.spawn(async move |entity, cx| {
                    let result = prompt.await;
                    let _ =
                        entity.update(cx, |view, cx| {
                            view.busy = false;
                            view.ui.picker = false;
                            match result {
                                Ok(Ok(Some(paths))) => {
                                    if let Some(path) = paths.into_iter().next() {
                                        if let Some(source) = source {
                                            view.read_document(source, Some(path), cx);
                                        } else {
                                            view.read_document(path, None, cx);
                                        }
                                    }
                                }
                                Ok(Ok(None)) => (),
                                _ => view.notice =
                                    "Could not open the file chooser. Check your desktop settings."
                                        .into(),
                            }
                            cx.notify();
                        });
                })
                .detach();
            }
        }
        cx.notify();
    }

    pub(crate) fn remember(&mut self, path: PathBuf) {
        let prefs = &mut self.ui.preferences;
        prefs.recent.retain(|p| p != &path);
        prefs.recent.insert(0, path);
        prefs.recent.truncate(6);
        if prefs.store().is_err() {
            self.notice
                .push_str(" Recent labels are available only in this session.");
        }
    }

    fn read_document(&mut self, path: PathBuf, mapping: Option<PathBuf>, cx: &mut Context<Self>) {
        self.busy = true;
        self.ui.picker = true;
        self.ui.mapping_source = None;
        let retry = mapping.is_some();
        let task = cx.background_executor().spawn(async move {
            let result = read_inputs(&path, mapping.as_deref());
            (path, result)
        });
        cx.spawn(async move |entity, cx| {
            let (path, result) = task.await;
            let _ = entity.update(cx, |view, cx| {
                view.busy = false;
                view.ui.picker = false;
                let btw = is_btw(&path);
                let can_retry_mapping = btw && (result.is_ok() || retry);
                let opened = result.map_err(|e| e.to_string()).and_then(|(bytes, json)| {
                    if view
                        .begin_review(&path, &bytes, json.as_deref(), view.studio.dpi, cx)
                        .map_err(|e| e.to_string())?
                    {
                        return Ok(false);
                    }
                    view.studio
                        .import_with_mappings(
                            &path.to_string_lossy(),
                            &bytes,
                            "",
                            None,
                            json.as_deref(),
                            None,
                        )
                        .map(|()| true)
                        .map_err(|e| e.to_string())
                });
                match opened {
                    Ok(false) => (),
                    Ok(true) => {
                        view.panel = SidePanel::Inspector;
                        view.changed_document(cx);
                        if btw {
                            view.notice = BTW_OPENED.into();
                        }
                        view.remember(path);
                    }
                    Err(error) => {
                        view.notice = format!("Could not open this label. {error}");
                        if let Some(panel) = &mut view.font_review {
                            panel.mapping_failed(view.notice.clone());
                        }
                        if can_retry_mapping {
                            view.ui.mapping_source = Some(path);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn save_copy(&mut self, pdf: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        // Editable packages do not validate omitted artwork. Resolve the
        // current draft's diagnostics before opening a chooser, never queue a save.
        if self.updating_preview() {
            self.refresh(cx);
        }
        if self.problem().is_some() {
            self.ui.screen = Screen::Fill;
            self.ui.focus_first = true;
            self.notice = "Check the highlighted details before saving.".into();
            cx.notify();
            return;
        }
        let Ok(bytes) = encode(&mut self.studio, pdf) else {
            self.notice =
                "This label cannot be saved yet. Check the label details and warnings.".into();
            cx.notify();
            return;
        };
        let ext = if pdf { "pdf" } else { "vpack" };
        let title = self
            .title()
            .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "-");
        self.save_bytes(&title, ext, bytes, cx);
    }

    pub(crate) fn save_bytes(
        &mut self,
        title: &str,
        ext: &'static str,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        let pdf = ext == "pdf";
        let directory = std::env::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let prompt = cx.prompt_for_new_path(&directory, Some(&format!("{title}.{ext}")));
        self.busy = true;
        self.ui.picker = true;
        cx.spawn(async move|entity,cx|{
            let result=match prompt.await{
                Ok(Ok(Some(mut path)))=>{
                    if !path.extension().is_some_and(|s|s.eq_ignore_ascii_case(ext)){
                        path.as_mut_os_string().push(format!(".{ext}"));
                    }
                    cx.background_executor().spawn(async move{
                        io::export(&path,&bytes).map(|_|Some(path)).map_err(|e|match e.kind(){
                            std::io::ErrorKind::AlreadyExists=>"That name is already taken. Choose a new name to keep both copies.",
                            _=>"Could not save the file. Choose a writable folder and try again.",
                        })
                    }).await
                }
                Ok(Ok(None))=>Ok(None),
                _=>Err("Could not open the save dialog. Check your desktop settings."),
            };
            let _=entity.update(cx,|view,cx|{
                view.busy=false;
                view.ui.picker=false;
                if let Some(list) = &mut view.list {
                    list.message = match result {
                        Ok(Some(path)) => {
                            let name = path.file_name().unwrap_or_default().to_string_lossy();
                            let message = format!("PDF saved · {name}");
                            list.saved_path = Some(path);
                            message
                        }
                        Ok(None) => "Save canceled. Your working copy is still open.".into(),
                        Err(e) => e.into(),
                    };
                    cx.notify();
                    return;
                }
                match result{
                    Ok(Some(path)) if pdf=>view.notice=format!("PDF saved · {}",path.file_name().unwrap_or_default().to_string_lossy()),
                    Ok(Some(path))=>{
                        view.ui.dirty = !view.studio.editor.preview_record().is_empty();
                        view.notice=if view.ui.dirty{"Label saved without preview-only values."}else{"Editable label saved."}.into();
                        view.remember(path);
                    },
                    Ok(None)=>view.notice="Save canceled. Your label is still open.".into(),
                    Err(e)=>view.notice=e.into(),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_btw_reads_binary_and_explicit_mapping_without_modifying_either() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("shipping.BtW");
        let mapping = dir.path().join("fields.json");
        let binary = b"\xff\0\x80label";
        let json = br#"{"fields":{"Order":"order"},"fonts":{"Body":"monospace"}}"#;
        fs::write(&source, binary).unwrap();
        assert!(is_btw(&source));
        assert!(read_inputs(&source, Some(&mapping)).is_err());
        fs::write(&mapping, json).unwrap();
        let (bytes, map) = read_inputs(&source, Some(&mapping)).unwrap();
        assert_eq!(bytes, binary);
        assert_eq!(map.as_deref(), Some(json.as_slice()));
        assert_eq!(fs::read(source).unwrap(), binary);
        assert_eq!(fs::read(mapping).unwrap(), json);
    }

    #[test]
    fn conditional_preview_keeps_design_geometry_and_record_separate() {
        use editor::studio::Property;
        let mut studio = Studio::new(Sample::Bin).unwrap();
        studio
            .add_variable("show_zone", ir::ValueType::Boolean)
            .unwrap();
        studio.set_variable("show_zone", "true").unwrap();
        studio.editor.select(["zone"]).unwrap();
        studio
            .set_property(Property::ShowWhen, "show_zone")
            .unwrap();
        studio.load_preview_data(br#"{"location":{"type":"text","value":"000042"},"show_zone":{"type":"boolean","value":false}}"#).unwrap();
        studio.set_property(Property::X, "3.25").unwrap();
        let frame = studio.placed_selection_frame().unwrap();
        assert_eq!(frame[0], 3.25);
        assert!(studio.hidden_layers().contains("zone"));
        let saved = encode(&mut studio, false).unwrap();
        let pdf = encode(&mut studio, true).unwrap();
        let thermal = studio.render(OutputFormat::Zpl).unwrap().bytes;
        assert!(studio.render_for_print(OutputFormat::Zpl).is_err());

        studio.set_zoom(150);
        studio.grid = !studio.grid;
        for format in [OutputFormat::Png, OutputFormat::Svg] {
            studio.render(format).unwrap();
        }
        assert_eq!(studio.variable_text("location"), "000042");
        assert_eq!(studio.selected().unwrap().id, "zone");
        assert_eq!(studio.placed_selection_frame(), Some(frame));
        assert_eq!(encode(&mut studio, false).unwrap(), saved);
        assert_eq!(encode(&mut studio, true).unwrap(), pdf);
        assert_eq!(studio.render(OutputFormat::Zpl).unwrap().bytes, thermal);
        studio.history(false).unwrap();
        assert_eq!(studio.placed_selection_frame().unwrap()[0], 3.);
        studio.history(true).unwrap();
        assert_eq!(studio.placed_selection_frame(), Some(frame));
        studio.set_variable("show_zone", "true").unwrap();
        assert!(!studio.hidden_layers().contains("zone"));
        assert_ne!(encode(&mut studio, true).unwrap(), pdf);
        assert_eq!(encode(&mut studio, false).unwrap(), saved);
    }

    #[test]
    fn editable_copy_preserves_fields_history_and_output_choice() {
        let mut studio = Studio::new(Sample::Carton).unwrap();
        let output = studio.output;
        studio.set_variable("destination", "000042").unwrap();
        let bytes = encode(&mut studio, false).unwrap();
        let pdf = encode(&mut studio, true).unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        assert_eq!(studio.output, output);
        studio.history(false).unwrap();
        assert_eq!(studio.variable_text("destination"), "RNO DC-04");
        studio.history(true).unwrap();
        assert_eq!(encode(&mut studio, false).unwrap(), bytes);
        let mut reopened = Studio::new(Sample::Bin).unwrap();
        reopened.import("copy.vpack", &bytes, "", None).unwrap();
        assert_eq!(reopened.variable_text("destination"), "000042");
        assert_eq!(reopened.variable_text("sscc"), "000123456789012343");
        assert_eq!(encode(&mut reopened, true).unwrap(), pdf);
        assert!(reopened.set_variable("units", "oops").is_err());
        assert!(encode(&mut reopened, true).is_err());
        assert_eq!(reopened.output, output);
    }
}
