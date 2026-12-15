use std::sync::Arc;

use editor::{
    LayerAlignment, LayerOrder, SearchTarget,
    studio::{InsertKind, Output, Property, Sample, Studio, VARIABLE_TYPES, stock_length},
};
use formats::{Diagnostic, Severity};
use ir::{Dpi, Unit, ValueType};
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement, HtmlInputElement, KeyboardEvent};

use crate::{
    browser::{LocalFile, copy_text, download, from_url, mutate, notice, read_file, store_url},
    canvas::canvas,
};

type Status = RwSignal<Option<String>>;
type State = RwSignal<Studio>;

mod batch;
mod everyday;
mod presentation;
mod sheet;
mod sources;
mod stock;

pub fn app() -> impl IntoView {
    match from_url() {
        Ok(studio) => studio_view(RwSignal::new(studio)).into_any(),
        Err(error) => {
            view! { <main role="alert" class="startup-error">{error.to_string()}</main> }.into_any()
        }
    }
}

fn studio_view(studio: State) -> impl IntoView {
    everyday::workspace(studio)
}

fn precision(desk: everyday::Desk) -> impl IntoView {
    let studio = desk.studio;
    let status = desk.status;
    let drawer = RwSignal::new(false);
    let new_label = RwSignal::new(false);
    let sheet = RwSignal::new(false);
    let stock = RwSignal::new(false);
    let batch = RwSignal::new(false);
    let digest = Memo::new(move |_| {
        studio.with(|state| {
            state
                .revision()
                .map(|revision| revision.manifest().template_sha256().as_str().to_owned())
                .unwrap_or_default()
        })
    });
    let keyboard = move |event: KeyboardEvent| {
        if event.key() == "Escape"
            && (drawer.get_untracked()
                || new_label.get_untracked()
                || sheet.get_untracked()
                || stock.get_untracked()
                || batch.get_untracked())
        {
            drawer.set(false);
            new_label.set(false);
            sheet.set(false);
            stock.set(false);
            batch.set(false);
            return;
        }
        if event
            .target()
            .and_then(|node| node.dyn_into::<Element>().ok())
            .is_some_and(|el| {
                el.closest("input,textarea,select,[contenteditable]")
                    .ok()
                    .flatten()
                    .is_some()
            })
        {
            return;
        }
        let command = event.ctrl_key() || event.meta_key();
        if command && matches!(event.key().to_ascii_lowercase().as_str(), "z" | "y") {
            event.prevent_default();
            let redo = event.shift_key() || event.key().eq_ignore_ascii_case("y");
            mutate(studio, status, move |state| state.history(redo));
            return;
        }
        if command || !studio.with(|state| state.selected().is_some()) {
            return;
        }
        let step = if event.shift_key() { 5.0 } else { 1.0 };
        let (dx, dy) = match event.key().as_str() {
            "ArrowLeft" => (-step, 0.0),
            "ArrowRight" => (step, 0.0),
            "ArrowUp" => (0.0, -step),
            "ArrowDown" => (0.0, step),
            _ => return,
        };
        event.prevent_default();
        mutate(studio, status, |state| state.nudge(dx, dy));
    };
    view! {
        <div class="precision" on:keydown=keyboard>
            <div class="precision-tools">
                <div class="top-actions">
                    <button aria-expanded=move || drawer.get().to_string()
                        on:click=move |_| {
                            new_label.set(false);
                            sheet.set(false);
                            stock.set(false);
                            batch.set(false);
                            drawer.update(|open| *open = !*open);
                        }>"Import label"</button>
                    <button aria-expanded=move || stock.get().to_string()
                        on:click=move |_| {
                            drawer.set(false);
                            new_label.set(false);
                            sheet.set(false);
                            batch.set(false);
                            status.set(None);
                            stock.update(|open| *open = !*open);
                        }>"Label stock"</button>
                    <button aria-expanded=move || batch.get().to_string()
                        on:click=move |_| {
                            drawer.set(false);
                            new_label.set(false);
                            sheet.set(false);
                            stock.set(false);
                            status.set(None);
                            batch.update(|open| *open = !*open);
                        }>"Batch PDF"</button>
                    <button class="primary" aria-expanded=move || new_label.get().to_string()
                        on:click=move |_| {
                            drawer.set(false);
                            sheet.set(false);
                            stock.set(false);
                            batch.set(false);
                            status.set(None);
                            new_label.update(|open| *open = !*open);
                        }>"New label"</button>
                </div>
            </div>
            <div class="workspace">
                {catalog(studio, status)}
                {canvas(studio, status)}
                <aside class="right" aria-label="Inspector">
                    {inspector(studio, status)}
                    {outputs(studio, status, sheet)}
                </aside>
            </div>
            <footer class="statusbar">
                <span class="state-dot" aria-hidden="true"></span><strong>"Local draft"</strong>
                <span class="footer-source">{move || studio.with(|s| s.source.clone())}</span>
                <span class="footer-revision" title=move || digest.get()>
                    <span>"REVISION SHA-256"</span>
                    <code data-testid="revision-digest">{move || digest.get().chars().take(14).collect::<String>()}</code>
                </span>
            </footer>
            {import_drawer(studio, status, drawer)}
            <Show when=move || new_label.get()>
                {move || new_label_form(studio, status, new_label)}
            </Show>
            <Show when=move || sheet.get()>
                {move || sheet::dialog(studio, status, sheet)}
            </Show>
            <Show when=move || stock.get()>
                {move || stock::dialog(studio, status, stock)}
            </Show>
            <Show when=move || batch.get()>
                {move || batch::dialog(studio, status, batch)}
            </Show>
        </div>
    }
}

fn new_label_form(studio: State, status: Status, open: RwSignal<bool>) -> impl IntoView {
    let name = RwSignal::new("Untitled label".to_owned());
    let width = RwSignal::new("101.6".to_owned());
    let height = RwSignal::new("50.8".to_owned());
    let unit = RwSignal::new(Unit::Mm);
    let update_unit = move |event| {
        let old = unit.get_untracked();
        let new = if event_target_value(&event) == "in" {
            Unit::In
        } else {
            Unit::Mm
        };
        for dimension in [width, height] {
            if let Ok(length) = stock_length("Stock", &dimension.get_untracked(), old) {
                dimension.set(length.in_unit(new).to_string());
            }
        }
        unit.set(new);
    };
    view! {
        <div class="drawer-screen" on:click=move |_| open.set(false)></div>
        <form class="drawer" aria-label="New label" on:submit=move |event| {
            event.prevent_default();
            if !everyday::replace_allowed(studio, false) { return; }
            mutate(studio, status, |s| {
                s.create_blank(&name.get_untracked(), &width.get_untracked(),
                    &height.get_untracked(), unit.get_untracked())?;
                open.set(false);
                Ok(())
            });
        }>
            <div class="drawer-head"><div><span class="eyebrow">"DESIGN"</span><h2>"New blank label"</h2></div>
                <button type="button" on:click=move |_| open.set(false)>"Close"</button>
            </div>
            <label><span>"Label name"</span><input required prop:value=move || name.get()
                on:input=move |event| name.set(event_target_value(&event)) /></label>
            <label><span>"Units"</span><select on:change=update_unit>
                <option value="mm">"Millimetres (mm)"</option>
                <option value="in">"Inches (in)"</option>
            </select></label>
            <div class="property-grid">
                <label><span>"Width"</span><input required inputmode="decimal" prop:value=move || width.get()
                    on:input=move |event| width.set(event_target_value(&event)) /></label>
                <label><span>"Height"</span><input required inputmode="decimal" prop:value=move || height.get()
                    on:input=move |event| height.set(event_target_value(&event)) /></label>
            </div>
            <Show when=move || studio.with(|s| s.blank_source().is_some())>
                <p class="muted small">"This replaces the previous blank draft. Save that draft first to keep it."</p>
            </Show>
            <p class="import-error" role="status">{move || status.get()}</p>
            <button type="submit" class="primary">"Create label"</button>
        </form>
    }
}

fn catalog(studio: State, status: Status) -> impl IntoView {
    let query = RwSignal::new(String::new());
    let listing = Memo::new(move |_| {
        studio.with(|state| {
            let query = query.get();
            if query.trim().is_empty() {
                state
                    .editor
                    .template()
                    .elements
                    .iter()
                    .map(|el| {
                        (
                            SearchTarget::Element(el.id.clone()),
                            if el.name.is_empty() {
                                el.id.clone()
                            } else {
                                el.name.clone()
                            },
                            if el.show_when.is_some() {
                                format!("{} · Conditional", content_name(&el.content))
                            } else {
                                content_name(&el.content).to_owned()
                            },
                        )
                    })
                    .collect::<Vec<_>>()
            } else {
                let mut rows = Vec::new();
                for hit in state.editor.search(&query) {
                    let title = match &hit.target {
                        SearchTarget::Document => "Stock & template".to_owned(),
                        SearchTarget::Element(id) => id.clone(),
                        SearchTarget::Variable(name) => format!("Variable · {name}"),
                    };
                    rows.push((
                        hit.target,
                        title,
                        format!("{} · {}", hit.property, hit.text),
                    ));
                }
                rows
            }
        })
    });
    view! {
        <aside class="catalog" aria-label="Templates and layer search">
            <div class="panel-head"><span class="eyebrow">"LIBRARY"</span><h2>"Templates"</h2></div>
            <div class="samples">
                {Sample::ALL.into_iter().map(|sample| view! {
                    <button class="sample" data-template=sample.id()
                        aria-pressed=move || studio.with(|state| (state.sample == Some(sample)).to_string())
                        on:click=move |_| {
                            query.set(String::new());
                            mutate(studio, status, |s| s.open_sample(sample));
                        }>
                        <span class="sample-symbol" aria-hidden="true">{
                            match sample { Sample::Carton => "▥", Sample::Bin => "⊞", Sample::Pallet => "≣" }
                        }</span>
                        <span><strong>{sample.title()}</strong><small>{sample.descriptor()}</small></span>
                    </button>
                }).collect_view()}
                {move || studio.with(|s| s.imported_source().map(str::to_owned)).map(|source| view! {
                    <button class="sample" aria-pressed=move || studio.with(|s| s.is_imported().to_string())
                        on:click=move |_| {
                            query.set(String::new());
                            mutate(studio, status, |s| { s.open_imported(); Ok(()) });
                        }>
                        <span class="sample-symbol" aria-hidden="true">"↓"</span>
                        <span><strong>"Imported draft"</strong><small>{source}</small></span>
                    </button>
                })}
                {move || studio.with(|s| s.blank_source().map(str::to_owned)).map(|source| view! {
                    <button class="sample" aria-pressed=move || studio.with(|s| s.is_blank().to_string())
                        on:click=move |_| {
                            query.set(String::new());
                            mutate(studio, status, |s| { s.open_blank(); Ok(()) });
                        }>
                        <span class="sample-symbol" aria-hidden="true">"□"</span>
                        <span><strong>"Blank draft"</strong><small>{source}</small></span>
                    </button>
                })}
            </div>
            <div class="author-tools">
                <span class="eyebrow">"ADD LAYER"</span>
                <div class="action-row">
                    {InsertKind::ALL.into_iter().map(|kind| view! {
                        <button on:click=move |_| {
                            query.set(String::new());
                            mutate(studio, status, |s| s.insert(kind));
                        }>{kind.title()}</button>
                    }).collect_view()}
                </div>
            </div>
            <div class="panel-head layer-head">
                <span class="eyebrow">"DOCUMENT"</span>
                <h2>"Search layers"</h2>
                <input class="search" type="search" aria-label="Search elements, bindings and properties"
                    placeholder="Search elements, bindings…" prop:value=move || query.get()
                    on:input=move |event| query.set(event_target_value(&event)) />
            </div>
            <div class="layer-scroll" aria-label="Search results">
                <p class="result-count">{move || format!("{} {}", listing.with(Vec::len), if query.get().trim().is_empty() { "elements" } else { "matches" })}</p>
                {move || listing.get().into_iter().map(|(target,title,detail)| {
                    let press = target.clone();
                    let selected = target.clone();
                    view! {
                        <button class="layer" aria-pressed=move || match &selected {
                            SearchTarget::Element(id) => studio.with(|s| s.editor.selection().contains(id).to_string()),
                            _ => "false".into(),
                        }
                        on:click=move |event| match &press {
                            SearchTarget::Element(id) => mutate(studio, status, |s| {
                                Ok(s.editor.choose_layer(Some(id), event.shift_key())?)
                            }),
                            SearchTarget::Variable(name) => focus_dom(&format!("data-{name}")),
                            SearchTarget::Document => focus_dom("stock-caption"),
                        }>
                            <span class="layer-dot" aria-hidden="true">"◆"</span>
                            <span><strong>{title}</strong><small>{detail}</small></span>
                        </button>
                    }
                }).collect_view()}
            </div>
        </aside>
    }
}

fn content_name(content: &ir::Content) -> &'static str {
    use ir::Content::*;
    match content {
        Text { .. } => "Text",
        Field { .. } => "Bound text",
        ShapedText {
            value: ir::Expr::Literal(_),
            ..
        } => "OpenType text",
        ShapedText { .. } => "Bound OpenType text",
        RichText { .. } => "Rich text",
        RepeatRows { .. } => "Repeating rows",
        Barcode { .. } => "Barcode",
        Rectangle { .. } => "Rectangle",
        Line { .. } => "Line",
        Ellipse { .. } => "Ellipse",
        Raster { .. } => "Raster image",
        RgbRaster { .. } => "RGB raster image",
        Vector { .. } => "Vector graphic",
    }
}

fn focus_dom(id: &str) {
    if let Some(element) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(id))
        .and_then(|el| el.dyn_into::<HtmlElement>().ok())
    {
        let _ = element.focus();
    }
}

fn inspector(studio: State, status: Status) -> impl IntoView {
    let guide_position = RwSignal::new(String::new());
    let variables = Memo::new(move |_| {
        studio.with(|s| {
            s.editor
                .template()
                .variables
                .iter()
                .map(|(name, def)| (name.clone(), def.kind))
                .collect::<Vec<_>>()
        })
    });
    let props = Memo::new(move |_| {
        studio.with(|s| {
            let count = s.editor.selection().len();
            s.selected().map(|el| {
                let group = s.editor.selected_group();
                let title = match group {
                    Some(name) => format!("{name} · {count} layers"),
                    None if count > 1 => format!("{count} layers selected"),
                    None => el.id.clone(),
                };
                (
                    title,
                    count,
                    group.is_some(),
                    s.editor.has_locked_selection(),
                    s.properties(),
                )
            })
        })
    });
    view! {
        <section class="inspector">
            <div class="panel-head"><span class="eyebrow">"EDIT"</span><h2>"Inspector"</h2></div>
            <details open class="inspector-section">
                <summary>"Layer properties"</summary>
                {move || props.get().map_or_else(
                    || view! { <p class="muted small">"Select a layer to edit it. Shift-click to select several."</p> }.into_any(),
                    |(title, count, group, locked, fields)| view! {
                        <p class="selected-name">{title}</p>
                        <div class="property-grid">{fields.into_iter().map(|(key, value)| property(studio,status,key,value,locked)).collect_view()}</div>
                        {studio.with_untracked(Studio::can_embed_text_font).then(|| font_control(studio, status))}
                        {studio.with_untracked(Studio::style_slots).into_iter().map(|slot| view! {
                            <div class="action-row">
                                <span class="muted small">{slot.title()}</span>
                                <button on:click=move |_| mutate(studio, status, |s| s.copy_style(slot))>"Copy"</button>
                                <button disabled=move || studio.with(|s| locked || !s.has_copied_style())
                                    on:click=move |_| mutate(studio, status, |s| s.apply_style(slot))>"Apply"</button>
                            </div>
                        }).collect_view()}
                        <div class="action-row layer-actions">
                            <button on:click=move |_| mutate(studio, status, |s| Ok(s.editor.set_selection_locked(!locked)?))>
                                {if locked { "Unlock layers" } else { "Lock layers" }}
                            </button>
                            <button on:click=move |_| mutate(studio, status, |s| Ok(s.editor.duplicate_selection()?))>"Duplicate"</button>
                            <button disabled=locked on:click=move |_| mutate(studio, status, |s| Ok(s.editor.stack_selection(LayerOrder::Back)?))>"Send to back"</button>
                            <button disabled=locked on:click=move |_| mutate(studio, status, |s| Ok(s.editor.stack_selection(LayerOrder::Front)?))>"Bring to front"</button>
                            <button disabled=locked on:click=move |_| mutate(studio, status, |s| Ok(s.editor.turn_selection()?))>"Rotate 90°"</button>
                            {LayerAlignment::CONTROLS.into_iter().map(|(axis, mode, title)| view! {
                                <button disabled={count < 2 || locked}
                                    on:click=move |_| mutate(studio, status, |s| Ok(s.editor.align_layers(axis, mode)?))>{title}</button>
                            }).collect_view()}
                            <button disabled={count < 2 || group} on:click=move |_| mutate(studio, status, |s| Ok(s.editor.group_selection()?))>"Group"</button>
                            <button disabled=!group on:click=move |_| mutate(studio, status, |s| Ok(s.editor.ungroup_selection()?))>"Ungroup"</button>
                            <button disabled=locked on:click=move |_| mutate(studio, status, |s| Ok(s.editor.delete_selection()?))>"Remove layer"</button>
                        </div>
                    }.into_any(),
                )}
            </details>
            <details class="inspector-section">
                <summary>"Canvas guides"</summary>
                <label>"Position (mm) · not printed"
                    <input placeholder="12.5" inputmode="decimal" on:input=move |e| guide_position.set(event_target_value(&e)) />
                </label>
                <div>
                    <button on:click=move |_| mutate(studio, status, |s| s.add_guide(editor::Axis::X, &guide_position.get_untracked()))>"Add X"</button>
                    <button on:click=move |_| mutate(studio, status, |s| s.add_guide(editor::Axis::Y, &guide_position.get_untracked()))>"Add Y"</button>
                    <button on:click=move |_| mutate(studio, status, |s| {s.editor.clear_guides(); Ok(())})>"Clear guides"</button>
                </div>
                {move || studio.with(|s| s.editor.layout_guides().iter().map(|g| {
                    view! { <div>{format!("{:?} · {} mm", g.axis, g.coordinate.mm())}</div> }
                }).collect_view())}
            </details>
            <details open class="inspector-section">
                <summary>"Variable data" <span class="count">{move || variables.with(Vec::len)}</span></summary>
                <label class="check muted">
                    <input type="checkbox" prop:checked=move || studio.with(|s| s.save_defaults)
                        disabled=move ||studio.with(|s|!s.btw_choices().is_empty())
                        on:change=move |e| mutate(studio, status, |s| { s.save_defaults = event_target_checked(&e); Ok(()) }) />
                    "Save edits as draft defaults"
                </label>
                {sources::controls(studio, status)}
                <Show when=move ||studio.with(|s| !s.is_btw_form())>
                    {move ||preview_data_controls(studio, status)}
                </Show>
                <div class="data-grid">
                    <For each=move || variables.get() key=|(name,kind)| (name.clone(), *kind as u8)
                        children=move |(name,kind)| data_field(studio,status,name,kind) />
                </div>
                {add_field(studio, status)}
            </details>
            {presentation::panel(studio, status)}
        </section>
    }
}

fn property(
    studio: State,
    status: Status,
    key: Property,
    value: String,
    locked: bool,
) -> impl IntoView {
    if key == Property::MatrixGrid {
        return view! {
            <label class="wide">
                <span>{key.title()}</span>
                <input readonly=locked prop:value=value on:change=move |e| {
                    let input=event_target::<HtmlInputElement>(&e);
                    mutate(studio,status,|s|s.set_property(key,&input.value()));
                    if let Some((_,accepted))=studio.with_untracked(|s|s.properties().into_iter().find(|(k,_)|*k==key)) {
                        input.set_value(&accepted);
                    }
                }/>
            </label>
        }.into_any();
    }
    if matches!(key, Property::RepeatCondition | Property::RepeatColumns) {
        return view! {
            <label class="wide">
                <span>{key.title()}</span>
                <textarea readonly=locked rows=3 prop:value=value on:change=move |e| {
                    mutate(studio, status, |s| s.set_property(key, &event_target_value(&e)));
                }></textarea>
            </label>
        }
        .into_any();
    }
    if key == Property::ShowWhen {
        return view! {
            <label class="wide">
                <span>{key.title()}</span>
                <input readonly=locked prop:value=value list="visibility-fields" placeholder="Always"
                    on:change=move |e| mutate(studio, status, |s| s.set_property(key, &event_target_value(&e))) />
                <datalist id="visibility-fields">{move || studio.with(|s| s.editor.template().variables.iter()
                    .filter(|(_, variable)| variable.kind == ValueType::Boolean)
                    .map(|(name, _)| view! { <option value=name.clone()></option> }).collect_view())}</datalist>
            </label>
        }.into_any();
    }
    if key == Property::Binding {
        let names = Memo::new(move |_| {
            studio.with(|s| {
                s.editor
                    .template()
                    .variables
                    .iter()
                    .filter(|(_, variable)| variable.kind != ValueType::LookupTable)
                    .map(|(name, _)| name.clone())
                    .collect::<Vec<_>>()
            })
        });
        return view! {
            <label class="wide">
                <span>{key.title()}</span>
                <select disabled=move || locked || names.with(Vec::is_empty) on:change=move |e| {
                    mutate(studio, status, |s| s.set_property(key, &event_target_value(&e)));
                }>
                    <option value="" selected=value.is_empty() disabled>
                        {move || if names.with(Vec::is_empty) { "Add a variable first" } else { "Choose a variable" }}
                    </option>
                    {move || names.get().into_iter().map(|name| {
                        let selected = name == value;
                        let option = name.clone();
                        view! { <option value=option selected=selected>{name}</option> }
                    }).collect_view()}
                </select>
            </label>
        }.into_any();
    }
    view! {
        <label class:wide=matches!(key, Property::Name | Property::Text | Property::BarcodeValue | Property::Expression | Property::Emphasize | Property::RunText(_))>
            <span>{key.label()}</span>
            <input readonly=locked prop:value=value on:change=move |e| mutate(studio, status, |s| s.set_property(key, &event_target_value(&e))) />
        </label>
    }.into_any()
}

fn add_field(studio: State, status: Status) -> impl IntoView {
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new(ValueType::Text);
    view! {
        <form class="add-field" on:submit=move |event| {
            event.prevent_default();
            mutate(studio, status, |s| {
                s.add_variable(&name.get_untracked(), kind.get_untracked())?;
                name.set(String::new());
                Ok(())
            });
        }>
            <div class="property-grid">
                <label><span>"Field name"</span><input required placeholder="item_id" prop:value=move || name.get()
                    on:input=move |event| name.set(event_target_value(&event)) /></label>
                <label><span>"Field type"</span><select on:change=move |event| {
                    if let Ok(index) = event_target_value(&event).parse::<usize>()
                        && let Some(value) = VARIABLE_TYPES.get(index) {
                        kind.set(*value);
                    }
                }>
                    {VARIABLE_TYPES.into_iter().enumerate().map(|(index, kind)| view! {
                        <option value=index.to_string()>{editor::studio::variable_type_title(kind)}</option>
                    }).collect_view()}
                </select></label>
            </div>
            <button type="submit">"Add variable"</button>
        </form>
    }
}

fn font_control(studio: State, status: Status) -> impl IntoView {
    let selection = studio.with_untracked(|s| s.selected().cloned());
    let pending = RwSignal::new(None::<LocalFile>);
    let loading = RwSignal::new(false);
    let generation = RwSignal::new(0_u64);
    view! {
        <label>
            <span>"Rich text · font file"</span>
            <input type="file" accept=".ttf,.otf" on:change=move |event| {
                let input = event_target::<HtmlInputElement>(&event);
                read_file(input.files().and_then(|files| files.get(0)), pending, generation, loading, status);
            }/>
        </label>
        <button disabled=move || loading.get() || pending.with(Option::is_none) on:click=move |_| {
            if let Some(file) = pending.get_untracked() {
                mutate(studio, status, |s| {
                    if !s.can_embed_text_font() || s.selected() != selection.as_ref() {
                        return Err(editor::studio::StudioError::NoSelection);
                    }
                    s.embed_text_font(&file.name, file.bytes)
                });
            }
        }>"Embed font"</button>
    }
}

fn preview_data_controls(studio: State, status: Status) -> impl IntoView {
    let pending = RwSignal::new(None::<LocalFile>);
    let generation = RwSignal::new(0_u64);
    let loading = RwSignal::new(false);
    view! {
        <label>
            <span>"Preview record (typed JSON)"</span>
            <input aria-label="Preview record (typed JSON)" type="file" accept=".json,application/json"
                on:change=move |event| {
                    let input = event_target::<HtmlInputElement>(&event);
                    read_file(input.files().and_then(|files| files.get(0)), pending, generation, loading, status);
                } />
        </label>
        <div class="action-row">
            <button disabled=move || loading.get() || pending.with(Option::is_none) on:click=move |_| {
                pending.with_untracked(|value| {
                    if let Some(file) = value {
                        mutate(studio, status, |s| s.load_preview_data(&file.bytes));
                    }
                });
            }>"Load preview data"</button>
            <button disabled=move || studio.with(|s| s.editor.preview_record().is_empty())
                on:click=move |_| mutate(studio, status, |s| s.load_preview_data(b"{}"))>
                "Clear preview data"
            </button>
        </div>
    }
}

fn data_field(studio: State, status: Status, name: String, kind: ValueType) -> impl IntoView {
    if kind == ValueType::LookupTable {
        let field = name.clone();
        return view! {
            <div class="muted small">
                <span>{name} " · Lookup table · "</span>
                {move || studio.with(|s| {
                    let rows = s.variable_text(&field);
                    if rows.is_empty() { "Load a preview record".into() } else { format!("{rows} · Preview only") }
                })}
            </div>
        }.into_any();
    }
    let read = name.clone();
    let edit = name.clone();
    let check = name.clone();
    let error = Memo::new(move |_| studio.with(|s| s.variable_error(&check).map(str::to_owned)));
    let id = format!("data-{name}");
    view! {
        <label>
            <span>{name}<small>{format!("{kind:?}")}</small></span>
            <input autocomplete="off" spellcheck="false" id=id
                readonly=move ||studio.with(|s|!s.btw_choices().is_empty())
                aria-invalid=move || error.with(Option::is_some).to_string()
                title=move || error.get()
                prop:value=move || studio.with(|s| s.variable_text(&read))
                on:input=move |e| mutate(studio, status, |s| s.set_variable(&edit, &event_target_value(&e))) />
        </label>
    }.into_any()
}

fn outputs(studio: State, status: Status, sheet: RwSignal<bool>) -> impl IntoView {
    let artifact = Memo::new(move |_| {
        studio.with(|s| {
            s.artifact()
                .map(Arc::new)
                .map_err(|error| error.to_string())
        })
    });
    let format = move || studio.with(|s| s.output);
    let select = move |event| {
        if let Some(format) = Output::find(&event_target_value(&event)) {
            mutate(studio, status, |s| {
                s.output = format;
                Ok(())
            });
        }
    };
    let save = move |_| {
        if let Ok(artifact) = artifact.get_untracked() {
            notice(status, download(&artifact, format()));
        }
    };
    let copy = move |_| {
        if let Ok(artifact) = artifact.get_untracked()
            && let Some(text) = artifact.text(format())
        {
            copy_text(text.to_owned(), status);
        }
    };
    view! {
        <section class="outputs" aria-label="Output inspector">
            <div class="panel-head output-heading"><span class="eyebrow">"DELIVER"</span><h2>"Output"</h2></div>
            <label><span>"Output format"</span>
                <select aria-label="Output format" prop:value=move || format().id() on:change=select>
                    {Output::ALL.into_iter().map(|o| view! { <option value=o.id()>{o.title()}</option> }).collect_view()}
                </select>
            </label>
            <div class="output-code">
                <p class="output-info" data-testid="output-info">{move || artifact.with(|a| a.as_ref().map_or_else(
                    |_| "INVALID DRAFT".to_owned(),
                    |a| format!("{} BYTES  ·  {}", a.bytes.len(), &a.sha256.as_str()[..12]),
                ))}</p>
                <pre data-testid="output-text" tabindex="0">{move || artifact.with(|result| match result {
                    Ok(bytes) => bytes.text(format()).map_or_else(
                        || format!("{} binary payload\nDownload to inspect the exact bytes.", format().title()),
                        |text| text.chars().take(20_000).collect(),
                    ),
                    Err(error) => error.clone(),
                })}</pre>
            </div>
            {move || artifact.with(|artifact| artifact.as_ref().ok().filter(|a| !a.diagnostics.is_empty()).map(|a| {
                let diagnostics = a.diagnostics.clone();
                view! { <details class="output-notes"><summary>{format!("{} render diagnostics", diagnostics.len())}</summary>{diagnostic_list(diagnostics)}</details> }
            }))}
            <div class="action-row">
                <button class="primary" disabled=move || artifact.with(Result::is_err) on:click=save>"Download"</button>
                <button disabled=move || artifact.with(|a| a.as_ref().ok().and_then(|a| a.text(format())).is_none()) on:click=copy>"Copy text"</button>
                <button aria-expanded=move || sheet.get().to_string() on:click=move |_| {
                    status.set(None);
                    sheet.set(true);
                }>"Sheet PDF"</button>
            </div>
        </section>
    }
}

fn import_drawer(studio: State, status: Status, open: RwSignal<bool>) -> impl IntoView {
    view! {
        <Show when=move || open.get()>
            {move || import_form(studio, status, open)}
        </Show>
    }
}

const BTW_OPENED: &str =
    "Review the imported layout. Save label downloads an editable .vpack copy.";

#[derive(Clone, Copy)]
struct ImportFile {
    file: RwSignal<Option<LocalFile>>,
    generation: RwSignal<u64>,
    loading: RwSignal<bool>,
    selected: RwSignal<bool>,
    error: Status,
}

impl ImportFile {
    fn new() -> Self {
        Self {
            file: RwSignal::new(None),
            generation: RwSignal::new(0),
            loading: RwSignal::new(false),
            selected: RwSignal::new(false),
            error: RwSignal::new(None),
        }
    }

    fn blocked(self) -> bool {
        self.loading.get() || self.selected.get() && self.file.with(Option::is_none)
    }

    fn clear(self) {
        self.selected.set(false);
        self.error.set(None);
        read_file(None, self.file, self.generation, self.loading, self.error);
    }

    fn open_btw(
        self,
        studio: &mut Studio,
        label: &LocalFile,
    ) -> Result<(), editor::studio::StudioError> {
        self.file
            .with_untracked(|mapping| label.open(studio, mapping.as_ref()))
    }

    fn control(
        self,
        label: &'static str,
        accept: &'static str,
        clear: &'static str,
    ) -> impl IntoView {
        let node = NodeRef::<leptos::html::Input>::new();
        view! {
            <label><span>{label}</span>
                <input type="file" node_ref=node accept=accept on:change=move |event| {
                    let input = event_target::<HtmlInputElement>(&event);
                    let file = input.files().and_then(|files| files.get(0));
                    self.selected.set(file.is_some());
                    self.error.set(None);
                    read_file(file, self.file, self.generation, self.loading, self.error);
                } />
            </label>
            <Show when=move || self.selected.get()>
                <button type="button" on:click=move |_| {
                    if let Some(input) = node.get() {
                        input.set_value("");
                    }
                    self.clear();
                }>{clear}</button>
            </Show>
            <Show when=move || self.error.with(Option::is_some)>
                <p class="import-error" role="status">{move || self.error.get()}</p>
            </Show>
        }
    }
}

fn import_form(studio: State, status: Status, open: RwSignal<bool>) -> impl IntoView {
    let pending = RwSignal::new(None::<LocalFile>);
    let pending_id = RwSignal::new(0_u64);
    let fallback = RwSignal::new(None::<LocalFile>);
    let fallback_id = RwSignal::new(0_u64);
    let mapping = ImportFile::new();
    let png = ImportFile::new();
    let png_reference = RwSignal::new(String::new());
    let pending_loading = RwSignal::new(false);
    let fallback_loading = RwSignal::new(false);
    let tokens = RwSignal::new(String::new());
    let btw = move || pending.with(|file| file.as_ref().is_some_and(LocalFile::is_btw));
    let submit = move |_| {
        if !everyday::replace_allowed(studio, true) {
            return;
        }
        pending.with_untracked(|file| {
            if let Some(file) = file {
                if file.is_btw() {
                    match studio.try_update(|s| mapping.open_btw(s, file)) {
                        Some(Ok(())) => {
                            studio.with_untracked(store_url);
                            status.set(Some(BTW_OPENED.into()));
                            open.set(false);
                        }
                        Some(Err(error)) => {
                            status.set(Some(format!("Could not open .btw. {error}")))
                        }
                        None => (),
                    }
                    return;
                }
                let fallback =
                    fallback.with_untracked(|file| file.as_ref().map(|f| f.bytes.clone()));
                let reference = png_reference.get_untracked();
                mapping.file.with_untracked(|mapping| {
                    png.file.with_untracked(|png| {
                        mutate(studio, status, |s| {
                            s.import_with_mappings(
                                &file.name,
                                &file.bytes,
                                &tokens.get_untracked(),
                                fallback,
                                mapping.as_ref().map(|file| file.bytes.as_slice()),
                                png.as_ref()
                                    .map(|file| (reference.as_str(), file.bytes.as_slice())),
                            )
                        });
                    });
                });
            }
        });
    };
    view! {
            <div class="drawer-screen" on:click=move |_| open.set(false)></div>
            <aside class="drawer" aria-label="Import label" data-testid="import-drawer">
                <div class="drawer-head"><div><span class="eyebrow">"INGEST"</span><h2>"Import a label"</h2></div>
                    <button aria-label="Close import" on:click=move |_| open.set(false)>"Close"</button>
                </div>
                <p class="muted">"Open .btw files directly, or import printer captures, artwork and other label layouts. Files stay in this browser."</p>
                <label><span>"Label file"</span><input aria-label="Label file" type="file"
                    accept=".vellum,.vpack,.zpl,.epl,.epl2,.tspl,.tspl2,.cpcl,.svg,.pdf,.dymo,.label,.lbx,.glabels,.nlbl,.prn,.btw"
                    on:change=move |event| {
                        let input = event_target::<HtmlInputElement>(&event);
                        status.set(None);
                        read_file(input.files().and_then(|files| files.get(0)), pending, pending_id, pending_loading, status);
                    } /></label>
                <div class="import-options" hidden=btw>
                <div class="property-grid">
                    <label><span>"Source / output DPI"</span><input type="number" min="1" max="4800"
                        prop:value=move || studio.with(|s| s.dpi.get().to_string())
                        on:change=move |e| change_dpi(studio,status,&event_target_value(&e)) /></label>
                </div>
                <label><span>"Capture token map"</span>
                    <textarea rows="3" placeholder="{{SSCC}}=sscc\n%SKU%=sku" prop:value=move || tokens.get()
                        on:input=move |e| tokens.set(event_target_value(&e))></textarea>
                </label>
                <label><span>".nlbl fallback · optional ZPL / PRN"</span>
                    <input type="file" accept=".zpl,.prn" on:change=move |event| {
                        let input = event_target::<HtmlInputElement>(&event);
                        read_file(input.files().and_then(|files| files.get(0)), fallback, fallback_id, fallback_loading, status);
                    } />
                </label>
                </div>
                <Show when=btw>
                    <p class="muted small">"Use a JSON mapping for fields and fonts if needed. Save label creates a separate .vpack copy."</p>
                </Show>
                {mapping.control("Import mapping · optional JSON", ".json,application/json", "Clear mapping")}
                <div class="import-options" hidden=btw>
                <label><span>"Linked SVG image reference"</span>
                    <input type="text" placeholder="Exact reference from the diagnostic"
                        on:input=move |event| png_reference.set(event_target_value(&event)) />
                </label>
                {png.control("Replacement PNG · optional local file", ".png,image/png", "Clear PNG")}
                </div>
                <button class="primary" disabled=move || pending.with(Option::is_none) || pending_loading.get()
                    || mapping.blocked() || (!btw() && (fallback_loading.get() || png.blocked()))
                    on:click=submit>{move || if studio.with(|s| s.imported_source().is_some()) {
                        "Replace imported draft"
                     } else { "Import into draft" }}</button>
                 <button hidden=btw disabled=move || pending_loading.get() || pending.with(|file| {
                         !file.as_ref().is_some_and(|file| {
                             std::path::Path::new(&file.name).extension().and_then(|ext| ext.to_str())
                                 .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
                         })
                     })
                     on:click=move |_| {
                         let result = pending.with_untracked(|file| file.as_ref().and_then(|file| {
                             studio.try_update(|s| s.insert_artwork(&file.name, &file.bytes))
                         }));
                         match result {
                             Some(Ok(diagnostics)) => {
                                 open.set(false);
                                 status.set(Some(diagnostics.first().map_or_else(
                                     || "Inserted editable artwork.".into(),
                                     |issue| format!("Inserted artwork · {} · {}", issue.location, issue.message),
                                 )));
                             }
                             Some(Err(error)) => status.set(Some(error.to_string())),
                             None => (),
                         }
                     }>"Insert SVG artwork into current label"</button>
                <div class="import-results">
                    <h3>"Import diagnostics"</h3>
                    <p class="import-error" role="status" data-testid="import-message">{move || status.get()}</p>
                    <Show when=move || !btw()>
                        {move || diagnostic_list(studio.with(|s| s.editor.import_diagnostics().to_vec()))}
                    </Show>
                </div>
            </aside>
    }
}

fn change_dpi(studio: State, status: Status, raw: &str) {
    let dpi = raw.parse::<u16>().ok().and_then(|n| Dpi::try_from(n).ok());
    if let Some(dpi) = dpi {
        mutate(studio, status, |s| {
            s.dpi = dpi;
            Ok(())
        });
    } else {
        status.set(Some("DPI must be a whole number from 1 to 4800.".into()));
    }
}

fn diagnostic_list(items: Vec<Diagnostic>) -> impl IntoView {
    if items.is_empty() {
        return view! { <p class="muted small">"No diagnostics."</p> }.into_any();
    }
    view! {
        <ul class="diagnostics">
            {items.into_iter().map(|item| {
                let name = match item.severity { Severity::Warning => "Warning", Severity::Unsupported => "Unsupported", Severity::Info => "Info" };
                view! { <li><strong>{name}</strong><code>{item.location}</code><span>{item.message}</span></li> }
            }).collect_view()}
        </ul>
    }.into_any()
}
