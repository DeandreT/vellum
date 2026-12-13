use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use editor::{
    Editor,
    studio::{Artifact, Output, Sample, Studio, StudioError},
};
use formats::OutputFormat;
use gpui::{Context, Image, ImageFormat, RenderImage};

use super::{Desktop, everyday};

#[derive(Default)]
pub(super) struct Live {
    generation: u64,
    due: Option<Instant>,
    running: bool,
}

struct Rendered {
    image: Option<Arc<RenderImage>>,
    issues: Vec<String>,
    digest: String,
    output: Output,
    artifact: Result<Artifact, String>,
}

fn render(studio: &Studio, decode: impl Fn(Image) -> Result<Arc<RenderImage>, String>) -> Rendered {
    let mut issues = Vec::new();
    let image = studio
        .preview(OutputFormat::Png, studio.dpi)
        .map_err(|e| e.to_string())
        .and_then(|preview| {
            issues = preview.issues;
            decode(Image::from_bytes(ImageFormat::Png, preview.bytes))
        })
        .map(|image| everyday::display_image(studio, image, decode))
        .map_err(|error| issues.push(error))
        .ok();
    let digest = studio
        .revision()
        .map(|p| {
            p.manifest()
                .template_sha256()
                .as_str()
                .chars()
                .take(14)
                .collect()
        })
        .unwrap_or_default();
    Rendered {
        image,
        issues,
        digest,
        output: studio.output,
        artifact: studio.artifact().map_err(|e| e.to_string()),
    }
}

impl Desktop {
    pub(crate) fn updating_preview(&self) -> bool {
        self.live.due.is_some()
    }

    // Even a rejected edit supersedes the last good image and output. In
    // particular, never snapshot the old typed value behind invalid raw input.
    fn invalidate(&mut self) -> bool {
        self.live.generation += 1;
        self.live.due = None;
        self.pending_image = Some(None);
        self.preview_issues.clear();
        self.digest.clear();
        if let Some(message) = self.problem().and_then(|name| self.repair(name)) {
            self.artifact = Err(message);
            return false;
        }
        self.artifact = Err("Updating preview…".into());
        true
    }

    fn publish(&mut self, result: Rendered) {
        self.live.due = None;
        self.pending_image = Some(result.image);
        self.preview_issues = result.issues;
        self.digest = result.digest;
        if let Some(message) = self.problem().and_then(|name| self.repair(name)) {
            self.artifact = Err(message);
        } else if self.studio.output == result.output {
            self.artifact = result.artifact;
        } else {
            self.refresh_output();
        }
    }

    pub(crate) fn refresh(&mut self, cx: &Context<Self>) {
        if self.invalidate() {
            self.publish(render(&self.studio, everyday::decoder(cx)));
        }
    }

    pub(super) fn queue_preview(&mut self, cx: &mut Context<Self>) {
        if !self.invalidate() {
            return;
        }
        self.live.due = Some(Instant::now() + Duration::from_millis(250));
        if self.live.running {
            return;
        }
        self.live.running = true;
        // One timer or one render, never a queue of snapshots. Edits during a
        // render only replace the deadline; the next pass reads the latest draft.
        cx.spawn(async move |entity, cx| {
            loop {
                let Ok(Some(due)) = entity.update(cx, |view, _| {
                    view.live.running = view.live.due.is_some();
                    view.live.due
                }) else {
                    return;
                };
                if let Some(delay) = due.checked_duration_since(Instant::now()) {
                    cx.background_executor().timer(delay).await;
                    continue;
                }
                let Ok((generation, job)) = entity.update(cx, |view, cx| {
                    let template = view.studio.editor.template().clone();
                    let record = view.studio.editor.preview_record().clone();
                    let dpi = view.studio.dpi;
                    let output = view.studio.output;
                    let decode = everyday::decoder(cx);
                    let job = cx.background_executor().spawn(async move {
                        // As in list preview, isolate rendering from live history,
                        // selection and preferences. Only render inputs cross threads.
                        let mut snapshot = Studio::new(Sample::Bin)?;
                        snapshot.editor = Editor::new(template)?;
                        snapshot.editor.set_preview_record(record)?;
                        snapshot.dpi = dpi;
                        snapshot.output = output;
                        Ok::<_, StudioError>(render(&snapshot, decode))
                    });
                    (view.live.generation, job)
                }) else {
                    return;
                };
                let result = job.await;
                let _ = entity.update(cx, |view, cx| {
                    if generation != view.live.generation {
                        return;
                    }
                    match result {
                        Ok(result) => view.publish(result),
                        Err(error) => {
                            view.live.due = None;
                            view.preview_issues.push(error.to_string());
                            view.artifact = Err(error.to_string());
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
