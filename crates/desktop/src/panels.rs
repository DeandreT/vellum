use editor::{
    SearchTarget,
    studio::{Output, Sample},
};
use formats::{Diagnostic, Severity};
use gpui::{Context, Div, ElementId, FontWeight, SharedString, Stateful, div, prelude::*, px, rgb};

use crate::app::{ACCENT, BLUE, BORDER, Desktop, MUTED, SURFACE, TEXT};

pub fn button(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    button_base(id, title)
        .border_color(rgb(if active { 0x557d9f } else { BORDER }))
        .bg(rgb(if active { 0x25364a } else { 0x121922 }))
        .text_color(rgb(if active { 0xe4f2ff } else { TEXT }))
        .hover(|style| style.bg(rgb(0x30425a)))
}

fn button_base(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(5.0))
        .border_1()
        .text_size(px(12.0))
        .child(title.into())
}

fn primary(id: &'static str, title: &'static str) -> Stateful<Div> {
    button_base(id, title)
        .bg(rgb(ACCENT))
        .border_color(rgb(ACCENT))
        .text_color(rgb(0x281d10))
        .font_weight(FontWeight::SEMIBOLD)
        .hover(|style| style.bg(rgb(0xffd697)))
}

pub fn eyebrow(text: &'static str) -> Div {
    div()
        .font_family("monospace")
        .text_color(rgb(MUTED))
        .text_size(px(10.0))
        .child(text)
}

fn heading(kicker: &'static str, title: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.0))
        .child(eyebrow(kicker))
        .child(
            div()
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
}

pub fn toolbar(view: &Desktop, cx: &mut Context<Desktop>) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .bg(rgb(SURFACE))
        .px(px(16.0))
        .h(px(60.0))
        .border_b_1()
        .border_color(rgb(BORDER))
        .flex_shrink_0()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .size(px(33.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .bg(rgb(ACCENT))
                        .text_color(rgb(0x271b10))
                        .text_size(px(22.0))
                        .font_weight(FontWeight::BOLD)
                        .child("V"),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(20.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Vellum Desktop"),
                        )
                        .child(eyebrow("WAREHOUSE LABEL WORKSPACE")),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    button("undo", "Undo", false)
                        .when(!view.studio.editor.can_undo(), |button| {
                            button.opacity(0.48)
                        })
                        .on_click(cx.listener(|view, _, _, cx| view.history(false, cx))),
                )
                .child(
                    button("redo", "Redo", false)
                        .when(!view.studio.editor.can_redo(), |button| {
                            button.opacity(0.48)
                        })
                        .on_click(cx.listener(|view, _, _, cx| view.history(true, cx))),
                )
                .child(
                    primary(
                        "import-open",
                        if view.entering_import {
                            "Back to inspector"
                        } else {
                            "Import label"
                        },
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.entering_import = !view.entering_import;
                        cx.notify();
                    })),
                ),
        )
}

pub fn catalog(view: &Desktop, cx: &mut Context<Desktop>) -> impl IntoElement {
    let selected = view.studio.selected().map(|el| el.id.as_str());
    let matches = if view.query.trim().is_empty() {
        view.studio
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
                    el.content
                        .expression()
                        .map_or("Layer", |_| "Binding")
                        .into(),
                )
            })
            .collect::<Vec<_>>()
    } else {
        view.studio
            .editor
            .search(&view.query)
            .into_iter()
            .map(|hit| {
                let name = match &hit.target {
                    SearchTarget::Element(id) => id.clone(),
                    SearchTarget::Variable(name) => format!("Variable · {name}"),
                    SearchTarget::Document => "Stock & template".to_owned(),
                };
                (hit.target, name, format!("{} · {}", hit.property, hit.text))
            })
            .collect()
    };
    let rows = matches
        .into_iter()
        .enumerate()
        .map(|(index, (target, title, detail))| {
            let active =
                matches!(&target, SearchTarget::Element(id) if selected == Some(id.as_str()));
            let details: String = detail.chars().take(65).collect();
            button(("layer", index), title, active)
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(rgb(MUTED))
                        .overflow_hidden()
                        .child(details),
                )
                .on_click(cx.listener(move |view, _, _, cx| match &target {
                    SearchTarget::Element(id) => {
                        view.select(Some(id), cx);
                    }
                    SearchTarget::Variable(name) => {
                        view.entering_import = false;
                        view.notice = format!("Variable · {name}");
                        cx.notify();
                    }
                    SearchTarget::Document => {
                        view.notice = format!("Stock · {}", view.studio.editor.template().name);
                        cx.notify();
                    }
                }))
        });
    div()
        .w(px(225.0))
        .flex_shrink_0()
        .bg(rgb(SURFACE))
        .border_r_1()
        .border_color(rgb(BORDER))
        .flex()
        .flex_col()
        .child(
            div()
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(heading("LIBRARY", "Templates"))
                .when_some(
                    view.studio.imported_source().map(str::to_owned),
                    |panel, source| {
                        panel.child(
                            button(
                                "imported-draft",
                                "Imported draft",
                                view.studio.sample.is_none(),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(MUTED))
                                    .child(source),
                            )
                            .on_click(cx.listener(|view, _, _, cx| view.open_imported(cx))),
                        )
                    },
                )
                .children(Sample::ALL.into_iter().map(|sample| {
                    button(
                        sample.id(),
                        sample.title(),
                        view.studio.sample == Some(sample),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(MUTED))
                            .child(sample.descriptor()),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| view.open_sample(sample, cx)))
                })),
        )
        .child(
            div()
                .px(px(12.0))
                .py(px(8.0))
                .border_t_1()
                .border_color(rgb(BORDER))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(heading("DOCUMENT", "Search layers"))
                .child(view.search.clone()),
        )
        .child(
            div()
                .id("layer-results")
                .flex_1()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .px(px(10.0))
                .pb(px(10.0))
                .children(rows),
        )
}

pub fn inspector(view: &Desktop, cx: &mut Context<Desktop>) -> impl IntoElement {
    let props = if view.properties.is_empty() {
        div()
            .text_color(rgb(MUTED))
            .text_size(px(11.0))
            .child("Select a layer to edit its position and geometry.")
    } else {
        let fields = view.properties.iter().map(|(property, input)| {
            div()
                .w(px(148.0))
                .min_w(px(0.0))
                .child(label(property.title(), input.clone()))
        });
        div().flex().flex_wrap().gap(px(6.0)).children(fields)
    };
    div()
        .w(px(353.0))
        .flex_shrink_0()
        .bg(rgb(SURFACE))
        .border_l_1()
        .border_color(rgb(BORDER))
        .flex()
        .flex_col()
        .child(
            div()
                .id("inspector-scroll")
                .overflow_y_scroll()
                .max_h(px(400.0))
                .p(px(11.0))
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(heading("EDIT", "Inspector"))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Layer properties"),
                )
                .child(props)
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .border_t_1()
                        .border_color(rgb(BORDER))
                        .pt(px(6.0))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Variable data"),
                        )
                        .child(
                            button(
                                "save-defaults",
                                if view.studio.save_defaults {
                                    "Draft defaults"
                                } else {
                                    "Preview only"
                                },
                                view.studio.save_defaults,
                            )
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.studio.save_defaults = !view.studio.save_defaults;
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.0))
                        .children(view.variables.iter().map(|(name, input)| {
                            div().w(px(148.0)).child(label(name.clone(), input.clone()))
                        })),
                ),
        )
        .child(outputs(view, cx))
}

fn outputs(view: &Desktop, cx: &mut Context<Desktop>) -> impl IntoElement {
    let selected = view.studio.output;
    let (content, summary) = match &view.artifact {
        Ok(artifact) => (
            artifact.text(selected).map_or_else(
                || {
                    format!(
                        "{} binary payload · export to inspect exact bytes.",
                        selected.title()
                    )
                },
                |text| text.chars().take(4000).collect(),
            ),
            format!(
                "{} BYTES  ·  {}",
                artifact.bytes.len(),
                &artifact.sha256.as_str()[..12]
            ),
        ),
        Err(error) => (error.clone(), "INVALID DRAFT".into()),
    };
    let print_enabled = matches!(selected, Output::Render(f) if f.is_thermal())
        && !view.busy
        && view.artifact.is_ok();
    div()
        .id("outputs-scroll")
        .min_h(px(0.0))
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .border_t_1()
        .border_color(rgb(BORDER))
        .p(px(11.0))
        .child(heading("DELIVER", "Output"))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(4.0))
                .children(Output::ALL.into_iter().map(|kind| {
                    button(kind.id(), kind.title(), kind == selected)
                        .on_click(cx.listener(move |view, _, _, cx| view.select_output(kind, cx)))
                })),
        )
        .when(selected == Output::Edge, |panel| {
            panel
                .child(
                    div()
                        .flex()
                        .gap(px(4.0))
                        .children(Output::EDGE_FORMATS.into_iter().map(|format| {
                            let kind = Output::Render(format);
                            button(
                                (ElementId::from("edge"), kind.id()),
                                kind.title(),
                                format == view.studio.edge_format,
                            )
                            .on_click(cx.listener(
                                move |view, _, _, cx| {
                                    view.studio.edge_format = format;
                                    view.refresh_output();
                                    cx.notify();
                                },
                            ))
                        })),
                )
                .child(label("Document ID", view.edge_id.clone()))
        })
        .child(
            div()
                .flex()
                .flex_col()
                .min_h(px(100.0))
                .bg(rgb(0x0e141e))
                .border_1()
                .border_color(rgb(BORDER))
                .rounded(px(5.0))
                .child(
                    div()
                        .font_family("monospace")
                        .text_size(px(10.0))
                        .text_color(rgb(BLUE))
                        .p(px(6.0))
                        .child(summary),
                )
                .child(
                    div()
                        .id("output-body")
                        .overflow_scroll()
                        .max_h(px(115.0))
                        .px(px(6.0))
                        .pb(px(6.0))
                        .font_family("monospace")
                        .text_size(px(10.0))
                        .text_color(rgb(0xc4da8c))
                        .whitespace_nowrap()
                        .children(content.lines().map(|line| div().child(line.to_owned()))),
                ),
        )
        .when_some(
            view.artifact
                .as_ref()
                .ok()
                .and_then(|a| a.diagnostics.first())
                .map(|d| d.message.clone()),
            |panel, message| {
                panel.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(rgb(ACCENT))
                        .child(message),
                )
            },
        )
        .child(label("Export path", view.export.clone()))
        .child(
            div()
                .flex()
                .gap(px(5.0))
                .child(
                    primary("export", "Export file")
                        .when(view.busy || view.artifact.is_err(), |button| {
                            button.opacity(0.45)
                        })
                        .on_click(cx.listener(|view, _, _, cx| view.export(cx))),
                )
                .child(
                    button("copy", "Copy text", false)
                        .on_click(cx.listener(|view, _, _, cx| view.copy(cx))),
                ),
        )
        .child(label(
            "Raw printer address · TCP 9100",
            view.printer.clone(),
        ))
        .child(
            button("print", "Send thermal test print", false)
                .when(!print_enabled, |button| button.opacity(0.42))
                .on_click(cx.listener(move |view, _, _, cx| {
                    if print_enabled {
                        view.print(cx);
                    }
                })),
        )
}

pub fn import_panel(view: &Desktop, cx: &mut Context<Desktop>) -> impl IntoElement {
    div().id("import-panel").w(px(353.0)).flex_shrink_0().overflow_y_scroll().bg(rgb(SURFACE))
        .border_l_1().border_color(rgb(BORDER)).p(px(11.0)).flex().flex_col().gap(px(8.0))
        .child(heading("INGEST","Import label"))
        .child(div().text_color(rgb(MUTED)).text_size(px(11.0)).child(
            "ZPL, EPL2, TSPL, CPCL, SVG, PDF, DYMO, P-touch, gLabels, NiceLabel and Zebra print captures."
        ))
        .child(label("Label file path",view.input.clone()))
        .child(label("Source / output DPI",view.dpi_field.clone()))
        .child(label("Capture token mapping",view.tokens.clone()))
        .child(label("NiceLabel fallback capture",view.fallback.clone()))
        .child(primary("import-run",if view.studio.imported_source().is_some() { "Replace imported draft" } else { "Import into draft" }).when(view.busy,|button| button.opacity(0.45))
            .on_click(cx.listener(|view,_,_,cx| view.import(cx))))
        .child(div().text_color(rgb(MUTED)).text_size(px(11.0)).child(
            "BarTender .btw: use a Zebra ZPL driver and Print to File, then import the resulting .prn or .zpl."
        ))
        .child(heading("RESULT","Import diagnostics"))
        .child(div().flex().flex_col().gap(px(6.0)).children(view.studio.editor.import_diagnostics().iter().map(diagnostic)))
}

fn diagnostic(item: &Diagnostic) -> Div {
    let tone = match item.severity {
        Severity::Warning => "WARNING",
        Severity::Unsupported => "UNSUPPORTED",
    };
    div()
        .p(px(6.0))
        .border_l_1()
        .border_color(rgb(ACCENT))
        .bg(rgb(0x28251e))
        .text_size(px(11.0))
        .child(
            div()
                .font_family("monospace")
                .text_color(rgb(ACCENT))
                .child(format!("{tone} · {}", item.location)),
        )
        .child(item.message.clone())
}

fn label(title: impl Into<SharedString>, control: gpui::Entity<crate::input::InputLine>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_color(rgb(MUTED))
                .text_size(px(11.0))
                .child(title.into()),
        )
        .child(control)
}

pub fn status(view: &Desktop) -> Div {
    div()
        .h(px(30.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .flex_shrink_0()
        .bg(rgb(SURFACE))
        .border_t_1()
        .border_color(rgb(BORDER))
        .text_size(px(11.0))
        .child(div().size(px(6.0)).rounded_full().bg(rgb(0x78cc9a)))
        .child("Local draft")
        .child(
            div()
                .text_color(rgb(MUTED))
                .child(view.studio.source.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_color(rgb(ACCENT))
                .child(view.notice.clone()),
        )
        .child(
            div()
                .text_color(rgb(MUTED))
                .font_family("monospace")
                .child("REVISION SHA-256"),
        )
        .child(
            div()
                .font_family("monospace")
                .text_color(rgb(ACCENT))
                .child(view.digest.clone()),
        )
}
