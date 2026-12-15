//! Job inputs outlive the review, but generated records and PDFs never outlive edits.
use editor::studio::list::{SerialInput, SerialRoles};

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Job {
    original: State,
    roles: RwSignal<SerialRoles>,
    rows: RwSignal<Vec<SerialInput>>,
    current: RwSignal<usize>,
    error: Status,
    dirty: RwSignal<bool>,
    pub(super) editing: RwSignal<bool>,
    pub(super) working: RwSignal<Option<ArcRwSignal<List>>>,
    pub(super) review: RwSignal<Option<Review>>,
}

impl Job {
    pub(super) fn new(
        original: State,
        working: RwSignal<Option<ArcRwSignal<List>>>,
        dirty: RwSignal<bool>,
    ) -> Option<Self> {
        original.with_untracked(|s| {
            if !s.is_imported()
                || s.editor
                    .template()
                    .variables
                    .values()
                    .filter(|f| f.kind == ValueType::Integer)
                    .count()
                    < 2
            {
                return None;
            }
            Some(Self {
                original,
                working,
                dirty,
                roles: RwSignal::new(s.serial_roles().unwrap_or_else(|| SerialRoles {
                    ordinal: String::new(),
                    total: String::new(),
                    parts: None,
                })),
                rows: RwSignal::new(Vec::new()),
                current: RwSignal::new(0),
                error: Status::new(None),
                editing: RwSignal::new(false),
                review: RwSignal::new(None),
            })
        })
    }

    fn add(self) {
        let i = self.rows.with_untracked(Vec::len);
        if i >= 4096 {
            self.error
                .set(Some("A job can have at most 4096 labels.".into()));
            return;
        }
        let roles = self.roles.get_untracked();
        if roles.ordinal.is_empty() || roles.total.is_empty() || roles.ordinal == roles.total {
            self.error
                .set(Some("Choose different number and total fields.".into()));
            return;
        }
        if roles.parts.is_none()
            && self
                .original
                .with_untracked(|s| s.editor.template().variables.len() > 2)
        {
            self.error.set(Some(
                "Choose a parts field for per-record numbering, or open a completed list.".into(),
            ));
            return;
        }
        let record = self.original.with_untracked(|s| {
            s.editor
                .template()
                .variables
                .keys()
                .filter(|k| {
                    *k != &roles.ordinal && *k != &roles.total && Some(*k) != roles.parts.as_ref()
                })
                .map(|key| (key.clone(), String::new()))
                .collect()
        });
        self.error.set(None);
        self.rows.update(|rows| {
            rows.push(SerialInput {
                record,
                ..Default::default()
            })
        });
        self.current.set(i);
        focus("job-count".into());
    }

    fn boxes(self, i: usize) {
        let result = self.rows.try_update(|rows| {
            let other: usize = rows
                .iter()
                .enumerate()
                .filter(|(n, _)| *n != i)
                .map(|(_, r)| r.parts.len())
                .sum();
            let card = &mut rows[i];
            let Some(n) = card
                .count
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=4096 - other).contains(n))
            else {
                return Some(
                    "Enter a positive box count. Limit: 4096 labels across all records.".into(),
                );
            };
            if card.parts.iter().skip(n).any(|p| !p.is_empty()) {
                return Some("Clear parts values for the removed boxes first.".into());
            }
            card.parts.resize(n, String::new());
            None
        });
        self.error.set(result.flatten());
    }

    fn check(self) {
        let result = self.original.with_untracked(|s| {
            self.rows
                .with_untracked(|rows| List::numbered(s, &self.roles.get_untracked(), rows))
        });
        match result {
            Ok((list, pages, pdf)) => {
                self.error.set(None);
                self.review.set(Some((pages, pdf)));
                self.working.set(Some(ArcRwSignal::new(list)));
                focus("list-review".into());
            }
            Err(e) => self.error.set(Some(e)),
        }
    }

    fn role(self, i: usize, label: &'static str) -> impl IntoView {
        let kind = if i == 2 {
            ValueType::Text
        } else {
            ValueType::Integer
        };
        let keys = self.original.with_untracked(|s| {
            s.editor
                .template()
                .variables
                .iter()
                .filter(|(_, v)| v.kind == kind)
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>()
        });
        view! {
            <label>{label}
                <select on:change=move |e|{
                    let key=event_target_value(&e);
                    self.roles.update(|r|match i {
                        0=>r.ordinal=key,1=>r.total=key,_=>r.parts=(!key.is_empty()).then_some(key),
                    });
                }>
                    <option value="">{if i==2 {"No parts"}else{"Choose a field"}}</option>
                    {keys.into_iter().map(|key|{
                        let label = key.clone();
                        view!{<option value=key>{label}</option>}
                    }).collect_view()}
                </select>
            </label>
        }
    }

    fn setup(self) -> impl IntoView {
        let hint = self.original.with_untracked(Studio::serial_roles);
        view! {
            <p>"Start at 1. For boxes, use a parts field to restart numbering for each record."</p>
            {if let Some(r)=hint {
                role_summary(&r).into_any()
            }else{
                view! {
                    {self.role(0,"Number field")}
                    {self.role(1,"Total field")}
                    {self.role(2,"Parts field · optional")}
                }.into_any()
            }}
            <button class="primary finish" on:click=move |_|self.add()>"Enter job details"</button>
        }
    }

    fn edit(self, i: usize, f: impl FnOnce(&mut SerialInput)) {
        // Keep the focused input mounted while typing. Only structural edits rebuild a card.
        self.rows.update_untracked(|rows| f(&mut rows[i]));
        self.dirty.set(true);
        self.error.set(None);
    }

    fn card(self, i: usize, card: &SerialInput, len: usize) -> impl IntoView + use<> {
        let roles = self.roles.get_untracked();
        let parts = roles.parts.is_some();
        view! {
            {role_summary(&roles)}
            {parts.then(||view!{
                <h3>{format!("Record {} of {len} · restart at 1",i+1)}</h3>
                <div class="action-row">
                    {(i>0).then(||view!{<button on:click=move |_|self.current.set(i-1)>"Previous record"</button>})}
                    {(i+1<len).then(||view!{<button on:click=move |_|self.current.set(i+1)>"Next record"</button>})}
                    <button on:click=move |_|self.add()>"Add record"</button>
                    {(len>1).then(||view!{<button on:click=move |_|{
                        self.current.set(i.saturating_sub(1));
                        self.rows.update(|rows|{rows.remove(i);});
                        self.error.set(None);
                    }>"Remove record"</button>})}
                </div>
            })}
            {card.record.iter().map(|(name,value)|{
                let key=name.clone();
                view! {
                    <label>{name.clone()}<input autocomplete="off" prop:value=value.clone()
                        on:input=move |e|self.edit(i,|r|{r.record.insert(key.clone(),event_target_value(&e));})/></label>
                }
            }).collect_view()}
            <label>{if parts {"Boxes in this record"}else{"Labels in this job"}}
                <input id="job-count" inputmode="numeric" autocomplete="off" placeholder="Positive whole number"
                    prop:value=card.count.clone() on:input=move |e|self.edit(i,|r|r.count=event_target_value(&e))/>
            </label>
            {parts.then(||view!{<button on:click=move |_|self.boxes(i)>"Set up boxes"</button>})}
            {card.parts.iter().enumerate().map(|(n,value)|view!{
                <label>{format!("Box {} · parts",n+1)}
                    <input autocomplete="off" prop:value=value.clone()
                        on:input=move |e|self.edit(i,|r|r.parts[n]=event_target_value(&e))/>
                </label>
            }).collect_view()}
            <button class="primary finish" on:click=move |_|self.check()>"Review numbered labels"</button>
        }
    }

    pub(super) fn panel(self) -> impl IntoView {
        view! {
            <div class="local-sets">
                <h3>"Number labels · up to 4096"</h3>
                {move ||self.rows.with(|rows|{
                    let i=self.current.get();
                    match rows.get(i) {
                        Some(card)=>self.card(i,card,rows.len()).into_any(),
                        None=>self.setup().into_any(),
                    }
                })}
                <p role="alert" class="problem">{move ||self.error.get()}</p>
            </div>
        }
    }
}

fn role_summary(roles: &SerialRoles) -> impl IntoView + use<> {
    let parts = roles
        .parts
        .as_ref()
        .map_or(String::new(), |p| format!(" · Parts: {p}"));
    view! {<p>{format!("Number: {} · Total: {}{parts}",roles.ordinal,roles.total)}</p>}
}
