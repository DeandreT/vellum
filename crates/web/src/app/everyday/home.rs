use super::*;
use crate::app::{BTW_OPENED, ImportFile, LocalFile};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Draft {
    Sample(Sample),
    Blank,
    Imported,
}

impl Draft {
    pub(super) fn current(s: &Studio) -> Self {
        match s.sample {
            Some(sample) => Self::Sample(sample),
            None if s.is_blank() => Self::Blank,
            None => Self::Imported,
        }
    }

    fn resume(&self, d: Desk) {
        let result = d.studio.try_update(|s| match self {
            Self::Sample(sample) => s.open_sample(*sample),
            Self::Blank => {
                s.open_blank();
                Ok(())
            }
            Self::Imported => {
                s.open_imported();
                Ok(())
            }
        });
        match result {
            Some(Ok(())) => d.opened(),
            Some(Err(e)) => d.status.set(Some(e.to_string())),
            None => (),
        }
    }
}

fn sample_card(d: Desk, sample: Sample) -> impl IntoView {
    let (art, dimensions) = Studio::new(sample)
        .and_then(|s| {
            let svg = s.render(OutputFormat::Svg)?;
            Ok((String::from_utf8_lossy(&svg.bytes).into_owned(), size(&s)))
        })
        .unwrap_or_else(|_| (String::new(), sample.descriptor().into()));
    view! {
        <button class="choice" data-template=sample.id() on:click=move |_|Draft::Sample(sample).resume(d)>
            <span class="art" aria-hidden="true" inner_html=art></span>
            <span class="description"><strong>{sample.title()}</strong><small>{dimensions}</small>{icon("arrow")}</span>
        </button>
    }
}

pub(super) fn home(d: Desk) -> impl IntoView {
    let panel = RwSignal::new(None::<bool>);
    let recent = d.recent.get_untracked();
    view! {
        <section class="home">
            <div class="welcome">
                <div><h2>"What are you labeling?"</h2><p>"Start with a design or pick up where you left off."</p></div>
                <button class="primary" on:click=move |_|panel.set(Some(true))>{icon("folder")}"Open label"</button>
            </div>
            <div class="choices">
                {Sample::ALL.into_iter().map(|s|sample_card(d,s)).collect_view()}
                <button class="choice blank" on:click=move |_|panel.set(Some(false))>
                    <span class="art"><span>{icon("plus")}</span></span>
                    <span class="description"><strong>"Blank label"</strong><small>"Choose a size"</small>{icon("arrow")}</span>
                </button>
            </div>
            <h2>"Recent labels"</h2>
            {if recent.is_empty(){view!{<p>"Labels you work on in this tab will appear here."</p>}.into_any()}else{
                view!{
                    <p>"Drafts stay in this tab. Save a label before closing it."</p>
                    {recent.into_iter().map(|draft|{
                        let (name,kind)=d.studio.with_untracked(|s|match draft{
                            Draft::Sample(s)=>(s.title().to_owned(),"Template draft"),
                            Draft::Blank=>(s.blank_source().unwrap_or_default().to_owned(),"Blank draft"),
                            Draft::Imported=>(s.imported_source().unwrap_or_default().to_owned(),"Opened label"),
                        });
                        view!{<button class="recent" on:click=move |_|draft.resume(d)>{icon("box")}<strong>{name}</strong><small>{kind}</small>{icon("arrow")}</button>}
                    }).collect_view()}
                }.into_any()
            }}
            {move ||panel.get().map(|opening|{
                let close=move ||{panel.set(None);d.status.set(None);};
                request_animation_frame(move ||{
                    if let Ok(Some(dialog))=document().query_selector(".everyday dialog")
                        && let Ok(dialog)=dialog.dyn_into::<web_sys::HtmlDialogElement>() {
                        let _=dialog.show_modal();
                    }
                });
                view!{
                    <dialog aria-labelledby="dialog-title" on:cancel=move |_: web_sys::Event|close()>
                        <div class="drawer-head">
                            <h2 id="dialog-title">{if opening {"Open label"}else{"Blank label"}}</h2>
                            <button on:click=move |_|close()>"Cancel"</button>
                        </div>
                        {if opening {open(d).into_any()}else{blank(d).into_any()}}
                    </dialog>
                }
            })}
        </section>
    }
}

fn open(d: Desk) -> impl IntoView {
    let pending = RwSignal::new(None::<LocalFile>);
    let generation = RwSignal::new(0);
    let loading = RwSignal::new(false);
    let error = RwSignal::new(None);
    let mapping = ImportFile::new();
    let review = crate::app::font_review::Panel::new(generation, mapping.generation);
    let btw = move || pending.with(|file| file.as_ref().is_some_and(LocalFile::is_btw));
    view! {
        <label>"Choose a .vellum, .vpack or .btw file"
            <input type="file" aria-label="Label file" accept=".vellum,.vpack,.btw" on:change=move |e|{
                let input=event_target::<HtmlInputElement>(&e);
                mapping.clear();
                error.set(None);
                read_file(input.files().and_then(|f|f.get(0)),pending,generation,loading,error);
            }/>
        </label>
        <Show when=btw>
            <p>"Open as a draft. Save label creates an editable .vpack copy and leaves the original unchanged."</p>
            {mapping.control("Field and font mapping · optional JSON", ".json,application/json", "Clear mapping")}
        </Show>
        {review.view()}
        <p role="alert" class="problem">{move ||error.get()}</p>
        <button class="primary finish" disabled=move ||review.blocked()||loading.get()||pending.with(Option::is_none)||mapping.blocked()
            on:click=move |_|pending.with_untracked(|file|{
                if let Some(file)=file {
                    error.set(None);
                    if review.prepare(file,mapping,d.studio,||{
                        d.opened();
                        d.studio.with_untracked(crate::browser::store_url);
                        d.status.set(Some(BTW_OPENED.into()));
                    }) || !replace_allowed(d.studio,true){return;}
                    match d.studio.try_update(|s|file.open(s,None)) {
                        Some(Ok(()))=>d.opened(),
                        Some(Err(e))=>error.set(Some(format!("This label could not be opened. {e}"))),
                        None=>(),
                    }
                }
            })>{move ||if btw() && !review.active() {"Review label"} else {"Open label"}}</button>
    }
}

fn blank(d: Desk) -> impl IntoView {
    let name = RwSignal::new("Untitled label".to_string());
    let size = RwSignal::new("carton".to_string());
    let width = RwSignal::new("100".to_string());
    let height = RwSignal::new("50".to_string());
    let error = RwSignal::new(None::<String>);
    view! {
        <form on:submit=move |e|{
            e.prevent_default();
            let (w,h,u)=match size.get_untracked().as_str(){
                "carton"=>("4".into(),"6".into(),Unit::In),
                "bin"=>("100".into(),"45".into(),Unit::Mm),
                "small"=>("2".into(),"1".into(),Unit::In),
                _=>(width.get_untracked(),height.get_untracked(),Unit::Mm),
            };
            if !replace_allowed(d.studio,false){return;}
            match d.studio.try_update(|s|s.create_blank(&name.get_untracked(),&w,&h,u)){
                Some(Ok(()))=>{d.status.set(None);d.go(Page::Edit);},
                Some(Err(e))=>error.set(Some(e.to_string())),
                None=>(),
            }
        }>
            <label>"Label name"<input required prop:value=move ||name.get() on:input=move |e|name.set(event_target_value(&e))/></label>
            <label>"Label size"<select on:change=move |e|size.set(event_target_value(&e))>
                <option value="carton">"Shipping · 4 × 6 in"</option>
                <option value="bin">"Bin · 100 × 45 mm"</option>
                <option value="small">"Small · 2 × 1 in"</option>
                <option value="custom">"Custom size"</option>
            </select></label>
            <Show when=move ||size.get()=="custom">
                <div class="property-grid">
                    <label>"Width (mm)"<input required inputmode="decimal" prop:value=move ||width.get() on:input=move |e|width.set(event_target_value(&e))/></label>
                    <label>"Height (mm)"<input required inputmode="decimal" prop:value=move ||height.get() on:input=move |e|height.set(event_target_value(&e))/></label>
                </div>
            </Show>
            <p class="problem" role="alert">{move ||error.get()}</p>
            <button class="primary finish" type="submit">"Create label"{icon("arrow")}</button>
        </form>
    }
}
