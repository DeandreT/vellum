use super::*;

pub(super) fn preview(d: Desk, fill: bool) -> impl IntoView {
    let s = d.studio;
    let (w, h) = s.with_untracked(|s| {
        let (w, h) = s.editor.template().stock.page_size();
        (w.mm(), h.mm())
    });
    let rendered = Memo::new(move |_| {
        s.with(|s| {
            s.preview(OutputFormat::Svg, s.dpi)
                .map(|p| (String::from_utf8_lossy(&p.bytes).into_owned(), p.issues))
                .map_err(|e| e.to_string())
        })
    });
    let focus_field = move |name: String| {
        if let Some(input) = document()
            .get_element_by_id(&format!("data-{name}"))
            .and_then(|e| e.dyn_into::<HtmlElement>().ok())
        {
            let _ = input.focus();
        }
    };
    let targets = move || {
        let current = d.focus.get();
        s.with(|state|{
            let hidden=state.hidden_layers();
            let keys=fields(state);
            state.editor.template().elements.iter().filter(|el|!hidden.contains(&el.id)).filter_map(|el|{
                let name=keys.iter().find(|n|**n==current && uses(el,n))
                    .or_else(||keys.iter().find(|n|uses(el,n)))?.clone();
                let ([x,y,width,height],_)=state.placed_element_frame(el)?;
                let invalid=problem(state,&name).is_some();
                let active=current==name;
                let hint=(invalid && width>36. && height>=7.).then(||{
                    let label=if name=="destination" {"Destination needed"}else{"Check this value"};
                    view!{<text x=x+1. y=y+height/2. dominant-baseline="middle" font-size="3.1">{label}</text>}
                });
                Some(view!{
                    <g class="target" class:linked=active class:invalid=invalid data-binding=name.clone() on:click=move |_|focus_field(name.clone())>
                        <rect x=x-1. y=y-1. width=width+2. height=height+2. rx="1" vector-effect="non-scaling-stroke"/>
                        {hint}
                    </g>
                })
            }).collect_view()
        })
    };
    view! {
        <section class="proof" aria-label="Label preview">
            <div class="proof-inner" style=format!("--ratio:{}",w/h)>
                <div class="preview-title"><span>{icon("eye")}{if fill{"Live preview"}else{"Label preview"}}</span><span>{s.with_untracked(size)}</span></div>
                <div class="paper" data-testid="paper" style=format!("aspect-ratio:{w}/{h}")>
                    <div class="label-svg" data-testid="label-svg" inner_html=move ||rendered.with(|r|r.as_ref().map(|(svg,_)|svg.clone()).unwrap_or_default())></div>
                    {fill.then(||view!{
                        <svg aria-hidden="true" class="bindings" viewBox=format!("0 0 {w} {h}")>{targets}</svg>
                    })}
                </div>
            </div>
            <div class="preview-issues" role="status">
                {move ||rendered.with(|r|match r{
                    Ok((_,issues))=>issues.join(" · "),
                    Err(e)=>e.clone(),
                })}
            </div>
        </section>
    }
}
