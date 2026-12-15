use std::collections::BTreeSet;

mod numbering;
use numbering::Job;

use super::*;
use crate::{
    authoring::list::{List, source_row, value_text},
    browser::download_as,
};

fn focus(id: String) {
    request_animation_frame(move || {
        if let Some(el) = document().get_element_by_id(&id)
            && let Ok(el) = el.dyn_into::<HtmlElement>()
        {
            let _ = el.focus();
        }
    });
}

pub(super) fn dialog(original: State, open: RwSignal<bool>) -> impl IntoView {
    let pending = RwSignal::new(None::<crate::browser::LocalFile>);
    let generation = RwSignal::new(0);
    let loading = RwSignal::new(false);
    let error = RwSignal::new(None);
    // The chooser's reactive owner goes away as soon as the file opens.
    let working = RwSignal::new(None::<ArcRwSignal<List>>);
    let dirty = RwSignal::new(false);
    let job = Job::new(original, working, dirty);
    let modal = NodeRef::<leptos::html::Dialog>::new();
    let close = move || {
        if dirty.get_untracked()
            && !window()
                .confirm_with_message(if job.is_some_and(|j|j.editing.get_untracked()) {
                    "Discard this numbered job? Your label won’t change."
                } else {
                    "Discard the matches and corrections in this working copy? Your label and list file won’t change."
                })
                .unwrap_or(false)
        {
            return;
        }
        if let Some(el) = modal.get_untracked() {
            el.close();
        }
        open.set(false);
    };
    request_animation_frame(move || {
        if let Some(el) = modal.get_untracked() {
            let _ = el.show_modal();
        }
    });
    view! {
        <dialog node_ref=modal class="list-dialog" class:loaded=move ||working.with(Option::is_some)
            aria-labelledby="list-title" on:cancel=move |e:web_sys::Event|{e.prevent_default();close();}>
            <div class="drawer-head">
                <h2 id="list-title">"Use a list"</h2>
                <button on:click=move |_|close()>{move ||if working.with(Option::is_some) {"Back to label"}else{"Cancel"}}</button>
            </div>
            <p class="disclosure">{move ||if job.is_some_and(|j|j.editing.get()) {"Numbering stays in this tab. Your label and manual values won’t change."} else {"Work on a copy in this tab. Corrections change the PDF, not your label or original list."}}</p>
            {move ||working.with(Option::is_some).then(||{
                let file=if job.is_some_and(|j|j.editing.get_untracked()) {"Numbered labels".to_string()}else{pending.with_untracked(|file|file.as_ref().map(|file|file.name.clone()).unwrap_or_default())};
                view!{<p class="list-source">{format!("{} · {file}",original.with_untracked(title))}</p>}
            })}
            {move ||match working.get() {
                Some(list)=>workspace(list.into(),dirty,job.filter(|j|j.editing.get_untracked())).into_any(),
                None if job.is_some_and(|j|j.editing.get())=>job.unwrap().panel().into_any(),
                None=>view!{
                    {job.map(|j|view!{
                        <button disabled=move ||loading.get() on:click=move |_|{
                            pending.set(None);
                            error.set(None);
                            j.editing.set(true);
                        }>"Number labels for this job…"</button>
                    })}
                    <label>"Choose a CSV, TSV, XLSX, JSON or XML file"
                        <input type="file" aria-label="List file" aria-describedby="list-formats"
                            accept=".csv,.tsv,.xlsx,.json,.xml" on:change=move |e|{
                            let input=event_target::<HtmlInputElement>(&e);
                            let file=input.files().and_then(|f|f.get(0));
                            error.set(None);
                            if file.as_ref().is_some_and(|f|f.size()>4_194_304.) {
                                read_file(None,pending,generation,loading,error);
                                error.set(Some("Choose a list up to 4 MiB.".into()));
                            } else {
                                read_file(file,pending,generation,loading,error);
                            }
                        }/>
                    </label>
                    <p id="list-formats" class="disclosure">"Start CSV, TSV and XLSX files with column names. Use one XLSX sheet without formulas. JSON arrays and flat XML records also work. Keep IDs and dates as text."</p>
                    <p role="alert" class="problem">{move ||error.get()}</p>
                    <button class="primary finish" disabled=move ||loading.get()||pending.with(Option::is_none)
                        on:click=move |_|pending.with_untracked(|file|{
                            if let Some(file)=file {
                                match original.with_untracked(|s|List::open(s,&file.name,&file.bytes)) {
                                    Ok(list)=>{
                                        working.set(Some(ArcRwSignal::new(list)));
                                        focus("list-row".into());
                                    }
                                    Err(e)=>error.set(Some(e)),
                                }
                            }
                        })>"Match columns"</button>
                }.into_any(),
            }}
        </dialog>
    }
}

type Review = (Vec<usize>, Artifact);

#[derive(Clone, Copy)]
struct Work {
    list: RwSignal<List>,
    active: RwSignal<String>,
    dirty: RwSignal<bool>,
    message: Status,
    all: RwSignal<bool>,
    selected: RwSignal<BTreeSet<usize>>,
    review: RwSignal<Option<Review>>,
}

impl Work {
    fn show(self, row: usize) {
        self.message.set(None);
        self.list.update(|l| l.show(row));
        self.active.set(
            self.list
                .with_untracked(|l| l.first_error().cloned().unwrap_or_default()),
        );
    }

    fn go_to(self, key: String) {
        let control = if self.list.with_untracked(|l| l.mapped(&key)) {
            "cell"
        } else {
            "match"
        };
        focus(format!("list-{control}-{key}"));
        self.active.set(key);
    }

    fn check(self) {
        let rows = if self.all.get_untracked() {
            (1..=self.list.with_untracked(|l| l.records.row_count())).collect::<Vec<_>>()
        } else {
            self.selected
                .with_untracked(|set| set.iter().copied().collect())
        };
        if let Some(result) = self.list.try_update(|l| l.review(&rows)) {
            match result {
                Ok(pdf) => {
                    self.show(rows[0]);
                    self.review.set(Some((rows, pdf)));
                    focus("list-review".into());
                }
                Err(e) => {
                    self.message.set(Some(e));
                    if let Some(key) = self.list.with_untracked(|l| l.first_error().cloned()) {
                        self.go_to(key);
                    } else {
                        focus("list-message".into());
                    }
                }
            }
        }
    }
}

fn work(list: RwSignal<List>, dirty: RwSignal<bool>) -> Work {
    Work {
        list,
        dirty,
        active: RwSignal::new(
            list.with_untracked(|l| l.first_error().cloned().unwrap_or_default()),
        ),
        message: RwSignal::new(None),
        all: RwSignal::new(true),
        selected: RwSignal::new(BTreeSet::new()),
        review: RwSignal::new(None),
    }
}

pub(in crate::app) fn match_sources(list: RwSignal<List>, selector: &str) -> impl IntoView + use<> {
    let w = work(list, RwSignal::new(false));
    let keys = list.with_untracked(|l| l.keys.clone());
    view! {
        <div class="quick-fields">
            {keys.into_iter().filter(|key|key!=selector).map(|key|field(w,key)).collect_view()}
        </div>
    }
}

fn workspace(list: RwSignal<List>, dirty: RwSignal<bool>, job: Option<Job>) -> impl IntoView {
    let mut w = work(list, dirty);
    if let Some(job) = job {
        w.review = job.review;
    }
    let total = list.with_untracked(|l| l.records.row_count());
    let row = Memo::new(move |_| list.with(|l| l.row));
    let step = move |forward: bool| {
        let current = row.get_untracked();
        let next = w.review.with_untracked(|review| match review {
            Some((rows, _)) => {
                let i = rows.binary_search(&current).ok()?;
                rows.get(if forward { i + 1 } else { i.checked_sub(1)? })
                    .copied()
            }
            None => Some(if forward { current + 1 } else { current - 1 })
                .filter(|r| (1..=total).contains(r)),
        });
        if let Some(next) = next {
            w.show(next);
        }
    };
    view! {
        <div class="split list-work">
            <section class="form-pane">
                <nav aria-label="List rows">
                    <button aria-label="Previous row" disabled=move ||row.get()==w.review.with(|r|r.as_ref().map_or(1,|(rows,_)|rows[0]))
                        on:click=move |_|step(false)>{icon("back")}</button>
                    {move ||w.review.with(|r|{
                        let rows=r.as_ref().map_or_else(||(1..=total).collect::<Vec<_>>(),|(rows,_)|rows.clone());
                        view!{
                            <select id="list-row" aria-label="Preview row" prop:value=move ||row.get().to_string()
                                on:change=move |e|{if let Ok(n)=event_target_value(&e).parse(){w.show(n)}}>
                                {rows.into_iter().map(|n|view!{<option value=n.to_string() selected=move ||row.get()==n>{format!("Row {n} of {total}")}</option>}).collect_view()}
                            </select>
                        }
                    })}
                    <button aria-label="Next row" disabled=move ||row.get()==w.review.with(|r|r.as_ref().map_or(total,|(rows,_)|rows[rows.len()-1]))
                        on:click=move |_|step(true)>{icon("arrow")}</button>
                </nav>
                <p id="list-message" tabindex="-1" class="problem" role="alert">{move ||w.message.get()}</p>
                {move ||w.review.with(|review|match review {
                    None=>corrections(w,row,total).into_any(),
                    Some((rows,pdf))=>review_panel(w,rows,pdf,total,job).into_any(),
                })}
            </section>
            {proof(w,row)}
        </div>
    }
}

fn corrections(w: Work, row: Memo<usize>, total: usize) -> impl IntoView {
    let keys = w.list.with_untracked(|l| l.keys.clone());
    let count = move || {
        if w.all.get() {
            total
        } else {
            w.selected.with(BTreeSet::len)
        }
    };
    view! {
        <div class="scope">
            <button aria-pressed=move ||w.all.get().to_string() on:click=move |_|w.all.set(true)>"All rows"</button>
            <button aria-pressed=move ||(!w.all.get()).to_string() on:click=move |_|w.all.set(false)>"Selected rows"</button>
        </div>
        {move ||(!w.all.get()).then(||view!{
            <label class="include">
                <input type="checkbox" prop:checked=move ||w.selected.with(|set|set.contains(&row.get()))
                    on:change=move |e|w.selected.update(|set|{
                        let n=row.get_untracked();
                        if event_target_checked(&e){set.insert(n);}else{set.remove(&n);}
                    })/>
                {move ||format!("Include row {} · {} selected",row.get(),count())}
            </label>
        })}
        <h3>"Match columns and check values"</h3>
        <p>"Columns apply to all rows. Edit a value to correct just this row."</p>
        {keys.into_iter().map(|key|field(w,key)).collect_view()}
        <button id="check-list" class="primary finish" disabled=move ||count()==0 on:click=move |_|w.check()>
            {move ||format!("Review · {} of {total}",count())}{icon("arrow")}
        </button>
    }
}

fn field(w: Work, key: String) -> impl IntoView {
    let list = w.list;
    let name = StoredValue::new(key.clone());
    let (label, columns, lookup, default) = list.with_untracked(|l| {
        let variable = &l.studio.editor.template().variables[&key];
        (
            caption(&l.studio, &key),
            l.records.columns().map(str::to_owned).collect::<Vec<_>>(),
            variable.kind == ValueType::LookupTable,
            variable.default.as_ref().map(value_text),
        )
    });
    let mapped = Memo::new(move |_| list.with(|l| name.with_value(|k| l.mapped(k))));
    let value =
        Memo::new(move |_| list.with(|l| name.with_value(|k| l.value(l.records.column(k)))));
    let error = Memo::new(move |_| list.with(|l| name.with_value(|k| l.errors.get(k).cloned())));
    let select = move || w.active.set(name.get_value());
    let hint = format!("list-hint-{key}");
    view! {
        <div class="quick-field" class:invalid=move ||error.with(Option::is_some)>
            <label for=format!("list-match-{key}")>{label.clone()}</label>
            <select id=format!("list-match-{key}") aria-label=format!("Column for {label}")
                on:focus=move |_|select()
                on:change=move |e|{
                    let column=event_target_value(&e);
                    w.dirty.set(true);
                    w.message.set(None);
                    list.update(|l|name.with_value(|k|l.choose(k,(!column.is_empty()).then_some(column.as_str()))));
                }>
                <option disabled=true selected=move ||list.with(|l|name.with_value(|k|l.needs_match(k)))>"Choose a column"</option>
                {default.map(|example|view!{
                    <option value="" disabled=move ||mapped.get()
                        selected=move ||list.with(|l|name.with_value(|k|!l.mapped(k)&&!l.needs_match(k)))>
                        {format!("Keep label value · {example:.36}")}
                    </option>
                })}
                {columns.into_iter().map(|column|{
                    let c=StoredValue::new(column.clone());
                    view!{
                        <option value=column selected=move ||list.with(|l|name.with_value(|k|c.with_value(|c|l.records.column(k)==c.as_str())))>
                            {move ||list.with(|l|c.with_value(|c|{
                                let value=l.value(c);
                                let example=if value.trim().is_empty(){"Missing".into()}else{value.chars().take(36).collect::<String>()};
                                format!("{c} · {example}")
                            }))}
                        </option>
                    }
                }).collect_view()}
            </select>
            {move ||mapped.get().then(||view!{
                <div class="entry">
                    <input id=format!("list-cell-{}",name.get_value()) aria-label=label.clone()
                        aria-describedby=hint.clone() aria-invalid=move ||error.with(Option::is_some).to_string()
                        autocomplete="off" readonly=lookup prop:value=move ||value.get()
                        on:focus=move |_|select()
                        on:input=move |e|{
                            w.dirty.set(true);
                            w.message.set(None);
                            list.update(|l|name.with_value(|k|l.correct(k,&event_target_value(&e))));
                        }/>
                </div>
            })}
            <small id=format!("list-hint-{key}")>{move ||error.get()}</small>
        </div>
    }
}

fn review_panel(
    w: Work,
    rows: &[usize],
    pdf: &Artifact,
    total: usize,
    job: Option<Job>,
) -> impl IntoView {
    let scope = if rows.len() == total {
        "All rows".into()
    } else {
        format!(
            "Rows {}",
            rows.iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let warnings = pdf
        .diagnostics
        .iter()
        .filter(|d| d.severity != Severity::Info)
        .map(|d| {
            let location = source_row(&d.location, rows)
                .map_or_else(|| d.location.clone(), |n| format!("Row {n}"));
            view! {<p class="problem">{format!("{location} · {}",d.message)}</p>}
        })
        .collect_view();
    view! {
        <h2 id="list-review" tabindex="-1">"Review your PDF"</h2>
        <strong>{format!("Labels: {} of {total}",rows.len())}</strong>
        <p>{scope}</p>
        <p>"One label per page, in list order. Save to this device."</p>
        {warnings}
        {if let Some(job)=job {
            view! {
                <div>{move ||w.list.with(|list|list.keys.iter().map(|key|view!{
                    <p>{format!("{key} · {}",list.studio.variable_text(key))}</p>
                }).collect_view())}</div>
                <button on:click=move |_|{
                    job.working.set(None);
                    job.review.set(None);
                }>"Edit numbering"</button>
            }.into_any()
        } else {
            view! {
                <button on:click=move |_|{
                    w.review.set(None);w.message.set(None);focus("check-list".into());
                }>"Back to corrections"</button>
            }.into_any()
        }}
        <button class="primary finish" disabled=move ||w.list.with(|l|l.issue.is_some())
            on:click=move |_|w.review.with_untracked(|r|if let Some((_,pdf))=r{
                notice(w.message,download_as(pdf,Output::Render(OutputFormat::Pdf),"labels.pdf"));
            })>{icon("download")}"Save PDF"</button>
    }
}

fn proof(w: Work, row: Memo<usize>) -> impl IntoView {
    let list = w.list;
    let (width, height, stock) = list.with_untracked(|l| {
        let (a, b) = l.studio.editor.template().stock.page_size();
        (a.mm(), b.mm(), size(&l.studio))
    });
    view! {
        <section class="proof" aria-label="List preview">
            <div class="proof-inner" style=format!("--ratio:{}",width/height)>
                <div class="preview-title"><span>{move ||format!("Row {}",row.get())}</span><span>{stock}</span></div>
                <div class="paper" style=format!("aspect-ratio:{width}/{height}")>
                    <div class="label-svg" inner_html=move ||list.with(|l|l.svg.clone())></div>
                    <svg class="bindings" aria-hidden="true" viewBox=format!("0 0 {width} {height}")>
                        {move ||list.with(|l|{
                            let active=w.active.get();
                            let hidden=l.studio.hidden_layers();
                            l.studio.editor.template().elements.iter().filter_map(|el|{
                                if !l.svg.is_empty() && hidden.contains(&el.id){return None;}
                                let key=l.keys.iter().find(|k|**k==active && uses(el,k))
                                    .or_else(||l.keys.iter().find(|k|l.errors.contains_key(*k)&&uses(el,k)))
                                    .or_else(||l.keys.iter().find(|k|uses(el,k)))?.clone();
                                let invalid=l.errors.contains_key(&key);
                                if l.svg.is_empty() && !invalid {return None;}
                                let ([x,y,a,b],_)=l.studio.placed_element_frame(el)?;
                                let linked=key==active;
                                Some(view!{
                                    <g class="target" class:linked=linked class:invalid=invalid data-binding=key.clone()
                                        on:click=move |_|{if w.review.with_untracked(Option::is_none){w.go_to(key.clone())}}>
                                        <rect x=x y=y width=a height=b rx="1" vector-effect="non-scaling-stroke"/>
                                    </g>
                                })
                            }).collect_view()
                        })}
                    </svg>
                </div>
            </div>
            <div class="preview-issues" role="status">
                {move ||list.with(|l|l.issue.as_ref().map(|issue|{
                    let key=l.first_error().cloned();
                    view!{
                        <span>{format!("Preview unavailable. {issue}")}</span>
                        {key.map(|k|view!{<button on:click=move |_|w.go_to(k.clone())>"Fix value"</button>})}
                    }
                }))}
            </div>
        </section>
    }
}
