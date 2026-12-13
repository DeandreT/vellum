use editor::{
    Axis, Guide,
    studio::{Studio, delta},
};
use formats::OutputFormat;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, PointerEvent};

use crate::browser::mutate;

#[derive(Clone, Debug, PartialEq)]
struct Gesture {
    id: String,
    pointer: i32,
    start: [f64; 2],
    scale: [f64; 2],
    offset: [f64; 2],
    resize: bool,
}

pub fn canvas(studio: RwSignal<Studio>, notice: RwSignal<Option<String>>) -> impl IntoView {
    let gesture = RwSignal::new(None::<Gesture>);
    let move_tool = RwSignal::new(false);
    let rendered = Memo::new(move |_| {
        studio.with(|state| {
            state
                .preview(OutputFormat::Svg, state.dpi)
                .map(|preview| {
                    (
                        String::from_utf8_lossy(&preview.bytes).into_owned(),
                        preview.issues,
                    )
                })
                .map_err(|error| error.to_string())
        })
    });
    let page = move || {
        studio.with(|state| {
            let (w, h) = state.editor.template().stock.page_size();
            (w.mm(), h.mm(), f64::from(state.zoom) / 100.0)
        })
    };
    let page_css = move || {
        let (w, h, z) = page();
        format!(
            "aspect-ratio:{w}/{h};width:calc(min(100cqw - 40px, (100cqh - 68px) * {}) * {z})",
            w / h
        )
    };
    let down = move |event: PointerEvent| {
        if event.button() != 0 || gesture.get_untracked().is_some() {
            return;
        }
        let Some(target) = event
            .target()
            .and_then(|target| target.dyn_into::<Element>().ok())
        else {
            return;
        };
        let handle = target.closest("[data-gesture]").ok().flatten();
        let stage = target.closest(".paper").ok().flatten();
        let Some(id) = target
            .closest("[data-element],g[data-vellum-id]")
            .ok()
            .flatten()
            .and_then(|node| {
                node.get_attribute("data-element")
                    .or_else(|| node.get_attribute("data-vellum-id"))
            })
        else {
            mutate(studio, notice, |state| {
                Ok(state.editor.choose_layer(None, false)?)
            });
            return;
        };
        let extend = event.shift_key();
        mutate(studio, notice, |state| {
            if extend || !state.editor.selection().contains(&id) {
                state.editor.choose_layer(Some(&id), extend)?;
            }
            Ok(())
        });
        if extend
            || studio.with_untracked(|s| s.editor.has_locked_selection())
            || (handle.is_none() && !move_tool.get_untracked() && !event.alt_key())
        {
            return;
        }
        let Some(stage) = stage else {
            return;
        };
        let rect = stage.get_bounding_client_rect();
        let (w, h, _) = page();
        if rect.width() == 0.0 || rect.height() == 0.0 {
            return;
        }
        event.prevent_default();
        if stage.set_pointer_capture(event.pointer_id()).is_err() {
            return;
        }
        gesture.set(Some(Gesture {
            id,
            pointer: event.pointer_id(),
            start: [f64::from(event.client_x()), f64::from(event.client_y())],
            scale: [w / rect.width(), h / rect.height()],
            offset: [0.0; 2],
            resize: handle
                .and_then(|node| node.get_attribute("data-gesture"))
                .as_deref()
                == Some("resize"),
        }));
    };
    let motion = move |event: PointerEvent| {
        gesture.update(|value| {
            if let Some(drag) = value
                .as_mut()
                .filter(|drag| drag.pointer == event.pointer_id())
            {
                drag.offset = [
                    (f64::from(event.client_x()) - drag.start[0]) * drag.scale[0],
                    (f64::from(event.client_y()) - drag.start[1]) * drag.scale[1],
                ];
            }
        });
    };
    let finish = move |event: PointerEvent| {
        let Some(drag) = gesture
            .get_untracked()
            .filter(|drag| drag.pointer == event.pointer_id())
        else {
            return;
        };
        gesture.set(None);
        let [dx, dy] = drag.offset;
        if dx.abs() + dy.abs() < 0.05 {
            return;
        }
        mutate(studio, notice, |state| {
            if !state.editor.selection().contains(&drag.id) {
                return Ok(());
            }
            if drag.resize {
                state.resize(&drag.id, dx, dy)
            } else {
                state.drag(dx, dy).map(|_| ())
            }
        });
    };
    let hidden = Memo::new(move |_| studio.with(Studio::hidden_layers));
    let selection = move || {
        studio.with(|state| {
            let element = state.selected()?;
            if hidden.with(|ids| state.editor.selection().is_subset(ids)) {
                return None;
            }
            let mut rect = state.placed_selection_frame()?;
            let locked = state.editor.has_locked_selection();
            let mut handle = if state.editor.selection().len() == 1 && !locked {
                Some(state.placed_element_frame(element)?.1)
            } else {
                None
            };
            let mut guides = Vec::new();
            if let Some(g) = gesture
                .get()
                .filter(|g| state.editor.selection().contains(&g.id))
            {
                if g.resize {
                    if let Some([x, y]) = &mut handle {
                        *x += g.offset[0];
                        *y += g.offset[1];
                    }
                } else if let Ok((shift, matches)) = delta(g.offset[0], g.offset[1])
                    .and_then(|d| state.snap().map(|snap| (d, snap)))
                    .map_err(editor::EditError::from)
                    .and_then(|(d, snap)| state.editor.drag_preview(d, snap))
                {
                    rect[0] += shift.x.mm();
                    rect[1] += shift.y.mm();
                    if let Some([x, y]) = &mut handle {
                        *x += shift.x.mm();
                        *y += shift.y.mm();
                    }
                    guides = matches;
                }
            }
            Some((element.id.clone(), rect, handle, locked, guides))
        })
    };
    view! {
        <section class="stage" aria-label="Label canvas">
            <div class="stage-bar">
                <div>
                    <span class="eyebrow">"ARTBOARD / 01"</span>
                    <h2 data-testid="document-name">{move || studio.with(|state| state.editor.template().name.clone())}</h2>
                </div>
                <div class="stage-tools">
                    <button aria-pressed=move || move_tool.get().to_string() title="Drag to move. Off preserves native text selection."
                        on:click=move |_| move_tool.update(|value| *value = !*value)>"Move"</button>
                    <button title="Snap to canvas guides, nearby layers or the 1 mm grid"
                        aria-pressed=move || studio.with(|s| s.grid.to_string()) on:click=move |_| mutate(studio, notice, |s| { s.grid = !s.grid; Ok(()) })>"Snap"</button>
                    <button aria-label="Zoom out" on:click=move |_| mutate(studio, notice, |s| { s.set_zoom(s.zoom.saturating_sub(10)); Ok(()) })>"−"</button>
                    <button title="Reset zoom" aria-label="Reset zoom"
                        on:click=move |_| mutate(studio, notice, |s| { s.set_zoom(100); Ok(()) })>{move || studio.with(|s| format!("{}%", s.zoom))}</button>
                    <button aria-label="Zoom in" on:click=move |_| mutate(studio, notice, |s| { s.set_zoom(s.zoom + 10); Ok(()) })>"+"</button>
                    <button on:click=move |_| mutate(studio, notice, |s| { s.set_zoom(100); Ok(()) })>"Fit"</button>
                </div>
            </div>
            <div class="stage-scroll">
                <div class="stage-center">
                    <div class="scale-label"><span>"0"</span><span>{move || format!("{:.1} mm", page().0)}</span></div>
                    <div class="paper" style=page_css tabindex="0" aria-label="Editable label preview" data-testid="paper"
                        class:move-tool=move || move_tool.get()
                        on:pointerdown=down on:pointermove=motion on:pointerup=finish
                        on:pointercancel=move |_| gesture.set(None) on:lostpointercapture=move |_| gesture.set(None)>
                        <div class="label-svg" data-testid="label-svg"
                            inner_html=move || rendered.with(|result| result.as_ref().map(|(svg, _)| svg.clone()).unwrap_or_default())></div>
                        <svg class="selection-layer" viewBox=move || format!("0 0 {} {}", page().0, page().1) aria-hidden="true">
                            <defs><pattern id="artboard-grid" patternUnits="userSpaceOnUse" width="5" height="5">
                                <path d="M5 0H0V5" fill="none" stroke="#46709a" stroke-width=".11" opacity=".26"/>
                            </pattern></defs>
                             <rect width="100%" height="100%" fill="url(#artboard-grid)"
                                 style:display=move || if studio.with(|s| s.grid) { "inline" } else { "none" } />
                             {move || studio.with(|s| s.safe_stock_frame()).map(|[x, y, w, h]| view! {
                                 <rect class="stock-safe-bounds" x=x y=y width=w height=h vector-effect="non-scaling-stroke"/>
                             })}
                            {move || {
                                let (w, h, _) = page();
                                studio.with(|s| s.editor.layout_guides().iter().cloned().map(|g| guide_line(g, w, h)).collect_view())
                            }}
                            {move || selection().map(|(id, [x,y,w,h], resize, locked, guides)| {
                                let (p_w, p_h, _) = page();
                                view! {
                                    <g data-element=id>
                                        <rect class="selection-bounds" x=x y=y width=w height=h vector-effect="non-scaling-stroke"/>
                                         {(!locked).then(|| view! {
                                             <circle class="move-handle" data-gesture="move" cx=x cy=y r="1.45" vector-effect="non-scaling-stroke"/>
                                         })}
                                         {resize.map(|[rx,ry]| view! {
                                             <circle class="resize-handle" data-gesture="resize" cx=rx cy=ry r="1.65" vector-effect="non-scaling-stroke"/>
                                         })}
                                    </g>
                                    {guides.into_iter().map(|guide| guide_line(guide, p_w, p_h)).collect_view()}
                                }
                            })}
                        </svg>
                    </div>
                    <div class="artboard-caption" id="stock-caption" tabindex="-1">
                        <span>{move || format!("{:.1} × {:.1} mm", page().0, page().1)}</span>
                        <span>"Select text, or drag the blue handles · arrows nudge"</span>
                    </div>
                    <div class="preview-issues" role="status">
                        {move || rendered.with(|value| match value {
                            Ok((_, issues)) => match issues.as_slice() {
                                [] => None,
                                [issue] => Some(format!("Draft preview · {issue}")),
                                [issue, rest @ ..] => Some(format!("Draft preview · {issue} (+{} more)", rest.len())),
                            },
                            Err(error) => Some(error.clone()),
                        })}
                    </div>
                </div>
            </div>
        </section>
    }
}

fn guide_line(guide: Guide, width: f64, height: f64) -> impl IntoView {
    let p = guide.coordinate.mm();
    let (x1, x2, y1, y2) = match guide.axis {
        Axis::X => (p, p, 0.0, height),
        Axis::Y => (0.0, width, p, p),
    };
    view! { <line class="alignment-guide" x1=x1 x2=x2 y1=y1 y2=y2 vector-effect="non-scaling-stroke"/> }
}
