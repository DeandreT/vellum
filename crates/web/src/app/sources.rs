use super::{LocalFile, State, Status, Studio, everyday::list, mutate, read_file};
use crate::authoring::list::List;
use leptos::prelude::*;
use web_sys::HtmlInputElement;

type Pending = RwSignal<Option<(u64, Option<String>)>>;

pub(super) fn controls(studio: State, status: Status) -> impl IntoView {
    let name = RwSignal::new(String::new());
    let pending = Pending::new(None);
    let begin = move |choice: Option<String>| {
        status.set(None);
        if let Some(token) = studio.try_update(|s| match &choice {
            Some(label) => s.begin_btw_add(label),
            None => s.begin_btw_sources(),
        }) {
            pending.set(Some((token, choice)));
        }
    };
    view! {
        <Show when=move ||studio.with(Studio::is_btw_form)>
            <section class="local-sets">
                <strong>"Local record sets"</strong>
                <small>"Name a CSV choice or replace all choices with typed JSON. Omit the selector column. Rows stay in this tab."</small>
                <label>"Choice name"
                    <input autocomplete="off" prop:value=move ||name.get()
                        on:input=move |e|name.set(event_target_value(&e))/>
                </label>
                <div class="action-row">
                    <button disabled=move ||name.with(|v|v.trim().is_empty())
                        on:click=move |_|begin(Some(name.get_untracked().trim().into()))>"Add / replace CSV"</button>
                    <button on:click=move |_|begin(None)>"Replace from JSON"</button>
                </div>
                {move ||studio.with(|s|{
                    let selected=s.btw_selection();
                    let choices=s.btw_choices();
                    (!choices.is_empty()).then(||view!{
                        <label>"Record set"
                            <select on:change=move |e|mutate(studio,status,|s|s.select_btw_source(&event_target_value(&e)))>
                                <option value="" disabled selected=selected.is_none()>"Choose a record set"</option>
                                {choices.into_iter().map(|choice|{
                                    let active=selected.is_some_and(|(label,_)|label==choice);
                                    view!{<option value=choice.to_owned() selected=active>{choice.to_owned()}</option>}
                                }).collect_view()}
                            </select>
                        </label>
                        {selected.map(|(_,i)|{
                            let count=s.btw_rows().len();
                            let first=i==0;
                            let last=i+1>=count;
                            view!{
                                <div class="action-row">
                                    <button disabled=first on:click=move |_|mutate(studio,status,|s|s.select_btw_row(i.saturating_sub(1)))>"Previous"</button>
                                    <span role="status">{format!("Row {} of {count}",i+1)}</span>
                                    <button disabled=last on:click=move |_|mutate(studio,status,|s|s.select_btw_row(i+1))>"Next"</button>
                                </div>
                            }
                        })}
                    })
                })}
                <button on:click=move |_|{
                    studio.update(Studio::clear_btw_sources);
                    name.set(String::new());
                    status.set(None);
                }>"Manual entry · clear sets"</button>
                {move ||pending.get().map(|(token,choice)|picker(studio,status,pending,name,token,choice))}
            </section>
        </Show>
    }
}

fn picker(
    studio: State,
    status: Status,
    pending: Pending,
    name: RwSignal<String>,
    token: u64,
    choice: Option<String>,
) -> impl IntoView {
    let modal = NodeRef::<leptos::html::Dialog>::new();
    let file = RwSignal::new(None::<LocalFile>);
    let generation = RwSignal::new(0);
    let loading = RwSignal::new(false);
    let error = Status::new(None);
    let csv = choice.is_some();
    let heading = choice
        .as_ref()
        .map_or_else(|| "Replace all record sets".into(), |v| format!("Link {v}"));
    let choice = StoredValue::new(choice);
    request_animation_frame(move || {
        if let Some(el) = modal.get_untracked() {
            let _ = el.show_modal();
        }
    });
    let finish = move |result: Result<(), editor::studio::StudioError>| {
        match result {
            Ok(()) => {
                name.set(String::new());
                status.set(Some("Choose a record set to preview.".into()));
            }
            Err(e) => status.set(Some(e.to_string())),
        }
        pending.set(None);
    };
    view! {
        <dialog node_ref=modal aria-label="Local record sets" on:cancel=move |_: web_sys::Event|pending.set(None)>
            <div class="drawer-head">
                <h2>{heading}</h2>
                <button on:click=move |_|pending.set(None)>"Cancel"</button>
            </div>
            <label>{if csv {"CSV with column names"} else {"JSON object of choice names and typed record arrays"}}
                <input type="file" accept=if csv {".csv"} else {".json"} on:change=move |e|{
                    let input=event_target::<HtmlInputElement>(&e);
                    let selected=input.files().and_then(|f|f.get(0));
                    error.set(None);
                    if selected.as_ref().is_some_and(|f|f.size()>4_194_304.) {
                        read_file(None,file,generation,loading,error);
                        error.set(Some("Choose a file up to 4 MiB.".into()));
                    } else {
                        read_file(selected,file,generation,loading,error);
                    }
                }/>
            </label>
            <p role="alert" class="problem">{move ||error.get()}</p>
            {move ||file.with(|f|f.as_ref().map(|f|{
                if csv {
                    if !std::path::Path::new(&f.name).extension().is_some_and(|ext|ext.eq_ignore_ascii_case("csv")) {
                        return view!{<p role="alert" class="problem">"Choose a CSV file with column names."</p>}.into_any();
                    }
                    let mapped=studio.with_untracked(|s|{
                        let selector=s.editor.template().operator_form.as_ref()
                            .and_then(|form|form.fields.first()).ok_or("Reopen the mapped form.")?;
                        let list=List::open(s,&f.name,&f.bytes)?;
                        if list.records.columns().any(|c|c==selector.variable) {
                            return Err("Omit the selector column. The choice supplies it.".to_string());
                        }
                        Ok((RwSignal::new(list),selector.variable.clone()))
                    });
                    match mapped {
                        Ok((list,selector))=>view!{
                            <p>"Match columns for every row. Examples show the first row."</p>
                            {list::match_sources(list,&selector)}
                            <button class="primary finish" on:click=move |_|{
                                if let Some(result)=studio.try_update(|s|list.with_untracked(|l|
                                    choice.with_value(|c|s.add_btw_source(token,c.as_deref().unwrap(),&l.records)))) {
                                    finish(result);
                                }
                            }>"Link rows"</button>
                        }.into_any(),
                        Err(message)=>view!{<p role="alert" class="problem">{message}</p>}.into_any(),
                    }
                } else {
                    view!{
                        <button class="primary finish" on:click=move |_|file.with_untracked(|file|{
                            if let Some(file)=file && let Some(result)=studio.try_update(|s|s.load_btw_sources(token,&file.bytes)) {
                                finish(result);
                            }
                        })>"Load choices"</button>
                    }.into_any()
                }
            }))}
        </dialog>
    }
}
