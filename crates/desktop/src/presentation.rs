use editor::PresentationEdit as Edit;
use gpui::{Context, Div, ElementId, Entity, SharedString, Stateful, div, prelude::*, px, rgb};
use ir::{FormField, OperatorForm, Template};

use crate::{
    app::{ACCENT, Desktop, MUTED},
    input::InputLine,
    panels::{button, label},
};

pub struct Panel {
    saved: Option<OperatorForm>,
    title: Entity<InputLine>,
    label: Entity<InputLine>,
    variable: String,
    index: Option<usize>,
}

impl Panel {
    fn new(t: &Template, cx: &mut Context<Desktop>) -> Self {
        let title = t
            .operator_form
            .as_ref()
            .map(|form| form.title.clone())
            .unwrap_or_default();
        Self {
            saved: t.operator_form.clone(),
            title: cx.new(|cx| InputLine::new(title, "Confirm carton", cx)),
            label: cx.new(|cx| InputLine::new(String::new(), "Order number", cx)),
            variable: String::new(),
            index: None,
        }
    }

    pub fn sync(&mut self, t: &Template, cx: &mut Context<Desktop>) {
        if self.saved != t.operator_form
            || (!self.variable.is_empty() && !t.variables.contains_key(&self.variable))
        {
            *self = Self::new(t, cx);
        }
    }

    fn select(&mut self, index: Option<usize>, cx: &mut Context<Desktop>) {
        let field = index.and_then(|i| self.saved.as_ref()?.fields.get(i));
        self.index = index;
        self.variable = field.map(|f| f.variable.clone()).unwrap_or_default();
        let text = field.map(|f| f.label.clone()).unwrap_or_default();
        self.label.update(cx, |input, cx| input.set_text(text, cx));
        cx.notify();
    }
}

fn control(id: impl Into<ElementId>, text: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    button(id, text, active)
        .focusable()
        .tab_stop(true)
        .focus(|style| style.border_color(rgb(ACCENT)))
}

fn apply(view: &mut Desktop, cx: &mut Context<Desktop>, edit: Edit) {
    view.edit(cx, |s| Ok(s.editor.edit_presentation(edit)?));
}

pub fn render(view: &Desktop, cx: &mut Context<Desktop>) -> Div {
    let mut section = div().flex().flex_col().gap(px(6.)).flex_shrink_0().child(
        control(
            "presentation",
            "Operator presentation",
            view.presentation.is_some(),
        )
        .on_click(cx.listener(|view, _, _, cx| {
            view.presentation = if view.presentation.is_some() {
                None
            } else {
                Some(Panel::new(view.studio.editor.template(), cx))
            };
            cx.notify();
        })),
    );
    let Some(panel) = &view.presentation else {
        return section;
    };
    let t = view.studio.editor.template();
    if t.variables.is_empty() {
        return section.child("Add a variable under Variable data first.");
    }
    section = section.child(label("Presentation title", panel.title.clone()));
    if let Some(form) = &t.operator_form {
        section = section.child(
            control("form-title", "Save title", false).on_click(cx.listener(|view, _, _, cx| {
                if let Some(panel) = &view.presentation {
                    let title = panel.title.read(cx).text().to_owned();
                    apply(view, cx, Edit::Rename(title));
                }
            })),
        );
        for (i, field) in form.fields.iter().enumerate() {
            let mut row = div().flex().gap(px(4.)).child(
                control(("form-edit", i), "Edit", panel.index == Some(i)).on_click(cx.listener(
                    move |view, _, _, cx| {
                        if let Some(panel) = &mut view.presentation {
                            panel.select(Some(i), cx);
                        }
                    },
                )),
            );
            if i > 0 {
                row = row.child(control(("form-up", i), "Up", false).on_click(
                    cx.listener(move |v, _, _, cx| apply(v, cx, Edit::Move { from: i, to: i - 1 })),
                ));
            }
            if i + 1 < form.fields.len() {
                row = row.child(control(("form-down", i), "Down", false).on_click(
                    cx.listener(move |v, _, _, cx| apply(v, cx, Edit::Move { from: i, to: i + 1 })),
                ));
            }
            if form.fields.len() > 1 {
                row = row.child(
                    control(("form-delete", i), "Delete", false)
                        .on_click(cx.listener(move |v, _, _, cx| apply(v, cx, Edit::Delete(i)))),
                );
            }
            section = section
                .child(format!("{}. {} · {}", i + 1, field.label, field.variable))
                .child(row);
        }
    }
    let mut picker = div().flex().flex_wrap().gap(px(4.));
    for (i, name) in t.variables.keys().enumerate() {
        let key = name.clone();
        picker = picker.child(
            control(("form-variable", i), name.clone(), *name == panel.variable).on_click(
                cx.listener(move |v, _, _, cx| {
                    if let Some(panel) = &mut v.presentation {
                        panel.variable.clone_from(&key);
                        cx.notify();
                    }
                }),
            ),
        );
    }
    let save = if panel.index.is_some() {
        "Update field"
    } else if panel.saved.is_some() {
        "Add field"
    } else {
        "Create presentation"
    };
    section
        .child(
            div()
                .text_color(rgb(MUTED))
                .child("Choose existing variable · display only"),
        )
        .child(picker)
        .child(label("Display label", panel.label.clone()))
        .child(
            div()
                .flex()
                .gap(px(4.))
                .child(
                    control("form-save", save, false).on_click(cx.listener(|view, _, _, cx| {
                        if let Some(p) = &view.presentation {
                            let edit = Edit::Save {
                                title: p.title.read(cx).text().to_owned(),
                                index: p.index,
                                field: FormField {
                                    variable: p.variable.clone(),
                                    label: p.label.read(cx).text().to_owned(),
                                },
                            };
                            apply(view, cx, edit);
                        }
                    })),
                )
                .child(
                    control("form-clear", "Clear field", false).on_click(cx.listener(
                        |view, _, _, cx| {
                            if let Some(panel) = &mut view.presentation {
                                panel.select(None, cx);
                            }
                        },
                    )),
                ),
        )
        .when(panel.saved.is_some(), |section| {
            section.child(
                control("form-remove", "Remove presentation", false)
                    .on_click(cx.listener(|v, _, _, cx| apply(v, cx, Edit::Remove))),
            )
        })
}
