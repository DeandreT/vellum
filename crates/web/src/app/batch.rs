use editor::studio::{Output, batch::batch_artifact};
use formats::OutputFormat;
use leptos::prelude::*;
use web_sys::HtmlInputElement;

use crate::browser::{LocalFile, download_as, read_file};

use super::{State, Status};

#[derive(Clone, Copy)]
struct Upload {
    file: RwSignal<Option<LocalFile>>,
    loading: RwSignal<bool>,
    selected: RwSignal<bool>,
}

impl Upload {
    fn failed(self) -> bool {
        self.selected.get() && !self.loading.get() && self.file.with(Option::is_none)
    }
}

fn file_field(
    label: &'static str,
    accept: &'static str,
    status: Status,
) -> (Upload, impl IntoView) {
    let file = RwSignal::new(None::<LocalFile>);
    let loading = RwSignal::new(false);
    let selected = RwSignal::new(false);
    let picker = NodeRef::<leptos::html::Input>::new();
    let upload = Upload {
        file,
        loading,
        selected,
    };
    let generation = RwSignal::new(0);
    (
        upload,
        view! {
            <label><span>{label}</span>
                <input type="file" node_ref=picker accept=accept on:change=move |event| {
                    let input = event_target::<HtmlInputElement>(&event);
                    let choice = input.files().and_then(|files| files.get(0));
                    selected.set(choice.is_some());
                    read_file(choice, file, generation, loading, status);
                } />
                {move || upload.failed().then(|| view! {
                    <span class="import-error" role="alert">"File unreadable. Choose a replacement or clear this selection."</span>
                })}
            </label>
            {move || selected.get().then(|| view! {
                <button type="button" aria-label=format!("Clear {label}") on:click=move |_| {
                    if let Some(input) = picker.get_untracked() {
                        input.set_value("");
                        selected.set(false);
                        read_file(None, file, generation, loading, status);
                        status.set(None);
                    }
                }>"Clear selection"</button>
            })}
        },
    )
}

pub fn dialog(studio: State, status: Status, open: RwSignal<bool>) -> impl IntoView {
    let (records, records_view) = file_field("Typed records (JSON array)", ".json", status);
    let (back, back_view) = file_field("Back design (optional)", ".vellum,.vpack", status);
    let (separator, separator_view) =
        file_field("Leading separator (optional)", ".vellum,.vpack", status);
    let blocked = move || {
        records.file.with(Option::is_none)
            || [records, back, separator]
                .into_iter()
                .any(|upload| upload.loading.get() || upload.failed())
    };
    let export = move |_| {
        if untrack(blocked) {
            status.set(Some(
                "Resolve the selected files before downloading.".into(),
            ));
            return;
        }
        let result = records.file.with_untracked(|records| {
            let records = records.as_ref().ok_or("Choose a records file first.")?;
            let artifact = back
                .file
                .with_untracked(|back| {
                    separator.file.with_untracked(|separator| {
                        studio.with_untracked(|studio| {
                            batch_artifact(
                                studio.editor.template(),
                                &records.bytes,
                                back.as_ref()
                                    .map(|file| (file.name.as_str(), file.bytes.as_slice())),
                                separator
                                    .as_ref()
                                    .map(|file| (file.name.as_str(), file.bytes.as_slice())),
                            )
                        })
                    })
                })
                .map_err(|error| error.to_string())?;
            download_as(
                &artifact,
                Output::Render(OutputFormat::Pdf),
                "labels-batch.pdf",
            )?;
            Ok::<_, String>(
                artifact
                    .diagnostics
                    .first()
                    .map(|item| format!("{} · {}", item.location, item.message)),
            )
        });
        status.set(match result {
            Ok(warning) => warning,
            Err(error) => Some(error),
        });
    };
    view! {
        <div class="drawer-screen" on:click=move |_| open.set(false)></div>
        <aside class="drawer" aria-label="Batch PDF">
            <div class="drawer-head">
                <div><span class="eyebrow">"LAYOUT"</span><h2>"Batch PDF"</h2></div>
                <button on:click=move |_| open.set(false)>"Close"</button>
            </div>
            <p class="muted">"The open label is the front. Use the same oriented stock for an optional back and separator. The separator uses saved defaults."</p>
            {records_view}
            {back_view}
            {separator_view}
            <p class="import-error" role="status">{move || status.get()}</p>
            <button class="primary" disabled=blocked
                on:click=export>"Download batch PDF"</button>
        </aside>
    }
}
