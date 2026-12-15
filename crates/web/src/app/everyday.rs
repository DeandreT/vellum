use super::{State, Status, precision};
use crate::{
    authoring::{caption, fields, problem, size, title, uses},
    browser::{download, mutate, notice, read_file},
    canvas::canvas,
};
use editor::studio::{Artifact, InsertKind, Output, Property, Sample, Studio};
use formats::{OutputFormat, Severity};
use ir::{Unit, ValueType};
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, HtmlInputElement, KeyboardEvent, UrlSearchParams};

mod home;
pub(super) mod list;
mod paper;

const PREFERENCE: &str = "vellum.studio.advanced";
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Fill,
    Edit,
    Advanced,
    Review,
}

#[derive(Clone, Copy)]
pub(super) struct Desk {
    pub studio: State,
    pub status: Status,
    page: RwSignal<Page>,
    back: RwSignal<Page>,
    advanced: RwSignal<bool>,
    recent: RwSignal<Vec<home::Draft>>,
    focus: RwSignal<String>,
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

impl Desk {
    fn go(self, page: Page) {
        if page == Page::Review {
            self.back.set(self.page.get_untracked());
        }
        self.page.set(page);
    }
    fn layout(self) {
        self.go(if self.advanced.get_untracked() {
            Page::Advanced
        } else {
            Page::Edit
        });
    }
    fn toggle(self) {
        let enable = self.page.get_untracked() != Page::Advanced;
        self.advanced.set(enable);
        if let Some(prefs) = storage() {
            let _ = prefs.set_item(PREFERENCE, if enable { "on" } else { "off" });
        }
        self.layout();
    }
    fn opened(self) {
        self.status.set(None);
        let first = self.studio.with_untracked(|s| fields(s).into_iter().next());
        if let Some(first) = first {
            self.focus.set(first);
            self.go(Page::Fill);
        } else {
            self.layout();
        }
    }
    fn save(self) {
        // The selected technical output is independent of the editable download.
        let result = self.studio.try_update_untracked(|s| {
            let previous = std::mem::replace(&mut s.output, Output::Package);
            let artifact = s.artifact();
            s.output = previous;
            artifact
                .map_err(|e| e.to_string())
                .and_then(|a| download(&a, Output::Package))
        });
        if let Some(result) = result {
            self.status.set(Some(result.err().unwrap_or_else(|| {
                "Editable label download requested. Check your browser’s downloads.".into()
            })));
        }
    }
    fn issue(self) -> Option<String> {
        self.studio
            .with(|s| fields(s).into_iter().find_map(|n| problem(s, &n)))
    }
}

// A replacement can discard *another* tab-local slot, not just the visible one.
// Browsers cannot tell us whether a requested download finished.
pub(super) fn replace_allowed(studio: State, imported: bool) -> bool {
    let previous = studio.with_untracked(|s| {
        if imported {
            s.imported_source()
        } else {
            s.blank_source()
        }
        .map(str::to_string)
    });
    previous.is_none_or(|name| {
        window().confirm_with_message(&format!(
        "Replace “{name}” in this tab? Unsaved changes to it will be lost. Cancel to keep it."
    )).unwrap_or(false)
    })
}

pub(super) fn workspace(studio: State) -> impl IntoView {
    let params =
        UrlSearchParams::new_with_str(&window().location().search().unwrap_or_default()).ok();
    let linked = |key| params.as_ref().is_some_and(|p| p.has(key));
    let page = if ["element", "output", "grid", "zoom"]
        .into_iter()
        .any(linked)
    {
        Page::Advanced
    } else if linked("template") {
        Page::Fill
    } else {
        Page::Home
    };
    let desk = Desk {
        studio,
        status: RwSignal::new(None),
        page: RwSignal::new(page),
        back: RwSignal::new(page),
        advanced: RwSignal::new(
            storage()
                .and_then(|s| s.get_item(PREFERENCE).ok().flatten())
                .as_deref()
                == Some("on"),
        ),
        recent: RwSignal::new(Vec::new()),
        focus: RwSignal::new(
            studio.with_untracked(|s| fields(s).into_iter().next().unwrap_or_default()),
        ),
    };
    let active = Memo::new(move |_| {
        (desk.page.get() != Page::Home).then(|| studio.with(home::Draft::current))
    });
    Effect::new(move |_| {
        if let Some(draft) = active.get() {
            desk.recent.update(|recent| {
                recent.retain(|d| d != &draft);
                recent.insert(0, draft);
            });
        }
    });
    view! {
        <main class="studio everyday">
            {move || {
                let page=desk.page.get();
                view!{
                    {header(desk,page)}
                    <div role="status" class="message" data-testid="status">{move ||desk.status.get()}</div>
                    <div class="alerts">{move || (desk.page.get()!=Page::Home).then(||studio.with(|s|{
                        let record=if !s.editor.preview_record().is_empty() {
                            Some("Preview data is active. It affects the PDF, not the saved label.")
                        }else if !s.save_defaults {Some("Preview only. Edits won’t be saved in the label.")}else{None};
                        let warnings=s.editor.import_diagnostics().iter().filter(|d|d.severity!=Severity::Info)
                            .map(|d|d.message.clone()).collect::<Vec<_>>();
                        view! { {record} {warnings.into_iter().map(|w|view!{<p>{w}</p>}).collect_view()} }
                    }))}</div>
                    {match page {
                        Page::Home=>home::home(desk).into_any(),
                        Page::Fill=>fill(desk).into_any(),
                        Page::Edit=>edit(desk).into_any(),
                        Page::Advanced=>precision(desk).into_any(),
                        Page::Review=>review(desk).into_any(),
                    }}
                }
            }}
        </main>
    }
}

fn header(d: Desk, page: Page) -> impl IntoView {
    let s = d.studio;
    let layout = matches!(page, Page::Edit | Page::Advanced);
    let listing = RwSignal::new(false);
    view! {
        <header class="top">
            <button class="brand" aria-label="Home" title="Home" on:click=move |_|d.go(Page::Home)>
                <span class="brand-mark" aria-hidden="true">"V"</span><h1>"Vellum "<span>"Studio"</span></h1>
            </button>
            {(page==Page::Home).then(||view!{<span class="device">{icon("device")}"Working on this device"</span>})}
            {(page!=Page::Home).then(||view!{
                <button class="return" on:click=move |_|d.go(if page==Page::Review {d.back.get_untracked()}else{Page::Home})>
                    {icon("back")}{if page==Page::Review {"Back to editing"}else{"Home"}}
                </button>
            })}
            {layout.then(||view!{<strong class="doc">{move ||s.with(title)}</strong>})}
            <div class="commands" class:editing=layout>
                {(page==Page::Fill).then(||view!{<button on:click=move |_|d.layout()>{icon("edit")}"Edit layout"</button>})}
                {layout.then(||view!{
                    <button disabled=move ||s.with(|s|fields(s).is_empty()) on:click=move |_|d.go(Page::Fill)>"Quick Fill"</button>
                })}
                {(!matches!(page,Page::Home|Page::Review)).then(||view!{
                    <button aria-label="Undo" title="Undo" disabled=move ||s.with(|s|!s.editor.can_undo()) on:click=move |_|mutate(s,d.status,|s|s.history(false))>{icon("undo")}</button>
                    <button aria-label="Redo" title="Redo" disabled=move ||s.with(|s|!s.editor.can_redo()) on:click=move |_|mutate(s,d.status,|s|s.history(true))>{icon("redo")}</button>
                    <button class="use-list" disabled=move ||s.with(|s|s.editor.template().variables.is_empty())
                        on:click=move |_|listing.set(true)>"Use a list"</button>
                    <button class="save" on:click=move |_|d.save()>{icon("save")}"Save label"</button>
                    <button class="advanced-toggle" aria-pressed=(page==Page::Advanced).to_string() on:click=move |_|d.toggle()>{icon("tune")}"Advanced"</button>
                })}
                {layout.then(||view!{<button class="primary" on:click=move |_|d.go(Page::Review)>"Review"{icon("arrow")}</button>})}
            </div>
        </header>
        {move ||listing.get().then(||list::dialog(s,listing))}
    }
}

fn fill(d: Desk) -> impl IntoView {
    let s = d.studio;
    let keys = s.with_untracked(fields);
    let first = keys.first().cloned();
    if !keys.contains(&d.focus.get_untracked()) {
        d.focus.set(first.unwrap_or_default());
    }
    view! {
        <div class="split fill">
            <section class="form-pane">
                <div class="title-row"><span>{icon("box")}</span><div><small>"Quick Fill"</small><h2>{move ||s.with(title)}</h2></div></div>
                {super::sources::controls(s,d.status)}
                <div class="quick-fields">{keys.into_iter().map(|n|field(d,n)).collect_view()}</div>
                <button class="primary finish" disabled=move ||d.issue().is_some() on:click=move |_|d.go(Page::Review)>"Review"{icon("arrow")}</button>
            </section>
            {paper::preview(d,true)}
        </div>
    }
}

fn field(d: Desk, key: String) -> impl IntoView {
    let state = d.studio;
    let name = StoredValue::new(key.clone());
    let (label, kind) =
        state.with_untracked(|s| (caption(s, &key), s.editor.template().variables[&key].kind));
    let error = Memo::new(move |_| state.with(|s| name.with_value(|k| problem(s, k))));
    let value = Memo::new(move |_| state.with(|s| name.with_value(|k| s.variable_text(k))));
    let attr = format!("data-{key}");
    let note = format!("hint-{key}");
    let wide = !matches!(key.as_str(), "order" | "route" | "sku" | "lot");
    let focus = move || name.with_value(|k| d.focus.with(|f| f == k));
    let set = move |text: String| {
        d.focus.set(name.get_value());
        name.with_value(|k| {
            mutate(state, d.status, |s| {
                let result = s.set_variable(k, &text);
                if s.variable_error(k).is_some() {
                    Ok(())
                } else {
                    result
                }
            })
        });
    };
    let adjust_units = move |delta: i64| {
        if let Ok(n) = value.get_untracked().parse::<i64>() {
            set(n.saturating_add(delta).max(0).to_string());
        }
    };
    view! {
        <div class="quick-field" class:wide=wide class:linked=focus class:invalid=move ||error.with(Option::is_some)>
            <label for=attr.clone()>{label}</label>
            <div class="entry">
                {(key=="destination"||key=="sscc").then(||icon(if key=="sscc"{"barcode"}else{"pin"}))}
                <input id=attr autocomplete="off" spellcheck="false" aria-describedby=note.clone()
                    readonly=move ||state.with(|s|!s.btw_choices().is_empty())
                    placeholder=if key=="destination" {"Enter destination"}else{""}
                    inputmode=if kind==ValueType::Integer || key=="sscc" {"numeric"}else{"text"}
                    aria-invalid=move ||error.with(Option::is_some).to_string()
                    prop:value=move ||value.get()
                    on:focus=move |_|d.focus.set(name.get_value())
                    on:input=move |e|set(event_target_value(&e)) />
                {(key=="units" && kind==ValueType::Integer).then(||view! {
                    <button type="button" aria-label="Decrease units" disabled=move ||state.with(|s|!s.btw_choices().is_empty()) on:click=move |_|adjust_units(-1)>"−"</button>
                    <button type="button" aria-label="Increase units" disabled=move ||state.with(|s|!s.btw_choices().is_empty()) on:click=move |_|adjust_units(1)>"+"</button>
                })}
            </div>
            <small id=note role="status">{move ||error.get()}</small>
        </div>
    }
}

fn edit(d: Desk) -> impl IntoView {
    let s = d.studio;
    let selected = Memo::new(move |_| {
        s.with(|s| {
            (
                s.editor.selection().clone(),
                s.editor.has_locked_selection(),
            )
        })
    });
    let keyboard = move |e: KeyboardEvent| {
        if e.target()
            .is_some_and(|el| el.is_instance_of::<HtmlInputElement>())
        {
            return;
        }
        if (e.meta_key() || e.ctrl_key()) && matches!(e.key().as_str(), "z" | "Z" | "y") {
            e.prevent_default();
            mutate(s, d.status, |s| s.history(e.shift_key() || e.key() == "y"));
        } else if s.with_untracked(|s| s.selected().is_some()) {
            let (x, y) = match e.key().as_str() {
                "ArrowLeft" => (-1., 0.),
                "ArrowRight" => (1., 0.),
                "ArrowUp" => (0., -1.),
                "ArrowDown" => (0., 1.),
                _ => return,
            };
            e.prevent_default();
            mutate(s, d.status, |s| s.nudge(x, y));
        }
    };
    view! {
        <div class="layout" on:keydown=keyboard>
            <div class="tools">
                {[(InsertKind::Text,"text","Text"),(InsertKind::Barcode,"barcode","Barcode"),(InsertKind::Rectangle,"shape","Shape")].into_iter().map(|(kind,i,label)|view!{
                    <button on:click=move |_|{
                        mutate(s,d.status,|s|s.insert(kind));
                        focus_editor();
                    }>{icon(i)}{label}</button>
                }).collect_view()}
                <span>{move ||s.with(size)}</span>
            </div>
            <div class="split">
                <div class="edit-canvas" on:dblclick=move |_|focus_editor()>{canvas(s,d.status)}</div>
                <aside class="context">
                    <h2>"Label details"</h2>
                    <p>"Select an item on the label to edit it here."</p>
                    <label class="item-picker">"Label item"
                        <select on:change=move |e|{
                            let id=event_target_value(&e);
                            mutate(s,d.status,|s|Ok(s.editor.choose_layer((!id.is_empty()).then_some(id.as_str()),false)?));
                        }>
                            <option value="">"Choose an item"</option>
                            {move ||s.with(|s|{
                                let hidden=s.hidden_layers();
                                s.editor.template().elements.iter().filter(|el|!hidden.contains(&el.id)).enumerate().map(|(index,el)|{
                                    let label=s.editor.preview_value(&el.id).ok().flatten().filter(|v|!v.is_empty())
                                        .unwrap_or_else(||super::content_name(&el.content).into());
                                    view!{<option value=el.id.clone() selected=s.editor.selection().contains(&el.id)>{format!("{}. {}",index+1,label.chars().take(38).collect::<String>())}</option>}
                                }).collect_view()
                            })}
                        </select>
                    </label>
                    {move ||{
                        let (ids,locked)=selected.get();
                        if ids.is_empty() {
                            return view!{<p class="empty">"Add text, a barcode or a shape with the tools above."</p>}.into_any()
                        }
                        if locked {
                            return view!{<p>"This selection is locked. Use Advanced to unlock it."</p>}.into_any()
                        }
                        let (keys,props)=s.with_untracked(|s|{
                            let keys=fields(s).into_iter().filter(|n|s.editor.template().elements.iter().any(|e|ids.contains(&e.id)&&uses(e,n))).collect::<Vec<_>>();
                            (keys,s.properties())
                        });
                        view!{
                            <div class="quick-fields">{keys.into_iter().map(|n|field(d,n)).collect_view()}
                            {props.into_iter().filter_map(|(p,_)|{
                                let label=match p {
                                    Property::Text|Property::ShapedLiteral=>"Text".to_owned(),
                                    Property::RunText(i)=>format!("Text · Part {}",i+1),
                                    Property::BarcodeValue=>"Barcode value".to_owned(),
                                    _=>return None,
                                };
                                Some(view!{
                                    <label class="literal"><span>{label}</span>
                                        <input prop:value=move ||s.with(|s|s.properties().into_iter().find(|(k,_)|*k==p).map(|(_,v)|v).unwrap_or_default())
                                            on:input=move |e|mutate(s,d.status,|s|s.set_property(p,&event_target_value(&e)))/>
                                    </label>
                                })
                            }).collect_view()}
                            </div>
                            <div class="action-row">
                                <button on:click=move |_|mutate(s,d.status,|s|Ok(s.editor.duplicate_selection()?))>"Duplicate"</button>
                                <button on:click=move |_|mutate(s,d.status,|s|Ok(s.editor.delete_selection()?))>"Remove"</button>
                            </div>
                            <p>"Drag the blue handles to move or resize. For precise placement, use Advanced."</p>
                        }.into_any()
                    }}
                </aside>
            </div>
        </div>
    }
}

fn focus_editor() {
    request_animation_frame(move || {
        if let Ok(Some(el)) = document().query_selector(".context input")
            && let Ok(input) = el.dyn_into::<HtmlInputElement>()
        {
            let _ = input.focus();
            input.select();
        }
    });
}

fn review(d: Desk) -> impl IntoView {
    let s = d.studio;
    let issue = d.issue();
    let pdf = StoredValue::new(if let Some(problem) = issue {
        Err(problem)
    } else {
        s.with_untracked(|s| {
            s.render(OutputFormat::Pdf)
                .map(Artifact::from)
                .map_err(|e| e.to_string())
        })
    });
    let destination = s.with_untracked(|s| {
        s.editor
            .template()
            .variables
            .contains_key("destination")
            .then(|| s.variable_text("destination"))
    });
    view! {
        <div class="split review">
            {paper::preview(d,false)}
            <aside class="form-pane">
                <h2>"Review your label"</h2>
                <p>"Check the details before saving a file."</p>
                <dl>
                    {destination.map(|v|view!{<dt>"Destination"</dt><dd>{v}</dd>})}
                    <dt>"Label size"</dt><dd>{s.with_untracked(size)}</dd>
                    <dt>"Labels"</dt><dd>"1"</dd>
                </dl>
                <h3>"Keep editing later"</h3>
                <p>"Save the design and its default values for Vellum."</p>
                <button on:click=move |_|d.save()>{icon("save")}"Save label"</button>
                {pdf.with_value(|r|match r{
                    Err(e)=>view!{<p class="problem" role="alert">{e.clone()}</p>}.into_any(),
                    Ok(a)=>a.diagnostics.iter().filter(|d|d.severity!=Severity::Info)
                        .map(|d|view!{<p class="problem">{d.message.clone()}</p>}).collect_view().into_any()
                })}
                <p class="local">{icon("device")}"Files download to this device."</p>
                <button class="primary finish" disabled=pdf.with_value(Result::is_err)
                    on:click=move |_|pdf.with_value(|r|if let Ok(a)=r{notice(d.status,download(a,Output::Render(OutputFormat::Pdf)))})>
                    {icon("download")}"Save PDF"
                </button>
            </aside>
        </div>
    }
}

fn icon(name: &str) -> impl IntoView {
    let path = match name {
        "device" => "M3 4h18v13H3zM12 17v4M8 21h8",
        "arrow" => "M4 12h16m-7-7 7 7-7 7",
        "back" => "M20 12H4m7-7-7 7 7 7",
        "folder" => {
            "M3 19V5a2 2 0 0 1 2-2h5l3 3h6a2 2 0 0 1 2 2v2M3 19l3-9h16l-3 9a2 2 0 0 1-2 1H5a2 2 0 0 1-2-1"
        }
        "box" => "m12 2 9 5v10l-9 5-9-5V7zM3 7l9 5 9-5M12 12v10M7.5 4.5l9 5",
        "edit" => "m4 16 12-12q1-1 2 0l2 2q1 1 0 2L8 20l-5 1zM14 6l4 4",
        "tune" => {
            "M3 6h4m4 0h10M3 18h10m4 0h4M11 6a2 2 0 1 1-4 0 2 2 0 1 1 4 0M17 18a2 2 0 1 1-4 0 2 2 0 1 1 4 0"
        }
        "pin" => {
            "M19.5 10c0 5-7.5 12-7.5 12S4.5 15 4.5 10a7.5 7.5 0 1 1 15 0M15 10a3 3 0 1 1-6 0 3 3 0 1 1 6 0"
        }
        "barcode" => "M3 5v14M6 5v14M10 5v14m2-14v14M17 5v14M21 5v14",
        "text" => "M4 7V4h16v3M12 4v16M8 20h8",
        "shape" => "M3 3h12v7m-5 5H3V3m19 13a6 6 0 1 1-12 0 6 6 0 1 1 12 0",
        "undo" => "M9 5 3 11l6 6M4 11h10a6 6 0 0 1 6 6v2",
        "redo" => "m15 5 6 6-6 6m5-6H10a6 6 0 0 1-6 6v2",
        "save" => {
            "M3 5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM7 3v6h9V3M7 21v-8h10v8"
        }
        "download" => "M12 3v12m-5-5 5 5 5-5M4 15v4q0 2 2 2h12q2 0 2-2v-4",
        "eye" => "M2 12s3-7 10-7 10 7 10 7-3 7-10 7S2 12 2 12M15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0",
        _ => "M5 12h14M12 5v14",
    };
    view! {<svg class="tool-icon" aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d=path/></svg>}
}
