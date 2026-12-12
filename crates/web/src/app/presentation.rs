use editor::PresentationEdit as Edit;
use ir::{FormField, OperatorForm};
use leptos::prelude::*;

use super::{State, Status, mutate};

pub(super) fn panel(studio: State, status: Status) -> impl IntoView {
    let snapshot = Memo::new(move |_| {
        studio.with(|s| {
            let t = s.editor.template();
            (
                s.source.clone(),
                t.operator_form.clone(),
                t.variables.keys().cloned().collect::<Vec<_>>(),
            )
        })
    });
    view! {
        <details class="inspector-section">
            <summary>"Operator presentation"</summary>
            <p class="muted small">"Display labels only. Select Edit to change a field."</p>
            {move || {
                let (_, form, variables) = snapshot.get();
                controls(studio, status, form, variables)
            }}
        </details>
    }
}

fn controls(
    studio: State,
    status: Status,
    form: Option<OperatorForm>,
    variables: Vec<String>,
) -> impl IntoView {
    let title = RwSignal::new(form.as_ref().map(|f| f.title.clone()).unwrap_or_default());
    let index = RwSignal::new(None::<usize>);
    let variable = RwSignal::new(String::new());
    let label = RwSignal::new(String::new());
    let apply = move |edit| mutate(studio, status, |s| Ok(s.editor.edit_presentation(edit)?));
    let reset = move || {
        index.set(None);
        variable.set(String::new());
        label.set(String::new());
    };
    let exists = form.is_some();
    let fields = form.map(|f| f.fields).unwrap_or_default();
    let count = fields.len();
    let empty = variables.is_empty();
    view! {
        <label>"Presentation title"
            <input prop:value=move || title.get() on:input=move |e| title.set(event_target_value(&e)) />
        </label>
        {exists.then(|| view! {
            <button on:click=move |_| apply(Edit::Rename(title.get_untracked()))>"Save title"</button>
        })}
        <ol>{fields.into_iter().enumerate().map(|(i, field)| {
            let caption = format!("{} · {}", field.label, field.variable);
            view! {
                <li>
                    <div>{caption}</div>
                    <div role="group" aria-label=format!("Field {}", i + 1)>
                        <button aria-pressed=move || (index.get() == Some(i)).to_string() on:click=move |_| {
                            index.set(Some(i));
                            variable.set(field.variable.clone());
                            label.set(field.label.clone());
                        }>"Edit"</button>
                        <button disabled={i == 0} on:click=move |_| apply(Edit::Move {from:i, to:i.saturating_sub(1)})>"Up"</button>
                        <button disabled={i + 1 == count} on:click=move |_| apply(Edit::Move {from:i, to:i+1})>"Down"</button>
                        {(count > 1).then(|| view! {
                            <button on:click=move |_| apply(Edit::Delete(i))>"Delete"</button>
                        })}
                    </div>
                </li>
            }
        }).collect_view()}</ol>
        {if empty {
            view! { <p>"Add a variable under Variable data first."</p> }.into_any()
        } else {
            view! {
                <label>"Existing variable"
                    <select prop:value=move || variable.get() on:change=move |e| variable.set(event_target_value(&e))>
                        <option value="" disabled selected=move || variable.get().is_empty()>"Choose variable"</option>
                        {variables.into_iter().map(|name| view! {
                            <option value=name.clone()>{name.clone()}</option>
                        }).collect_view()}
                    </select>
                </label>
                <label>"Display label"
                    <input prop:value=move || label.get() on:input=move |e| label.set(event_target_value(&e)) />
                </label>
                <button disabled=move || variable.get().is_empty() on:click=move |_| apply(Edit::Save {
                    title: title.get_untracked(), index: index.get_untracked(),
                    field: FormField {variable: variable.get_untracked(), label: label.get_untracked()},
                })>{move || if index.get().is_some() {"Update field"} else if exists {"Add field"} else {"Create presentation"}}</button>
                <button on:click=move |_| reset()>"Clear field"</button>
            }.into_any()
        }}
        {exists.then(|| view! {
            <button on:click=move |_| apply(Edit::Remove)>"Remove presentation"</button>
        })}
    }
}
