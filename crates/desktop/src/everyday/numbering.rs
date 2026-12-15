//! Keep entry fields outside the label. Only a validated job enters list review.
use std::collections::BTreeMap;

use editor::studio::{
    Studio,
    list::{SerialInput, SerialRoles},
};
use gpui::{Context, Div, Entity, Window, div, prelude::*, px, rgb};
use ir::ValueType;

use super::{
    Desktop, SURFACE, action, column, dark, gold, hint, list::WorkingList, panels, row, title,
};
use crate::input::InputLine;

type Line = Entity<InputLine>;

struct Card {
    count: Line,
    record: BTreeMap<String, Line>,
    parts: Vec<Line>,
}

fn line(placeholder: &'static str, cx: &mut Context<Desktop>) -> Line {
    cx.new(|cx| InputLine::new(String::new(), placeholder, cx))
}

impl Card {
    fn read(&self, cx: &Context<Desktop>) -> SerialInput {
        let text = |input: &Line| input.read(cx).text().to_owned();
        SerialInput {
            count: text(&self.count),
            record: self
                .record
                .iter()
                .map(|(k, v)| (k.clone(), text(v)))
                .collect(),
            parts: self.parts.iter().map(text).collect(),
        }
    }
}

pub(crate) struct Job {
    roles: SerialRoles,
    cards: Vec<Card>,
    current: usize,
    pub(super) error: String,
}

pub(super) fn open(v: &mut Desktop, w: &mut Window, cx: &mut Context<Desktop>) {
    if v.busy {
        return;
    }
    let fields = &v.studio.editor.template().variables;
    if !v.studio.is_imported()
        || fields
            .values()
            .filter(|f| f.kind == ValueType::Integer)
            .count()
            < 2
    {
        v.choose_list(cx);
        return;
    }
    v.numbering = Some(Job {
        roles: v.studio.serial_roles().unwrap_or_else(|| SerialRoles {
            ordinal: String::new(),
            total: String::new(),
            parts: None,
        }),
        cards: Vec::new(),
        current: 0,
        error: String::new(),
    });
    v.focus.focus(w);
    cx.notify();
}

impl Job {
    fn add(&mut self, studio: &Studio, cx: &mut Context<Desktop>) {
        if self.cards.len() >= 4096 {
            self.error = "A job can have at most 4096 labels.".into();
            return;
        }
        let roles = &self.roles;
        if roles.parts.is_none() && studio.editor.template().variables.len() > 2 {
            self.error =
                "Choose a parts field for per-record numbering, or open a completed list.".into();
            return;
        }
        let record = studio
            .editor
            .template()
            .variables
            .keys()
            .filter(|k| {
                *k != &roles.ordinal && *k != &roles.total && Some(*k) != roles.parts.as_ref()
            })
            .map(|k| {
                (
                    k.clone(),
                    line("Value repeated on this record’s labels", cx),
                )
            })
            .collect();
        self.current = self.cards.len();
        self.cards.push(Card {
            count: line("Positive whole number", cx),
            record,
            parts: Vec::new(),
        });
    }

    fn boxes(&mut self, cx: &mut Context<Desktop>) {
        let other: usize = self
            .cards
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != self.current)
            .map(|(_, r)| r.parts.len())
            .sum();
        let card = &mut self.cards[self.current];
        // Bound the number of input controls. Studio validates the raw count again.
        let Some(n) = card
            .count
            .read(cx)
            .text()
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=4096 - other).contains(n))
        else {
            self.error =
                "Enter a positive box count. Limit: 4096 labels across all records.".into();
            return;
        };
        if card
            .parts
            .iter()
            .skip(n)
            .any(|p| !p.read(cx).text().is_empty())
        {
            self.error = "Clear parts values for the removed boxes first.".into();
            return;
        }
        card.parts.resize_with(n, || line("Parts for this box", cx));
    }
}

fn change(
    cx: &Context<Desktop>,
    f: impl Fn(&mut Job, &Studio, &mut Context<Desktop>) + 'static,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
    cx.listener(move |v, _, w, cx| {
        if let Some(job) = &mut v.numbering {
            job.error.clear();
            f(job, &v.studio, cx);
            v.focus.focus(w);
            cx.notify();
        }
    })
}

fn review(v: &mut Desktop, w: &mut Window, cx: &mut Context<Desktop>) {
    let Some(job) = &mut v.numbering else { return };
    let rows = job
        .cards
        .iter()
        .map(|card| card.read(cx))
        .collect::<Vec<_>>();
    let result = v
        .studio
        .serial_list(&job.roles, &rows)
        .map_err(|e| e.to_string())
        .and_then(|records| {
            WorkingList::new("Numbered labels".into(), records, &v.studio, None, cx)
        });
    match result {
        Ok(list) => {
            job.error.clear();
            v.list = Some(list);
            v.check_rows(w, cx);
        }
        Err(e) => job.error = e,
    }
    cx.notify();
}

fn setup(job: &Job, studio: &Studio, cx: &Context<Desktop>) -> Div {
    let mut form = column()
        .gap(px(12.))
        .child(
            action("manual-list", "Open a list from a file…").on_click(cx.listener(
                |v, _, _, cx| {
                    v.numbering = None;
                    v.choose_list(cx);
                },
            )),
        )
        .child(hint(
            "Choose CSV, TSV, JSON, flat XML or an XLSX file with one sheet and no formulas.",
        ))
        .child(title("Number labels for this job", 22.))
        .child(hint(
            "Start at 1. For boxes, choose a parts field to restart numbering for each record.",
        ));
    if studio.serial_roles().is_none() {
        for (i, label) in ["Number field", "Total field", "Parts field · optional"]
            .into_iter()
            .enumerate()
        {
            let mut options = row().flex_wrap();
            if i == 2 {
                options = options.child(
                    panels::button("no-parts", "No parts", job.roles.parts.is_none())
                        .on_click(change(cx, |j, _, _| j.roles.parts = None)),
                );
            }
            for (n, (key, def)) in studio.editor.template().variables.iter().enumerate() {
                if def.kind
                    != if i == 2 {
                        ValueType::Text
                    } else {
                        ValueType::Integer
                    }
                {
                    continue;
                }
                let active = match i {
                    0 => &job.roles.ordinal == key,
                    1 => &job.roles.total == key,
                    _ => job.roles.parts.as_ref() == Some(key),
                };
                let name = key.clone();
                options = options.child(panels::button((label, n), key.clone(), active).on_click(
                    change(cx, move |j, _, _| match i {
                        0 => j.roles.ordinal = name.clone(),
                        1 => j.roles.total = name.clone(),
                        _ => j.roles.parts = Some(name.clone()),
                    }),
                ));
            }
            form = form.child(hint(label)).child(options);
        }
    }
    form.child(
        gold("number", "Enter job details →").on_click(change(cx, |j, s, cx| {
            if j.roles.ordinal.is_empty()
                || j.roles.total.is_empty()
                || j.roles.ordinal == j.roles.total
            {
                j.error = "Choose different number and total fields.".into();
            } else {
                j.add(s, cx);
            }
        })),
    )
}

pub(super) fn panel(job: &Job, studio: &Studio, cx: &Context<Desktop>) -> Div {
    let roles = &job.roles;
    let mut body = column().gap(px(12.)).p(px(24.)).flex_shrink_0().child(hint(
        "Session only · up to 4096 labels. Your design and manual values are unchanged.",
    ));
    if job.cards.is_empty() {
        body = body.child(setup(job, studio, cx));
    }
    if !job.cards.is_empty() || studio.serial_roles().is_some() {
        body = body.child(hint(format!(
            "Number: {}   ·   Total: {}{}",
            roles.ordinal,
            roles.total,
            roles
                .parts
                .as_ref()
                .map_or(String::new(), |p| format!("   ·   Parts: {p}"))
        )));
    }
    if let Some(card) = job.cards.get(job.current) {
        let parts = roles.parts.is_some();
        if parts {
            body = body
                .child(title(
                    format!(
                        "Record {} of {} · restart at 1",
                        job.current + 1,
                        job.cards.len()
                    ),
                    20.,
                ))
                .child(
                    row()
                        .when(job.current > 0, |d| {
                            d.child(
                                action("prev-record", "Previous record")
                                    .on_click(change(cx, |j, _, _| j.current -= 1)),
                            )
                        })
                        .when(job.current + 1 < job.cards.len(), |d| {
                            d.child(
                                action("next-record", "Next record")
                                    .on_click(change(cx, |j, _, _| j.current += 1)),
                            )
                        })
                        .child(action("add-record", "Add record").on_click(change(cx, Job::add)))
                        .when(job.cards.len() > 1, |d| {
                            d.child(action("remove-record", "Remove record").on_click(change(
                                cx,
                                |j, _, _| {
                                    j.cards.remove(j.current);
                                    j.current = j.current.min(j.cards.len() - 1);
                                },
                            )))
                        }),
                );
        }
        for (key, input) in &card.record {
            body = body.child(title(key.clone(), 16.)).child(input.clone());
        }
        body = body
            .child(title(
                if parts {
                    "Boxes in this record"
                } else {
                    "Labels in this job"
                },
                16.,
            ))
            .child(card.count.clone());
        if parts {
            body = body.child(
                action("boxes", "Set up boxes").on_click(change(cx, |j, _, cx| j.boxes(cx))),
            );
            for (i, input) in card.parts.iter().enumerate() {
                body = body
                    .child(hint(format!("Box {} · parts", i + 1)))
                    .child(input.clone());
            }
        }
    }
    column()
        .size_full()
        .bg(rgb(SURFACE))
        .child(
            row()
                .bg(rgb(0x18212d))
                .text_color(rgb(SURFACE))
                .p(px(16.))
                .child(
                    dark("return-label", "← Back to label").on_click(cx.listener(|v, _, w, cx| {
                        v.numbering = None;
                        v.focus.focus(w);
                        cx.notify();
                    })),
                )
                .child(title("Use a list", 20.)),
        )
        .child(
            div()
                .id("numbering")
                .overflow_y_scroll()
                .flex_1()
                .min_h(px(0.))
                .child(body),
        )
        .when(!job.error.is_empty(), |d| {
            d.child(hint(job.error.clone()).p(px(12.)).text_color(rgb(0xa73524)))
        })
        .when(!job.cards.is_empty(), |d| {
            d.child(
                row().p(px(16.)).child(
                    gold("review-numbering", "Review numbered labels →")
                        .on_click(cx.listener(|v, _, w, cx| review(v, w, cx))),
                ),
            )
        })
}
