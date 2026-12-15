use std::sync::Arc;

use leptos::prelude::*;
use uuid::Uuid;
use web_sys::SubmitEvent;

use super::{
    browser::{job_status, new_request_key, order_review, quantity_key, station_header, storage},
    carton::JobState,
    connected::{
        Lookup, OperatorContext, PreviewState, Profile, Receipt, Recovery, Scan, Station, Status,
        Submission, can_start_next, rejected_preview,
    },
    identity, service,
};

pub fn app(profile: Profile, station: Station) -> impl IntoView {
    view! {
        <main class=profile.class()>
            {station_header(profile.title(), "Published labels only")}
            {identity::require(identity::STATION_SCOPE, move |actor| {
                authorized_station(profile, station, actor).into_any()
            })}
        </main>
    }
}

fn authorized_station(profile: Profile, station: Station, actor: Option<Uuid>) -> impl IntoView {
    let access = RwSignal::new(None);
    leptos::task::spawn_local(async move {
        let context = service::get::<OperatorContext>(&station.context()).await;
        access.set(Some(Recovery::open(station, actor, context, read_saved)));
    });
    move || match access.get() {
        None => view! { <p role="status">"Checking station access…"</p> }.into_any(),
        Some(Err(message)) => view! { <p role="alert">{message}</p> }.into_any(),
        Some(Ok((scope, saved))) => station_view(profile, scope, saved).into_any(),
    }
}

fn station_view(profile: Profile, scope: Recovery, saved: Option<Submission>) -> impl IntoView {
    let station = scope.station;
    let order_key = RwSignal::new(String::new());
    let lookup = RwSignal::new(None::<Arc<Lookup>>);
    let preview = RwSignal::new(PreviewState::Loading);
    let printer = RwSignal::new(String::new());
    let copies = RwSignal::new("1".to_owned());
    let issue = RwSignal::new(None::<String>);
    let lookup_issue = RwSignal::new(None::<String>);
    let pending = RwSignal::new(saved);
    let busy = RwSignal::new(false);
    let state = RwSignal::new(None::<(Uuid, JobState)>);
    let scan_input = NodeRef::<leptos::html::Input>::new();
    let focus_scan = RwSignal::new(profile.focus_on_ready());
    let locked = move || busy.get() || pending.with(Option::is_some);
    Effect::new(move |_| {
        if focus_scan.get()
            && !locked()
            && let Some(input) = scan_input.get()
        {
            let _ = input.focus();
            input.select();
            focus_scan.set(false);
        }
    });
    let focus_kiosk = move || focus_scan.set(profile.focus_on_ready());

    let find_order = move |event: SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() || pending.with_untracked(Option::is_some) {
            return;
        }
        lookup.set(None);
        preview.set(PreviewState::Loading);
        let scan = match Scan::new(&order_key.get_untracked()) {
            Ok(scan) => scan,
            Err(error) => {
                lookup_issue.set(Some(error.into()));
                focus_kiosk();
                return;
            }
        };
        busy.set(true);
        issue.set(None);
        lookup_issue.set(None);
        leptos::task::spawn_local(async move {
            match service::post::<Lookup>(&station.lookups(), &scan, None).await {
                Ok(order) => {
                    if !order.has_print_route() {
                        lookup_issue.set(Some("No print route is assigned to this order. Check with the site supervisor.".into()));
                    }
                    printer.set(order.initial_printer());
                    copies.set("1".to_owned());
                    lookup.set(Some(Arc::new(order)));
                }
                Err(error) => {
                    let message = match error {
                        service::Error::Status(409, Some(code)) if code == "stale_publication" =>
                            "No active label or serial is available. Wait for availability or contact the site supervisor, then look up the order again.".into(),
                        service::Error::Status(404, _) => "No accessible order at this site. Check the order number or contact the site supervisor.".into(),
                        service::Error::Status(401 | 403, _) => "Sign in with an account assigned to this site before looking up orders.".into(),
                        service::Error::Status(422, _) =>
                            "Check the order number. If it matches, ask a supervisor to fix the order. Then scan the corrected order.".into(),
                        other => other.to_string(),
                    };
                    lookup_issue.set(Some(message));
                    focus_kiosk();
                }
            }
            busy.set(false);
        });
    };

    let print = move |event: SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let mut submission = match pending.get_untracked() {
            Some(saved) => saved,
            None => {
                let Some(order) = lookup.get_untracked() else {
                    return;
                };
                let result = new_request_key().and_then(|key| {
                    let submission = order.prepare(
                        station,
                        &printer.get_untracked(),
                        &copies.get_untracked(),
                        preview.get_untracked(),
                        key,
                    )?;
                    if scope.restore(read_saved)?.is_some() {
                        return Err("Reload to recover the existing print request.".into());
                    }
                    remember(scope, &submission)?;
                    Ok(submission)
                });
                match result {
                    Ok(request) => request,
                    Err(error) => {
                        issue.set(Some(error));
                        return;
                    }
                }
            }
        };
        pending.set(Some(submission.clone()));
        busy.set(true);
        issue.set(None);
        leptos::task::spawn_local(async move {
            if submission.job_id.is_none() {
                match service::post::<Receipt>(
                    &station.jobs(),
                    &submission.request,
                    Some(submission.key),
                )
                .await
                {
                    Ok(receipt) => {
                        submission.job_id = Some(receipt.job_id);
                        pending.set(Some(submission.clone()));
                        if let Err(error) = remember(scope, &submission) {
                            issue.set(Some(error));
                        }
                    }
                    Err(error) => {
                        let rejection = match &error {
                            service::Error::Status(status, code) => {
                                rejected_preview(*status, code.as_deref())
                            }
                            _ => None,
                        };
                        if let Some(message) = rejection {
                            pending.set(None);
                            lookup.set(None);
                            preview.set(PreviewState::Loading);
                            issue.set(Some(match forget(scope) {
                                Ok(()) => message.into(),
                                Err(_) => "The preview was rejected but the saved request could not be cleared. Contact the site supervisor.".into(),
                            }));
                            focus_kiosk();
                        } else {
                            issue.set(Some(error.to_string()));
                        }
                        busy.set(false);
                        return;
                    }
                }
            }
            if let Some(job_id) = submission.job_id {
                state.set(None);
                match service::get::<Status>(&format!("{}/{}", station.jobs(), job_id)).await {
                    Ok(status) => match submission.verify(&status) {
                        Ok(()) => state.set(Some((job_id, status.state))),
                        Err(error) => issue.set(Some(error.into())),
                    },
                    Err(error) => issue.set(Some(error.to_string())),
                }
            }
            busy.set(false);
        });
    };

    let has_route =
        move || lookup.with(|order| order.as_ref().is_some_and(|o| o.has_print_route()));
    let ready_to_print = move || {
        !busy.get()
            && (pending.with(Option::is_some)
                || (preview.get() == PreviewState::Visible && has_route()))
    };
    let next_allowed = move || state.with(|result| can_start_next(result.map(|(_, state)| state)));
    let next_order = move |_| {
        if !state.with_untracked(|result| can_start_next(result.map(|(_, state)| state)))
            || busy.get_untracked()
        {
            return;
        }
        match forget(scope) {
            Ok(()) => {
                pending.set(None);
                lookup.set(None);
                printer.set(String::new());
                order_key.set(String::new());
                state.set(None);
                issue.set(None);
                lookup_issue.set(None);
                focus_kiosk();
            }
            Err(error) => issue.set(Some(error)),
        }
    };

    view! {
        <div class="operator-workspace connected-workspace station-workspace"
            class:recovering=move || pending.with(Option::is_some)>
            <form class="operator-card connected-lookup station-lookup" on:submit=find_order>
                <h2>{move || if pending.with(Option::is_some) { "Existing request" } else { "Order labels" }}</h2>
                <label for="connected-scan"><span>{profile.scan_label()}</span></label>
                <div class="operator-scan-row">
                    <input id="connected-scan" type="text" autocomplete="off" autocapitalize="off"
                        spellcheck="false" maxlength="128" enterkeyhint="search" disabled=locked
                        node_ref=scan_input prop:value=move || order_key.get()
                        on:input=move |event| {
                            order_key.set(event_target_value(&event));
                            lookup.set(None);
                            preview.set(PreviewState::Loading);
                            printer.set(String::new());
                            lookup_issue.set(None);
                            issue.set(None);
                        }/>
                    <button type="submit" disabled=locked>
                        {move || if busy.get() && pending.with(Option::is_none) { "Looking up…" } else { "Look up" }}
                    </button>
                </div>
                {move || lookup_issue.get().map(|error| view! {
                    <p role="alert" class="operator-warning">{error}</p>
                })}
                <div aria-live="polite">
                    {move || lookup.with(Option::is_some).then(|| {
                        order_review(order_key.get().trim().to_owned(), None, String::new())
                    })}
                </div>
            </form>
            {proof_view(lookup, preview, pending, station.site)}
            <section class="operator-controls connected-print" aria-label="Print controls and result">
                <form class="operator-card" novalidate on:submit=print>
                    <div class="operator-fields">
                        <label>
                            <span>"Allowed printer"</span>
                            <select prop:value=move || printer.get()
                                disabled=move || locked() || !has_route()
                                on:change=move |event| printer.set(event_target_value(&event))>
                                <option value="" disabled>{move || if has_route() {
                                    "Choose an allowed printer"
                                } else {
                                    "No printer available"
                                }}</option>
                                {move || lookup.with(|order| order.as_ref().map(|order| order.printer_ids.clone()))
                                    .unwrap_or_default().into_iter().map(|id| {
                                        let label = id.clone();
                                        let allowed = id.clone();
                                        view! {
                                            <option value=id prop:selected=move || printer.with(|selected| selected == &allowed)>{label}</option>
                                        }
                                    }).collect_view()}
                            </select>
                        </label>
                        <label>
                            <span>"Copies"</span>
                            <input aria-label="Label copies" type="number" min="1" max="1" step="1" on:keydown=quantity_key prop:value=move || copies.get()
                                disabled=move || locked() || !has_route()
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    if value.trim().parse::<u32>() == Ok(1)
                                        && lookup.with_untracked(|order| order.as_ref().is_some_and(|o| o.max_copies > 0))
                                        && issue.with_untracked(|msg| msg.as_deref() == Some(Lookup::COPY_ERROR))
                                    {
                                        issue.set(None);
                                    }
                                    copies.set(value);
                                }/>
                        </label>
                    </div>
                    <p class="station-review-note">{move || {
                        if let Some(route) = pending.with(|saved| saved.as_ref().map(|s| s.request.printer_id.clone())) {
                            format!("One label · Printer: {route}")
                        } else if !has_route() {
                            "Printing requires an assigned route.".to_owned()
                        } else if printer.with(String::is_empty) {
                            "Review the label and choose an assigned printer.".to_owned()
                        } else {
                            format!("Review one label for printer: {}", printer.get())
                        }
                    }}</p>
                    <button class="primary" type="submit" disabled=move || !ready_to_print()>
                        {move || if busy.get() {
                            "Contacting Vellum…"
                        } else { match pending.get() {
                            Some(Submission { job_id: Some(_), .. }) => "Refresh job status",
                            Some(_) => "Retry same request",
                            None => "Submit one label",
                        }}}
                    </button>
                    <p class="station-output" hidden=move || !has_route() && pending.with(Option::is_none)>
                        "This route may print a real label. Check the printer for physical output."
                    </p>
                </form>
                <div class="operator-feedback">
                    {move || issue.get().map(|error| view! { <p role="alert" class="operator-warning">{error}</p> })}
                    <div role="status" aria-live="polite">
                        {move || match (state.get(), pending.get()) {
                            (_, Some(_)) if busy.get() => view! {
                                <p>"Waiting for Vellum. Checking the same request…"</p>
                            }.into_any(),
                            (Some((id, state)), _) => job_status(id, state).into_any(),
                            (None, Some(Submission { job_id: Some(id), .. })) => view! {
                                <p>"Vellum received job " <code>{id.to_string()}</code> ". Refresh for status. Printing is not confirmed."</p>
                            }.into_any(),
                            (None, Some(_)) => view! {
                                <p>"No receipt yet. Retry the saved request only. Do not start a new job."</p>
                            }.into_any(),
                            _ => ().into_any(),
                        }}
                    </div>
                    <button type="button" hidden=move || !next_allowed()
                        disabled=move || busy.get() on:click=next_order>"Scan another order"</button>
                </div>
            </section>
        </div>
    }
}

fn proof_view(
    lookup: RwSignal<Option<Arc<Lookup>>>,
    preview: RwSignal<PreviewState>,
    pending: RwSignal<Option<Submission>>,
    site: Uuid,
) -> impl IntoView {
    view! {
            <section class="operator-preview connected-proof" aria-label="Published label preview">
                <div class="operator-paper-zone">
                    {move || match lookup.get() {
                        Some(order) => {
                            let encoded = js_sys::encode_uri_component(&order.preview.svg);
                            let src = format!("data:image/svg+xml,{encoded}");
                            let id = order.lookup_id;
                            let is_current = move || lookup.with_untracked(|order| {
                                order.as_ref().is_some_and(|order| order.lookup_id == id)
                            });
                            view! {
                                <img class="operator-proof-image" src=src alt="Published label preview"
                                    on:load=move |_| {
                                        if is_current() {
                                            preview.set(PreviewState::Visible);
                                        }
                                    }
                                    on:error=move |_| {
                                        if is_current() {
                                            preview.set(PreviewState::Unavailable);
                                        }
                                    }/>
                            }.into_any()
                        }
                        None => view! {
                            <p class="operator-proof">{move || if pending.with(Option::is_some) {
                                "Saved request · Preview not retained"
                            } else {
                                "Look up an authorized order to preview its label."
                            }}</p>
                        }.into_any(),
                    }}
                </div>
                <header>
                    {move || lookup.with(|order| order.as_ref().map(|order| {
                        let stock = &order.stock;
                        view! {
                            <h2>{format!("Order label · {} × {} mm", stock.width_mm, stock.height_mm)}</h2>
                            <span class="operator-released">"Published label"</span>
                        }
                    }))}
                </header>
                {move || (preview.get() == PreviewState::Unavailable && lookup.with(Option::is_some)).then(|| view! {
                    <p role="alert" class="operator-warning">"The label preview could not be shown. Look up the order again."</p>
                })}
                {move || lookup.with(|current| {
                    let form = current.as_ref()?.visible_form(preview.get())?;
                    Some(view! {
                        <section class="connected-form" aria-label="Published label fields">
                            <h3>{form.title.clone()}</h3>
                            <ol>{form.fields.iter().map(|field| view! {
                                <li>{field.label.clone()}</li>
                            }).collect_view()}</ol>
                        </section>
                    })
                })}
                <footer hidden=move || lookup.with(Option::is_none) && pending.with(Option::is_none)>
                    <details prop:open=move || { lookup.track(); false }>
                        <summary>"Label details"</summary>
                        {move || lookup.with(|order| order.as_ref().map(|order| {
                            let stock = &order.stock;
                            let release = &order.publication;
                            view! {
                                <p>{format!("{} at {} dpi", stock.format.to_uppercase(), stock.dpi)}</p>
                                <p>{format!("Revision {} · activation {}", release.revision_number, release.activation)}</p>
                            }
                        }))}
                        <p>"Exact revision "
                            <code>{move || lookup.with(|order| order.as_ref().map(|order| order.publication.revision_id.to_string()))
                                .or_else(|| pending.with(|saved| saved.as_ref().map(|saved| saved.request.revision_id.to_string())))}</code>
                        </p>
                        <p class="connected-site">"Site " <span>{site.to_string()}</span></p>
                    </details>
                </footer>
            </section>
    }
}

fn read_saved(key: &str) -> Result<Option<String>, String> {
    storage()?
        .get_item(key)
        .map_err(|_| "Could not read this station’s saved request.".into())
}

fn remember(scope: Recovery, request: &Submission) -> Result<(), String> {
    let entry =
        serde_json::to_string(request).map_err(|_| "Could not record the print request.")?;
    storage()?
        .set_item(&scope.storage_key(), &entry)
        .map_err(|_| "Could not record the print request.".into())
}

fn forget(scope: Recovery) -> Result<(), String> {
    storage()?
        .remove_item(&scope.storage_key())
        .map_err(|_| "Could not clear the saved print request.".into())
}
