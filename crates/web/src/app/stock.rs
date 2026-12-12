use editor::studio::stock::{STOCK_FEEDS, STOCK_ORIENTATIONS, StockField};
use leptos::prelude::*;

use super::{State, Status};
use crate::browser::mutate;

pub fn dialog(studio: State, status: Status, open: RwSignal<bool>) -> impl IntoView {
    let (stock, profile) = studio.with_untracked(|s| {
        let template = s.editor.template();
        (template.stock, template.stock_profile.unwrap_or_default())
    });
    let fields = StockField::ALL.map(|field| RwSignal::new(field.text(stock, profile)));
    let orientation = RwSignal::new(stock.orientation);
    let feed = RwSignal::new(profile.feed);
    let irregular = RwSignal::new(profile.irregular);
    let preprinted = RwSignal::new(profile.preprinted);

    view! {
        <div class="drawer-screen" on:click=move |_| open.set(false)></div>
        <form class="drawer" aria-label="Label stock" on:submit=move |event| {
            event.prevent_default();
            mutate(studio, status, |studio| {
                studio.configure_stock(
                    orientation.get_untracked(),
                    ir::StockProfile {
                        feed: feed.get_untracked(),
                        irregular: irregular.get_untracked(),
                        preprinted: preprinted.get_untracked(),
                        ..profile
                    },
                    |field| fields[field as usize].get_untracked(),
                )?;
                open.set(false);
                Ok(())
            });
        }>
            <div class="drawer-head">
                <div><span class="eyebrow">"STOCK"</span><h2>"Label stock"</h2></div>
                <button type="button" on:click=move |_| open.set(false)>"Close"</button>
            </div>
            <p class="muted">"Safe margins use the displayed orientation. Set an inset rectangle for irregular cuts or preprinted artwork."</p>
            <div class="property-grid">
                <label><span>"Orientation"</span><select on:change=move |event| {
                    if let Some((value, _)) = event_target_value(&event).parse::<usize>()
                        .ok().and_then(|index| STOCK_ORIENTATIONS.get(index)) {
                        orientation.set(*value);
                    }
                }>
                    {STOCK_ORIENTATIONS.into_iter().enumerate().map(|(index, (value, title))| view! {
                        <option value=index.to_string() selected={value == stock.orientation}>{title}</option>
                    }).collect_view()}
                </select></label>
                <label><span>"Feed"</span><select on:change=move |event| {
                    if let Some((value, _)) = event_target_value(&event).parse::<usize>()
                        .ok().and_then(|index| STOCK_FEEDS.get(index)) {
                        feed.set(*value);
                    }
                }>
                    {STOCK_FEEDS.into_iter().enumerate().map(|(index, (value, title))| view! {
                        <option value=index.to_string() selected={value == profile.feed}>{title}</option>
                    }).collect_view()}
                </select></label>
                {StockField::ALL.into_iter().zip(fields).map(|(field, value)| view! {
                    <label><span>{field.title()}</span>
                        <input required inputmode="decimal" prop:value=move || value.get()
                            on:input=move |event| value.set(event_target_value(&event)) />
                    </label>
                }).collect_view()}
            </div>
            <label class="check"><input type="checkbox" prop:checked=move || irregular.get()
                on:change=move |event| irregular.set(event_target_checked(&event)) />"Irregular cut"</label>
            <label class="check"><input type="checkbox" prop:checked=move || preprinted.get()
                on:change=move |event| preprinted.set(event_target_checked(&event)) />"Preprinted"</label>
            <p class="muted small">"The origin and signed offset move the artwork together. Configure the printer sensor separately."</p>
            <p class="import-error" role="status">{move || status.get()}</p>
            <button type="submit" class="primary">"Apply stock"</button>
        </form>
    }
}
