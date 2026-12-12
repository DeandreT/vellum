use editor::studio::{
    Output, Studio,
    sheet::{SheetProperty, parse_selection, sheet_artifact},
};
use formats::OutputFormat;
use leptos::prelude::*;
use web_sys::HtmlInputElement;

use crate::browser::{LocalFile, download_as, mutate, read_file};

pub fn dialog(
    studio: RwSignal<Studio>,
    status: RwSignal<Option<String>>,
    open: RwSignal<bool>,
) -> impl IntoView {
    match studio.with_untracked(Studio::sheet_form) {
        Ok(preset) => {
            let fields = SheetProperty::ALL.map(|property| RwSignal::new(property.text(preset)));
            let records = RwSignal::new(None::<LocalFile>);
            let generation = RwSignal::new(0);
            let loading = RwSignal::new(false);
            let first = RwSignal::new(String::new());
            let used = RwSignal::new(String::new());
            let saved = move || {
                studio.with(|studio| {
                    studio.editor.template().sheet.is_some_and(|preset| {
                        SheetProperty::ALL
                            .into_iter()
                            .zip(fields)
                            .all(|(property, value)| value.get() == property.text(preset))
                    })
                })
            };
            let export = move |_| {
                let result: Result<_, String> = records.with_untracked(|file| {
                    let file = file.as_ref().ok_or("Choose a records file first.")?;
                    let selection = parse_selection(&first.get_untracked(), &used.get_untracked())
                        .map_err(|error| error.to_string())?;
                    let artifact = studio
                        .with_untracked(|studio| {
                            sheet_artifact(studio.editor.template(), &file.bytes, &selection)
                        })
                        .map_err(|error| error.to_string())?;
                    download_as(
                        &artifact,
                        Output::Render(OutputFormat::Pdf),
                        "labels-sheet.pdf",
                    )?;
                    Ok(artifact
                        .diagnostics
                        .first()
                        .map(|item| format!("{} · {}", item.location, item.message)))
                });
                status.set(match result {
                    Ok(warning) => warning,
                    Err(error) => Some(error),
                });
            };
            view! {
                <div class="drawer-screen" on:click=move |_| open.set(false)></div>
                <aside class="drawer" aria-label="Sheet PDF export">
                    <div class="drawer-head">
                        <div><span class="eyebrow">"STOCK"</span><h2>"Sheet PDF"</h2></div>
                        <button on:click=move |_| open.set(false)>"Close"</button>
                    </div>
                    <p class="muted">"Save a reusable grid with this label. Pitch is the distance between neighboring label origins."</p>
                    <div class="property-grid">
                        {SheetProperty::ALL.into_iter().zip(fields).map(|(property, value)| view! {
                            <label>
                                <span>{property.title()}</span>
                                <input inputmode="decimal" prop:value=move || value.get()
                                    on:input=move |event| value.set(event_target_value(&event)) />
                            </label>
                        }).collect_view()}
                    </div>
                    <div class="action-row">
                        <button on:click=move |_| mutate(studio, status, |studio| {
                            studio.configure_sheet(|property| fields[property as usize].get_untracked())?;
                            if let Some(preset) = studio.editor.template().sheet {
                                for (property, field) in SheetProperty::ALL.into_iter().zip(fields) {
                                    field.set(property.text(preset));
                                }
                            }
                            Ok(())
                        })>"Save preset"</button>
                        <button disabled=move || studio.with(|s| s.editor.template().sheet.is_none())
                            on:click=move |_| mutate(studio, status, |s| {
                                Ok(s.editor.set_sheet_preset(None)?)
                            })>"Remove preset"</button>
                    </div>
                    <label><span>"Typed records (JSON array)"</span><input type="file" accept=".json"
                        on:change=move |event| {
                            let input = event_target::<HtmlInputElement>(&event);
                            read_file(input.files().and_then(|files| files.get(0)), records, generation, loading, status);
                        } /></label>
                    <label><span>"Start cell, row,column (optional)"</span>
                        <input placeholder="1,1" on:input=move |e| first.set(event_target_value(&e)) /></label>
                    <label><span>"Used cells on first sheet (optional)"</span>
                        <textarea rows="2" placeholder="1,1; 2,2" on:input=move |e| used.set(event_target_value(&e))></textarea></label>
                    <p class="muted small">"Unused cells fill in row order. Overflow begins at the top-left of the next sheet."</p>
                    <p class="import-error" role="status">{move || status.get()}</p>
                    <button class="primary" disabled=move || !saved() || loading.get() || records.with(Option::is_none)
                        on:click=export>"Download sheet PDF"</button>
                </aside>
            }.into_any()
        }
        Err(error) => {
            view! { <p class="startup-error" role="alert">{error.to_string()}</p> }.into_any()
        }
    }
}
