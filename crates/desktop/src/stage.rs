use editor::{Axis, studio::delta};
use gpui::{
    Bounds, Context, Div, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    Pixels, Point, Size, Window, canvas, div, fill, img, point, prelude::*, px, rgb, rgba, size,
};

use crate::{
    app::{BLUE, Desktop, MUTED},
    everyday::{Screen, uses},
    panels::button,
};

pub struct Drag {
    id: String,
    start: Point<Pixels>,
    offset: [f64; 2],
    px_per_mm: f64,
    resize: bool,
}

pub fn motion(
    view: &mut Desktop,
    event: &MouseMoveEvent,
    _: &mut Window,
    cx: &mut Context<Desktop>,
) {
    if let Some(drag) = &mut view.drag {
        drag.offset = [
            f64::from(f32::from(event.position.x - drag.start.x)) / drag.px_per_mm,
            f64::from(f32::from(event.position.y - drag.start.y)) / drag.px_per_mm,
        ];
        cx.notify();
    }
}

pub fn finish(
    view: &mut Desktop,
    _: &MouseUpEvent,
    window: &mut Window,
    cx: &mut Context<Desktop>,
) {
    if let Some(drag) = view.drag.take() {
        let [dx, dy] = drag.offset;
        if dx.abs() + dy.abs() < 0.05 {
            if !drag.resize {
                view.focus_selection(window, cx);
            }
            cx.notify();
        } else {
            view.edit(cx, |state| {
                if !state.editor.selection().contains(&drag.id) {
                    return Ok(());
                }
                if drag.resize {
                    state.resize(&drag.id, dx, dy)
                } else {
                    state.drag(dx, dy).map(|_| ())
                }
            });
        }
    }
}

fn start(
    view: &mut Desktop,
    id: &str,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut Context<Desktop>,
    scale: f64,
    resize: bool,
) {
    if event.modifiers.shift {
        view.select(Some(id), true, cx);
        view.focus.focus(window);
        cx.stop_propagation();
        return;
    }
    if !view.studio.editor.selection().contains(id) && !view.select(Some(id), false, cx) {
        return;
    }
    view.focus.focus(window);
    if view.studio.editor.has_locked_selection() {
        cx.stop_propagation();
        return;
    }
    view.drag = Some(Drag {
        id: id.into(),
        start: event.position,
        offset: [0.0; 2],
        px_per_mm: scale,
        resize,
    });
    cx.stop_propagation();
    cx.notify();
}

fn pos(value: f64, scale: f64) -> Pixels {
    px((value * scale) as f32)
}

pub fn render(
    view: &Desktop,
    viewport: Size<Pixels>,
    side: f32,
    focused: Option<&str>,
    cx: &mut Context<Desktop>,
) -> Div {
    let (width, height) = view.studio.editor.template().stock.page_size();
    let width = width.mm();
    let height = height.mm();
    let advanced = view.ui.precision();
    let edit = view.ui.screen == Screen::Edit;
    let page_w = (f64::from(f32::from(viewport.width) - side) - 58.).max(160.);
    let mut reserve = if advanced {
        310.
    } else if edit {
        226.
    } else {
        172.
    };
    if !view.preview_issues.is_empty() || view.problem().is_some() {
        reserve += 48.;
    }
    if !advanced && !view.notice.is_empty() {
        reserve += 40.;
    }
    if view.ui.print_status.is_some() {
        reserve += 40.;
    }
    if !view.studio.save_defaults || !view.studio.editor.preview_record().is_empty() {
        reserve += 40.;
    }
    let page_h = (f64::from(f32::from(viewport.height)) - reserve).max(120.);
    let scale = (page_w / width).min(page_h / height)
        * if edit {
            f64::from(view.studio.zoom) / 100.
        } else {
            1.
        };
    let mut paper = div()
        .id("paper")
        .relative()
        .w(pos(width, scale))
        .h(pos(height, scale))
        .bg(rgb(0xffffff))
        .shadow_lg()
        .flex_shrink_0()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _, window, cx| {
                if view.ui.screen == Screen::Edit {
                    view.select(None, false, cx);
                }
                view.focus.focus(window);
            }),
        );
    if view.updating_preview() {
        paper = paper.child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(MUTED))
                .child("Updating preview…"),
        );
    } else if let Some(image) = &view.image {
        paper = paper.child(
            img(image.clone())
                .object_fit(ObjectFit::Contain)
                .size_full(),
        );
    }
    let step = pos(5.0, scale);
    if advanced && view.studio.grid && step >= px(5.0) {
        paper = paper.child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let ink = rgba(0x46709a24);
                    let mut x = bounds.left() + step;
                    while x < bounds.right() {
                        window.paint_quad(fill(
                            Bounds::new(point(x, bounds.top()), size(px(0.5), bounds.size.height)),
                            ink,
                        ));
                        x += step;
                    }
                    let mut y = bounds.top() + step;
                    while y < bounds.bottom() {
                        window.paint_quad(fill(
                            Bounds::new(point(bounds.left(), y), size(bounds.size.width, px(0.5))),
                            ink,
                        ));
                        y += step;
                    }
                },
            )
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .size_full(),
        );
    }
    if advanced && let Some([x, y, w, h]) = view.studio.safe_stock_frame() {
        paper = paper.child(
            div()
                .absolute()
                .left(pos(x, scale))
                .top(pos(y, scale))
                .w(pos(w, scale))
                .h(pos(h, scale))
                .border_1()
                .border_color(rgba(0xb6712c88)),
        );
    }
    let hidden = view.studio.hidden_layers();
    paper = paper.children(
        view.studio
            .editor
            .template()
            .elements
            .iter()
            .filter(|element| !hidden.contains(&element.id))
            .filter_map(|element| {
                let ([x, y, w, h], _) = view.studio.placed_element_frame(element)?;
                let id = element.id.clone();
                let binding = view
                    .variables
                    .iter()
                    .find(|(n, _)| uses(element, n))
                    .map(|(n, _)| n.clone());
                let literal = matches!(element.content, ir::Content::Text { .. });
                if view.ui.screen == Screen::Review || (!edit && binding.is_none() && !literal) {
                    return None;
                }
                let active = focused.is_some_and(|n| uses(element, n));
                let invalid = active && view.problem() == focused;
                Some(
                    div()
                        .id((
                            gpui::ElementId::from("layer-target"),
                            gpui::SharedString::from(id.clone()),
                        ))
                        .absolute()
                        .left(pos(x, scale))
                        .top(pos(y, scale))
                        .w(pos(w, scale).max(px(3.0)))
                        .h(pos(h, scale).max(px(3.0)))
                        .when(active, |d| {
                            d.border_2()
                                .rounded(px(3.))
                                .border_color(rgb(if invalid { 0xc43f27 } else { 0x1666db }))
                                .bg(rgba(if invalid { 0xff57331c } else { 0x378eff14 }))
                        })
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, e, window, cx| {
                                if edit {
                                    start(view, &id, e, window, cx, scale, false)
                                } else if let Some(n) = &binding {
                                    view.focus_value(n, window, cx);
                                    cx.stop_propagation();
                                } else if literal && !view.busy && view.select(Some(&id), false, cx)
                                {
                                    view.navigate(Screen::Edit, window, cx);
                                    view.focus_selection(window, cx);
                                    cx.stop_propagation();
                                }
                            }),
                        ),
                )
            }),
    );
    paper = paper.children(
        view.studio
            .editor
            .layout_guides()
            .iter()
            .filter(|_| advanced)
            .map(|guide| {
                let line = div().absolute().bg(rgb(0xdb721c));
                let offset = pos(guide.coordinate.mm(), scale);
                match guide.axis {
                    Axis::X => line.left(offset).top(px(0.0)).h_full().w(px(1.0)),
                    Axis::Y => line.top(offset).left(px(0.0)).w_full().h(px(1.0)),
                }
            }),
    );
    if edit
        && let Some(selected) = view.studio.selected()
        && !view.studio.editor.selection().is_subset(&hidden)
        && let Some([mut x, mut y, w, h]) = view.studio.placed_selection_frame()
        && let Some((_, [mut right, mut bottom])) = view.studio.placed_element_frame(selected)
    {
        let id = selected.id.clone();
        let can_resize =
            view.studio.editor.selection().len() == 1 && !view.studio.editor.has_locked_selection();
        let mut guides = Vec::new();
        if let Some(drag) = &view.drag {
            let [dx, dy] = drag.offset;
            if drag.resize {
                right += dx;
                bottom += dy;
            } else if let Ok((shift, found)) = delta(dx, dy)
                .and_then(|shift| view.studio.snap().map(|snap| (shift, snap)))
                .map_err(editor::EditError::from)
                .and_then(|(shift, snap)| view.studio.editor.drag_preview(shift, snap))
            {
                x += shift.x.mm();
                y += shift.y.mm();
                right += shift.x.mm();
                bottom += shift.y.mm();
                guides = found;
            }
        }
        paper = paper
            .child(
                div()
                    .absolute()
                    .left(pos(x, scale))
                    .top(pos(y, scale))
                    .w(pos(w, scale))
                    .h(pos(h, scale))
                    .border_1()
                    .border_color(rgb(0x318ad9)),
            )
            .children(guides.into_iter().map(|guide| {
                let line = div().absolute().bg(rgb(0xdb721c));
                match guide.axis {
                    Axis::X => line
                        .left(pos(guide.coordinate.mm(), scale))
                        .top(px(0.0))
                        .h_full()
                        .w(px(1.0)),
                    Axis::Y => line
                        .top(pos(guide.coordinate.mm(), scale))
                        .left(px(0.0))
                        .w_full()
                        .h(px(1.0)),
                }
            }))
            .when(can_resize, |paper| {
                paper.child(
                    div()
                        .id("resize")
                        .absolute()
                        .left(pos(right, scale) - px(6.0))
                        .top(pos(bottom, scale) - px(6.0))
                        .size(px(12.0))
                        .rounded_full()
                        .bg(rgb(0x2788db))
                        .border_1()
                        .border_color(rgb(0xffffff))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, e, window, cx| {
                                start(view, &id, e, window, cx, scale, true)
                            }),
                        ),
                )
            });
    }
    let sheet = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .p(px(16.0))
        .flex_shrink_0()
        .child(paper)
        .when_some(
            view.preview_issues.first().filter(|_| advanced).cloned(),
            |sheet, issue| {
                sheet.child(
                    div()
                        .max_w(px(380.0))
                        .text_size(px(11.0))
                        .text_color(rgb(0x854400))
                        .child(issue),
                )
            },
        );
    div()
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .flex_col()
        .bg(rgb(0xeeefe9))
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(10.0))
                .flex_wrap()
                .flex_shrink_0()
                .px(px(15.0))
                .py(px(9.0))
                .child(div().text_color(rgb(MUTED)).text_size(px(15.)).child(
                    if (width - 101.6).abs() < 0.001 && (height - 152.4).abs() < 0.001 {
                        "4 × 6 in".into()
                    } else {
                        format!("{width:.1} × {height:.1} mm")
                    },
                ))
                .when(!edit, |d| {
                    d.child(div().text_color(rgb(MUTED)).child("Live preview"))
                })
                .when(edit, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .when(advanced, |d| {
                                d.child(button("snap", "Snap", view.studio.grid).on_click(
                                    cx.listener(|view, _, _, cx| {
                                        view.studio.grid = !view.studio.grid;
                                        cx.notify();
                                    }),
                                ))
                            })
                            .child(button("zoom-out", "−", false).on_click(cx.listener(
                                |view, _, _, cx| {
                                    view.studio.set_zoom(view.studio.zoom.saturating_sub(10));
                                    cx.notify();
                                },
                            )))
                            .child(
                                button("zoom-reset", format!("Fit · {}%", view.studio.zoom), false)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.studio.set_zoom(100);
                                        cx.notify();
                                    })),
                            )
                            .child(button("zoom-in", "+", false).on_click(cx.listener(
                                |view, _, _, cx| {
                                    view.studio.set_zoom(view.studio.zoom + 10);
                                    cx.notify();
                                },
                            ))),
                    )
                }),
        )
        .child(
            div()
                .id("artboard-scroll")
                .flex()
                .flex_1()
                .min_h(px(0.0))
                .overflow_scroll()
                .items_start()
                .when(pos(width, scale) < viewport.width - px(side + 32.), |d| {
                    d.justify_center()
                })
                .child(sheet),
        )
        .when(advanced, |d| {
            d.child(
                div()
                    .px(px(15.))
                    .py(px(5.))
                    .text_size(px(12.))
                    .text_color(rgb(BLUE))
                    .child(format!(
                        "{} DPI  ·  Drag or use arrow keys to move",
                        view.studio.dpi.get()
                    )),
            )
        })
}
