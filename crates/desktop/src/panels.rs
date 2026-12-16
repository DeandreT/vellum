use editor::{
    LayerAlignment, LayerOrder, SearchTarget,
    studio::{InsertKind, Output, Property, Sample, VARIABLE_TYPES},
};
use formats::{Diagnostic, Severity};
use gpui::{Context, Div, ElementId, FontWeight, SharedString, Stateful, div, prelude::*, px, rgb};
use ir::Unit;

use crate::app::{ACCENT, BLUE, BORDER, Desktop, MUTED, SURFACE, SidePanel, TEXT};

pub fn button(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    button_base(id, title)
        .border_color(rgb(if active { BLUE } else { BORDER }))
        .bg(rgb(if active { 0xe4f0ff } else { SURFACE }))
        .text_color(rgb(if active { BLUE } else { TEXT }))
        .hover(|style| style.bg(rgb(0xeaf1fb)))
}

fn button_base(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .focus(|s| s.border_color(rgb(BLUE)).border_2())
        .flex_shrink_0()
        .cursor_pointer()
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(5.0))
        .border_1()
        .text_size(px(12.0))
        .child(title.into())
}

pub(crate) fn primary(id: &'static str, title: &'static str) -> Stateful<Div> {
    button_base(id, title)
        .bg(rgb(ACCENT))
        .border_color(rgb(ACCENT))
        .text_color(rgb(0x281d10))
        .font_weight(FontWeight::SEMIBOLD)
        .hover(|style| style.bg(rgb(0xffd697)))
}

pub fn eyebrow(text: impl Into<SharedString>) -> Div {
    div()
        .font_family("monospace")
        .text_color(rgb(MUTED))
        .text_size(px(10.0))
        .child(text.into())
}

pub(crate) fn heading(kicker: &'static str, title: &'static str) -> Div {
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
        .h(px(46.0))
        .border_b_1()
        .border_color(rgb(BORDER))
        .flex_shrink_0()
        .child(
            button(
                "tools",
                "Inspector",
                !view.ui.output && view.panel == SidePanel::Inspector,
            )
            .on_click(cx.listener(|v, _, _, cx| {
                v.panel = SidePanel::Inspector;
                v.ui.output = false;
                cx.notify();
            })),
        )
        .child(
            button(
                "output",
                "Output & print",
                view.ui.output && view.panel == SidePanel::Inspector,
            )
            .on_click(cx.listener(|v, _, _, cx| {
                v.panel = SidePanel::Inspector;
                v.ui.output = true;
                cx.notify();
            })),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    button(
                        "import-open",
                        "Import label",
                        view.panel == SidePanel::Import,
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.panel = if view.panel == SidePanel::Import {
                            SidePanel::Inspector
                        } else {
                            SidePanel::Import
                        };
                        view.notice.clear();
                        cx.notify();
                    })),
                )
                .child(
                    button("stock-open", "Label stock", view.panel == SidePanel::Stock)
                        .on_click(cx.listener(|view, _, _, cx| view.open_stock(cx))),
                )
                .child(
                    button("sheet-open", "Sheet PDF", view.panel == SidePanel::Sheet)
                        .on_click(cx.listener(|view, _, _, cx| view.open_sheet(cx))),
                )
                .child(
                    button("batch-open", "Batch PDF", view.panel == SidePanel::Batch)
                        .on_click(cx.listener(|view, _, _, cx| view.open_batch(cx))),
                )
                .child(
                    button("new-label-open", "Blank label", false).on_click(cx.listener(
                        |view, _, _, cx| {
                            view.panel = if view.panel == SidePanel::NewLabel {
                                SidePanel::Inspector
                            } else {
                                SidePanel::NewLabel
                            };
                            view.notice.clear();
                            cx.notify();
                        },
                    )),
                ),
        )
}

pub fn catalog(view: &Desktop, cx: &mut Context<Desktop>) -> impl IntoElement {
    let selection = view.studio.editor.selection();
    let hidden = view.studio.hidden_layers();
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
                    if hidden.contains(&el.id) {
                        "Conditional · Hidden"
                    } else if el.show_when.is_some() {
                        "Conditional · Visible"
                    } else {
                        el.content.expression().map_or("Layer", |_| "Binding")
                    }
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
            let active = matches!(&target, SearchTarget::Element(id) if selection.contains(id));
            let details: String = detail.chars().take(65).collect();
            button(("layer", index), title, active)
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(rgb(MUTED))
                        .overflow_hidden()
                        .child(details),
                )
                .on_click(
                    cx.listener(move |view, event: &gpui::ClickEvent, _, cx| match &target {
                        SearchTarget::Element(id) => {
                            view.panel = SidePanel::Inspector;
                            view.ui.output = false;
                            view.ui
                                .inspector_scroll
                                .set_offset(gpui::point(px(0.), px(0.)));
                            view.select(Some(id), event.modifiers().shift, cx);
                        }
                        SearchTarget::Variable(name) => {
                            view.panel = SidePanel::Inspector;
                            view.notice = format!("Variable · {name}");
                            cx.notify();
                        }
                        SearchTarget::Document => {
                            view.notice = format!("Stock · {}", view.studio.editor.template().name);
                            cx.notify();
                        }
                    }),
                )
        });
    div()
        .id("catalog-scroll")
        .overflow_y_scroll()
        .min_h(px(0.))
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
                                view.studio.is_imported(),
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
                .when_some(
                    view.studio.blank_source().map(str::to_owned),
                    |panel, source| {
                        panel.child(
                            button("blank-draft", "Blank draft", view.studio.is_blank())
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(rgb(MUTED))
                                        .child(source),
                                )
                                .on_click(cx.listener(|view, _, _, cx| view.open_blank(cx))),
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
                .pb(px(8.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(eyebrow("ADD LAYER"))
                .child(
                    div().flex().flex_wrap().gap(px(4.0)).children(
                        InsertKind::ALL
                            .into_iter()
                            .enumerate()
                            .map(|(index, kind)| {
                                button(("add-layer", index), kind.title(), false).on_click(
                                    cx.listener(move |view, _, _, cx| {
                                        view.panel = SidePanel::Inspector;
                                        view.edit(cx, |studio| studio.insert(kind));
                                    }),
                                )
                            }),
                    ),
                ),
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
                .min_h(px(130.))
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
    let linked = !view.studio.btw_choices().is_empty();
    let bound = view.bound_input().filter(|_| !linked);
    let count = view.studio.editor.selection().len();
    let group = view.studio.editor.selected_group();
    let locked = view.studio.editor.has_locked_selection();
    let props = if count == 0 {
        div()
            .text_color(rgb(MUTED))
            .text_size(px(11.0))
            .child("Select a layer to edit it. Shift-click to select several.")
    } else {
        let fields: Vec<_> = if locked {
            view.studio
                .properties()
                .into_iter()
                .map(|(property, value)| {
                    div()
                        .w(px(148.0))
                        .overflow_hidden()
                        .child(eyebrow(property.label()))
                        .child(div().text_size(px(12.0)).child(value))
                })
                .collect()
        } else {
            view.properties
                .iter()
                .map(|(property, input)| {
                    div()
                        .w(px(
                            if matches!(
                                property,
                                Property::Binding
                                    | Property::MatrixGrid
                                    | Property::ShowWhen
                                    | Property::Emphasize
                                    | Property::RunText(_)
                                    | Property::Expression
                                    | Property::RepeatTable
                                    | Property::RepeatCondition
                                    | Property::RepeatColumns
                            ) {
                                300.0
                            } else {
                                148.0
                            },
                        ))
                        .min_w(px(0.0))
                        .child(label(property.label(), input.clone()))
                })
                .collect()
        };
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.0))
            .when(count > 1, |panel| {
                panel.child(
                    div()
                        .w_full()
                        .text_size(px(11.0))
                        .text_color(rgb(BLUE))
                        .child(group.map_or_else(
                            || format!("{count} layers selected"),
                            |name| format!("{name} · {count} layers"),
                        )),
                )
            })
            .children(fields)
            .when(view.studio.can_embed_text_font(), |panel| {
                panel
                    .child(label("Rich text · font file", view.text_font.clone()))
                    .child(
                        button("embed-text-font", "Embed font", false)
                            .on_click(cx.listener(|view, _, _, cx| view.embed_text_font(cx))),
                    )
            })
            .children(
                view.studio
                    .style_slots()
                    .into_iter()
                    .enumerate()
                    .map(|(index, slot)| {
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(MUTED))
                                    .child(slot.title()),
                            )
                            .child(button(("copy-style", index), "Copy", false).on_click(
                                cx.listener(move |view, _, _, cx| {
                                    view.edit(cx, |studio| studio.copy_style(slot))
                                }),
                            ))
                            .when(!locked && view.studio.has_copied_style(), |row| {
                                row.child(button(("apply-style", index), "Apply", false).on_click(
                                    cx.listener(move |view, _, _, cx| {
                                        view.edit(cx, |studio| studio.apply_style(slot))
                                    }),
                                ))
                            })
                    }),
            )
            .child(
                button(
                    "lock-layers",
                    if locked {
                        "Unlock layers"
                    } else {
                        "Lock layers"
                    },
                    locked,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.edit(cx, |s| Ok(s.editor.set_selection_locked(!locked)?))
                })),
            )
            .child(
                button("duplicate-layer", "Duplicate", false).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.edit(cx, |studio| Ok(studio.editor.duplicate_selection()?))
                    },
                )),
            )
            .when(!locked, |panel| {
                panel.child(
                    button("layer-back", "Send to back", false).on_click(cx.listener(
                        |view, _, _, cx| {
                            view.edit(cx, |studio| {
                                Ok(studio.editor.stack_selection(LayerOrder::Back)?)
                            })
                        },
                    )),
                )
            })
            .when(!locked, |panel| {
                panel.child(
                    button("layer-front", "Bring to front", false).on_click(cx.listener(
                        |view, _, _, cx| {
                            view.edit(cx, |studio| {
                                Ok(studio.editor.stack_selection(LayerOrder::Front)?)
                            })
                        },
                    )),
                )
            })
            .when(!locked, |panel| {
                panel.child(
                    button("turn-layers", "Rotate 90°", false).on_click(cx.listener(
                        |view, _, _, cx| {
                            view.edit(cx, |studio| Ok(studio.editor.turn_selection()?))
                        },
                    )),
                )
            })
            .when(count > 1, |panel| {
                panel
                    .when(!locked, |panel| {
                        panel.children(LayerAlignment::CONTROLS.into_iter().enumerate().map(
                            |(index, (axis, mode, title))| {
                                button(("align-layer", index), title, false).on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.edit(cx, |s| Ok(s.editor.align_layers(axis, mode)?))
                                    },
                                ))
                            },
                        ))
                    })
                    .when(group.is_some(), |panel| {
                        panel.child(button("ungroup-layers", "Ungroup", false).on_click(
                            cx.listener(|view, _, _, cx| {
                                view.edit(cx, |s| Ok(s.editor.ungroup_selection()?))
                            }),
                        ))
                    })
                    .when(group.is_none(), |panel| {
                        panel.child(button("group-layers", "Group", false).on_click(cx.listener(
                            |view, _, _, cx| view.edit(cx, |s| Ok(s.editor.group_selection()?)),
                        )))
                    })
            })
            .when(!locked, |panel| {
                panel.child(
                    button("remove-layer", "Remove layer", false).on_click(cx.listener(
                        |view, _, _, cx| {
                            view.edit(cx, |studio| Ok(studio.editor.delete_selection()?))
                        },
                    )),
                )
            })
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
                .track_scroll(&view.ui.inspector_scroll)
                .overflow_y_scroll()
                .flex_1()
                .min_h(px(0.))
                .p(px(11.0))
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(heading("EDIT", "Inspector"))
                .when_some(bound, |panel, (name, input)| {
                    panel.child(label(format!("Field · {name}"), input.clone()))
                })
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Layer properties"),
                )
                .child(props)
                .child(label(
                    "Canvas guide (mm) · not printed",
                    view.guide_position.clone(),
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(4.0))
                        .children(
                            [
                                ("guide-x", "Add X", editor::Axis::X),
                                ("guide-y", "Add Y", editor::Axis::Y),
                            ]
                            .into_iter()
                            .map(|(id, title, axis)| {
                                button(id, title, false).on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        let text = view.guide_position.read(cx).text().to_owned();
                                        view.edit(cx, |s| s.add_guide(axis, &text));
                                    },
                                ))
                            }),
                        )
                        .child(button("guides-clear", "Clear guides", false).on_click(
                            cx.listener(|view, _, _, cx| {
                                view.studio.editor.clear_guides();
                                cx.notify();
                            }),
                        )),
                )
                .children(view.studio.editor.layout_guides().iter().map(|guide| {
                    div().text_color(rgb(MUTED)).child(format!(
                        "{:?} · {} mm",
                        guide.axis,
                        guide.coordinate.mm()
                    ))
                }))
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
                        .when(!linked, |panel| {
                            panel.child(
                                button(
                                    "save-defaults",
                                    if view.studio.save_defaults {
                                        "Draft defaults"
                                    } else {
                                        "Preview only"
                                    },
                                    view.studio.save_defaults,
                                )
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.studio.save_defaults = !view.studio.save_defaults;
                                        cx.notify();
                                    },
                                )),
                            )
                        }),
                )
                .when(view.studio.is_btw_form(), |panel| {
                    panel.child(crate::everyday::sources::panel(view, cx))
                })
                .child(div().flex().child(
                    button("add-variable-open", "Add variable", view.adding_variable).on_click(
                        cx.listener(|view, _, _, cx| {
                            view.adding_variable = !view.adding_variable;
                            cx.notify();
                        }),
                    ),
                ))
                .when(view.adding_variable, |panel| {
                    panel.child(add_variable(view, cx))
                })
                .child(
                    div().flex().flex_wrap().gap(px(6.0)).children(
                        view.variables
                            .iter()
                            .filter(|(name, _)| bound.is_none_or(|(n, _)| n != name))
                            .map(|(name, input)| {
                                if linked {
                                    div().w_full().child(format!(
                                        "{name} · {}",
                                        view.studio.variable_text(name)
                                    ))
                                } else {
                                    div().w(px(148.0)).child(label(name.clone(), input.clone()))
                                }
                            }),
                    ),
                )
                .children(
                    view.studio
                        .editor
                        .template()
                        .variables
                        .iter()
                        .filter(|(_, variable)| variable.kind == ir::ValueType::LookupTable)
                        .map(|(name, _)| {
                            let rows = view.studio.variable_text(name);
                            div().text_color(rgb(MUTED)).child(if rows.is_empty() {
                                format!("{name} · Lookup table · Load a preview record")
                            } else {
                                format!("{name} · Lookup table · {rows} · Preview only")
                            })
                        }),
                )
                .when(!view.studio.editor.preview_record().is_empty(), |panel| {
                    panel.child(
                        button("clear-preview", "Clear preview data", false).on_click(cx.listener(
                            |view, _, _, cx| {
                                view.edit(cx, |studio| studio.load_preview_data(b"{}"));
                            },
                        )),
                    )
                })
                .child(crate::presentation::render(view, cx)),
        )
}

fn add_variable(view: &Desktop, cx: &mut Context<Desktop>) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(label("Field name", view.variable_name.clone()))
        .child(eyebrow("FIELD TYPE"))
        .child(div().flex().flex_wrap().gap(px(4.0)).children(
            VARIABLE_TYPES.into_iter().enumerate().map(|(index, kind)| {
                button(
                    ("field-type", index),
                    editor::studio::variable_type_title(kind),
                    view.variable_kind == kind,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.variable_kind = kind;
                    cx.notify();
                }))
            }),
        ))
        .child(
            div().flex().child(
                primary("add-variable", "Create variable")
                    .on_click(cx.listener(|view, _, _, cx| view.add_variable(cx))),
            ),
        )
}

pub fn outputs(view: &Desktop, cx: &mut Context<Desktop>) -> impl IntoElement {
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
    let blocker = view.print_blocker();
    let print_enabled = !view.busy && blocker.is_none();
    div()
        .id("outputs-scroll")
        .bg(rgb(SURFACE))
        .w(px(353.))
        .flex_shrink_0()
        .min_h(px(0.0))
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
        .child(
            div()
                .flex()
                .flex_col()
                .min_h(px(100.0))
                .bg(rgb(0xf0f4f9))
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
                        .text_color(rgb(0x335920))
                        .whitespace_nowrap()
                        .children(content.lines().map(|line| div().child(line.to_owned()))),
                ),
        )
        .children(
            view.artifact
                .iter()
                .flat_map(|a| &a.diagnostics)
                .filter(|d| d.severity != Severity::Info)
                .map(diagnostic),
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
        .child(heading("TEST PRINT", "One label · Direct to printer"))
        .when_some(blocker, |panel, reason| {
            panel.child(div().text_color(rgb(0x854400)).child(reason))
        })
        .when(view.ui.print_status.is_some() && !view.busy, |panel| {
            panel.child(
                button("checked-test", "I checked the printer", false).on_click(cx.listener(
                    |v, _, _, cx| {
                        v.ui.print_status = None;
                        v.notice.clear();
                        cx.notify();
                    },
                )),
            )
        })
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
            "Open .btw files directly, or import printer captures, SVG, PDF and other label layouts."
        ))
        .child(label("Label or preview record path",view.input.clone()))
        .child(label("Source / output DPI",view.dpi_field.clone()))
        .child(label("Capture token mapping",view.tokens.clone()))
        .child(label(".nlbl fallback capture",view.fallback.clone()))
        .child(label("Import mapping · optional JSON",view.mappings.clone()))
        .child(label("Linked SVG image reference",view.png_reference.clone()))
        .child(label("Replacement PNG · optional local file",view.png_path.clone()))
        .child(primary("import-run",if view.studio.imported_source().is_some() { "Replace imported draft" } else { "Import into draft" }).when(view.busy,|button| button.opacity(0.45))
            .on_click(cx.listener(|view,_,_,cx| view.request(crate::documents::Action::Import,cx))))
        .child(button("load-preview", "Load typed JSON as preview data", false)
            .when(view.busy, |button| button.opacity(0.45))
            .on_click(cx.listener(|view, _, _, cx| view.load_preview_data(cx))))
        .child(button("insert-artwork", "Insert SVG artwork into current label", false)
            .when(view.busy, |button| button.opacity(0.45))
            .on_click(cx.listener(|view, _, _, cx| view.insert_artwork(cx))))
        .child(div().text_color(rgb(MUTED)).text_size(px(11.0)).child(
            "For .btw files, review fonts and layout before opening. A mapping file can supply field names and font choices. Save label creates an editable .vpack copy."
        ))
        .child(heading("RESULT","Import diagnostics"))
        .children(view.import_error.iter().map(|message| {
            div().p(px(6.0)).text_size(px(11.0)).text_color(rgb(0x854400)).child(message.clone())
        }))
        .when(view.import_error.is_none(), |panel| panel.child(
            div().flex().flex_col().gap(px(6.0)).children(view.studio.editor.import_diagnostics().iter().map(diagnostic))
        ))
}

pub fn new_label(view: &Desktop, cx: &mut Context<Desktop>) -> impl IntoElement {
    let unit = if view.label_unit == Unit::Mm {
        "mm"
    } else {
        "in"
    };
    div()
        .id("new-label-panel")
        .w(px(353.0))
        .flex_shrink_0()
        .overflow_y_scroll()
        .bg(rgb(SURFACE))
        .border_l_1()
        .border_color(rgb(BORDER))
        .p(px(11.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(heading("DESIGN", "New blank label"))
        .child(label("Label name", view.label_name.clone()))
        .child(eyebrow("UNITS"))
        .child(
            div().flex().gap(px(5.0)).children(
                [(Unit::Mm, "Millimetres"), (Unit::In, "Inches")]
                    .into_iter()
                    .map(|(unit, title)| {
                        button(title, title, view.label_unit == unit).on_click(
                            cx.listener(move |view, _, _, cx| view.set_label_unit(unit, cx)),
                        )
                    }),
            ),
        )
        .child(label(format!("Width ({unit})"), view.label_width.clone()))
        .child(label(format!("Height ({unit})"), view.label_height.clone()))
        .when(view.studio.blank_source().is_some(), |panel| {
            panel.child(
                div().text_color(rgb(MUTED)).text_size(px(11.0)).child(
                    "This replaces the previous blank draft. Save that draft first to keep it.",
                ),
            )
        })
        .child(primary("create-label", "Create label").on_click(
            cx.listener(|view, _, _, cx| view.request(crate::documents::Action::Blank, cx)),
        ))
}

fn diagnostic(item: &Diagnostic) -> Div {
    let tone = match item.severity {
        Severity::Warning => "WARNING",
        Severity::Unsupported => "UNSUPPORTED",
        Severity::Info => "INFO",
    };
    div()
        .p(px(6.0))
        .border_l_1()
        .border_color(rgb(ACCENT))
        .bg(rgb(0xfff4de))
        .text_size(px(11.0))
        .child(
            div()
                .font_family("monospace")
                .text_color(rgb(0x875009))
                .child(format!("{tone} · {}", item.location)),
        )
        .child(item.message.clone())
}

pub(crate) fn label(
    title: impl Into<SharedString>,
    control: gpui::Entity<crate::input::InputLine>,
) -> Div {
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
                .text_color(rgb(0x875009))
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
