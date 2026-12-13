use std::{collections::BTreeSet, sync::Arc};

use leptos::prelude::*;
use uuid::Uuid;
use web_sys::{SubmitEvent, UrlSearchParams};

use super::{
    browser::new_request_key,
    connected::Receipt,
    historical::{
        AgentOutcome, Attempt, Conclusion, Finding, Instance, Job, JobRoute, RecordFinding,
    },
    identity, service,
};

fn params() -> Option<UrlSearchParams> {
    web_sys::window()
        .and_then(|window| window.location().search().ok())
        .and_then(|query| UrlSearchParams::new_with_str(&query).ok())
}

pub fn selected() -> bool {
    params().and_then(|params| params.get("mode")).as_deref() == Some("reprint")
}

pub fn app() -> impl IntoView {
    let params = params();
    let value = |key| params.as_ref().and_then(|params| params.get(key));
    let route = JobRoute::from_query(value("tenant"), value("job"));
    view! {
        <main class="operator">
            <header class="top">
                <div class="brand">
                    <span class="brand-mark" aria-hidden="true">"V"</span>
                    <div><h1>"Job history"</h1><span class="eyebrow">"VELLUM OPERATOR"</span></div>
                </div>
                <span class="operator-mode">"Original revision and route"</span>
            </header>
            {match route {
                Ok(route) => identity::require(identity::STATION_SCOPE, move |_| {
                    history(route).into_any()
                }),
                Err(error) => view! { <p class="operator-start" role="alert">{error}</p> }.into_any(),
            }}
        </main>
    }
}

struct HistoricalJob {
    job: Job,
    instances: Vec<Instance>,
}

async fn read_job(route: JobRoute) -> Result<HistoricalJob, String> {
    let path = route.path(route.job);
    let job = service::get::<Job>(&path)
        .await
        .map_err(|error| error.to_string())?;
    if job.job_id != route.job {
        return Err("The service returned a different original job.".into());
    }
    let instances = if job.allows_selection() {
        service::get(&format!("{path}/instances"))
            .await
            .map_err(|error| error.to_string())?
    } else {
        Vec::new()
    };
    Ok(HistoricalJob { job, instances })
}

fn history(route: JobRoute) -> impl IntoView {
    let current = RwSignal::new(None::<Arc<HistoricalJob>>);
    let issue = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let notice = RwSignal::new(None::<String>);
    let refresh = move |request: Option<RecordFinding>| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        issue.set(None);
        current.set(None);
        leptos::task::spawn_local(async move {
            if let Some(request) = request {
                // Even a successful replay may return a superseded record.
                let reply =
                    service::post::<Finding>(&request.path, &request.body, Some(request.key)).await;
                notice.set(Some(match reply {
                    Ok(_) => "Finding recorded. Check the current decision below. No print was requested.",
                    Err(service::Error::Status(409, _)) =>
                        "The attempt changed or is held. Check its current finding before continuing.",
                    Err(service::Error::Status(401 | 403 | 404, _)) =>
                        "This attempt is unavailable to your account.",
                    Err(_) => "Could not confirm this finding. Check the current record before continuing.",
                }.into()));
            }
            match read_job(route).await {
                Ok(job) => current.set(Some(Arc::new(job))),
                Err(error) => issue.set(Some(error)),
            }
            busy.set(false);
        });
    };
    refresh(None);
    view! {
        {move || notice.get().map(|message| view! { <p role="status">{message}</p> })}
        {move || match current.get() {
            Some(job) => reprint_view(route, job, refresh).into_any(),
            None => view! {
                <div class="operator-start">
                    {move || issue.get().map(|error| view! {
                        <p role="alert">{error}</p>
                        <button type="button" on:click=move |_| refresh(None)>"Refresh job"</button>
                    })}
                    <p role="status">{move || busy.get().then_some("Checking the current job…")}</p>
                </div>
            }.into_any(),
        }}
    }
}

fn findings(
    route: JobRoute,
    original: Arc<HistoricalJob>,
    refresh: impl Fn(Option<RecordFinding>) + Copy + 'static,
) -> impl IntoView {
    let job = &original.job;
    let receipt = match job.agent_outcome {
        Some(AgentOutcome::Accepted) => "Accepted — output not confirmed",
        Some(AgentOutcome::Captured) => "Captured — not physical confirmation",
        Some(AgentOutcome::Uncertain) => "Uncertain",
        None => "No agent receipt",
    };
    let available = job.recordable_attempt().is_some();
    let attempt = job.attempt_id.map(|id| id.to_string());
    let latest = job.disposition.as_ref().map(|item| {
        view! {
            <p><strong>"Operator finding"</strong> {item.finding.description()}</p>
            <p><strong>"Evidence reference"</strong> <code>{item.evidence_ref.clone()}</code></p>
            <p><strong>"Recorded by"</strong> <code>{item.actor_id.to_string()}</code></p>
            <p><strong>"Recorded at"</strong> {item.recorded_at.clone()}</p>
        }
    });
    let evidence = RwSignal::new(String::new());
    let choice = RwSignal::new(None::<Conclusion>);
    let error = RwSignal::new(None::<String>);
    let submit = move |event: SubmitEvent| {
        event.prevent_default();
        let Some(finding) = choice.get_untracked() else {
            return;
        };
        match new_request_key().and_then(|key| {
            original
                .job
                .record(route, finding, &evidence.get_untracked(), key)
                .map_err(str::to_owned)
        }) {
            Ok(request) => refresh(Some(request)),
            Err(message) => error.set(Some(message)),
        }
    };
    view! {
        <div class="operator-card historical-identity">
            <h2>"Agent handoff"</h2>
            {attempt.map(|id| view! { <p><strong>"Attempt"</strong><code>{id}</code></p> })}
            <p><strong>"Agent receipt"</strong>{receipt}</p>
            {latest}
        </div>
        {available.then(|| view! {
            <form class="operator-card" on:submit=submit>
                <h2>"Record a finding"</h2>
                <p class="small muted">"Confirmations are final. Recording a finding never prints a label."</p>
                <label><span>"Inspection result"</span>
                    <select required on:change=move |event| choice.set(match event_target_value(&event).as_str() {
                        "unresolved" => Some(Conclusion::Unresolved),
                        "confirmed_output" => Some(Conclusion::ConfirmedOutput),
                        "confirmed_no_output" => Some(Conclusion::ConfirmedNoOutput),
                        _ => None,
                    })>
                        <option value="">"Choose a finding"</option>
                        <option value="unresolved">{Conclusion::Unresolved.description()}</option>
                        <option value="confirmed_output">{Conclusion::ConfirmedOutput.description()}</option>
                        <option value="confirmed_no_output">{Conclusion::ConfirmedNoOutput.description()}</option>
                    </select>
                </label>
                <label><span>"Evidence reference"</span>
                    <input required type="text" autocomplete="off"
                        on:input=move |event| evidence.set(event_target_value(&event))/>
                </label>
                {move || error.get().map(|message| view! { <p role="alert">{message}</p> })}
                <button type="submit" disabled=move || choice.with(Option::is_none)>"Record finding"</button>
            </form>
        })}
    }
}

fn reprint_view(
    route: JobRoute,
    original: Arc<HistoricalJob>,
    refresh: impl Fn(Option<RecordFinding>) + Copy + 'static,
) -> impl IntoView {
    let allowed = original.job.allows_selection() && !original.instances.is_empty();
    let original_id = original.job.job_id.to_string();
    let revision = original.job.revision_id.to_string();
    let printer = original.job.printer_id.clone();
    let site = original.job.site_id.to_string();
    let instances = original.instances.clone();
    let handoff = findings(route, original.clone(), refresh);
    let selected = RwSignal::new(BTreeSet::<Uuid>::new());
    let reason = RwSignal::new(String::new());
    let pending = RwSignal::new(None::<Attempt>);
    let verified = RwSignal::new(None::<Uuid>);
    let issue = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    let submit = move |event: SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() || verified.with_untracked(Option::is_some) {
            return;
        }
        let mut attempt = match pending.get_untracked() {
            Some(saved) => saved,
            None => match new_request_key().and_then(|key| {
                selected.with_untracked(|selected| {
                    Attempt::new(
                        &original.job,
                        &original.instances,
                        selected,
                        &reason.get_untracked(),
                        key,
                    )
                    .map_err(str::to_owned)
                })
            }) {
                Ok(attempt) => attempt,
                Err(error) => {
                    issue.set(Some(error));
                    return;
                }
            },
        };
        pending.set(Some(attempt.clone()));
        issue.set(None);
        busy.set(true);
        let original = original.clone();
        leptos::task::spawn_local(async move {
            let result = async {
                if attempt.replacement_job.is_none() {
                    let path = format!("{}/reprints", route.path(route.job));
                    let receipt: Receipt =
                        service::post(&path, &attempt.request, Some(attempt.key))
                            .await
                            .map_err(|error| {
                                if matches!(error, service::Error::Status(422, _)) {
                                    pending.set(None);
                                }
                                error.to_string()
                            })?;
                    attempt.replacement_job = Some(receipt.job_id);
                    pending.set(Some(attempt.clone()));
                }
                let id = attempt
                    .replacement_job
                    .ok_or("The service returned no reprint ID.")?;
                let path = route.path(id);
                let replacement = service::get::<Job>(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                let selected: Vec<Instance> = service::get(&format!("{path}/instances"))
                    .await
                    .map_err(|error| error.to_string())?;
                attempt.verify(&original.job, &replacement, &selected)?;
                Ok::<Uuid, String>(id)
            }
            .await;
            match result {
                Ok(id) => verified.set(Some(id)),
                Err(error) => issue.set(Some(error)),
            }
            busy.set(false);
        });
    };

    let locked = move || busy.get() || pending.with(Option::is_some);
    view! {
        <div class="operator-workspace">
            <section class="operator-controls" aria-label="Original job and reprint request">
                <div class="operator-card historical-identity">
                    <span class="eyebrow">"RETAINED JOB"</span>
                    <h2>"Job details"</h2>
                    <p><strong>"Job"</strong> <code>{original_id}</code></p>
                    <p><strong>"Revision"</strong> <code>{revision}</code></p>
                    <p><strong>"Site"</strong> <code>{site}</code></p>
                    <p><strong>"Printer"</strong> <code>{printer}</code></p>
                </div>
                {handoff}
                {allowed.then(|| view! {
                    <form class="operator-card" novalidate on:submit=submit>
                        <h2>"Request selected labels"</h2>
                        <p class="small muted">{move || format!("{} selected", selected.with(BTreeSet::len))}</p>
                        <label><span>"Reason for the audit record"</span>
                            <textarea rows="3" maxlength="1000" required disabled=locked
                                prop:value=move || reason.get()
                                on:input=move |event| reason.set(event_target_value(&event))></textarea>
                        </label>
                        <button class="primary" type="submit"
                            disabled=move || busy.get() || verified.with(Option::is_some)>
                            {move || if busy.get() {
                                "Contacting Vellum…"
                            } else if verified.with(Option::is_some) {
                                "Reprint recorded"
                            } else {
                                match pending.get() {
                                    Some(Attempt { replacement_job: Some(_), .. }) => "Verify receipt again",
                                    Some(_) => "Retry same request",
                                    None => "Submit reprint",
                                }
                            }}
                        </button>
                    </form>
                })}
                {(!allowed).then(|| view! {
                    <p class="operator-warning">"Reprint is unavailable for this job or account."</p>
                })}
                <div class="operator-feedback">
                    {move || issue.get().map(|error| view! { <p role="alert" class="operator-warning">{error}</p> })}
                    <div role="status">
                        {move || match (verified.get(), pending.get()) {
                            (Some(id), _) => view! {
                                <div class="operator-result">
                                    <strong>"Reprint recorded"</strong>
                                    <p>"The receipt matches the original route, revision and selected copies."</p>
                                    <code>{id.to_string()}</code>
                                </div>
                            }.into_any(),
                            (None, Some(_)) if !busy.get() => view! {
                                <p>"Keep this page open to retry the same request. Check with a supervisor before starting a new one."</p>
                            }.into_any(),
                            _ => ().into_any(),
                        }}
                    </div>
                </div>
            </section>
            <section class="operator-card" hidden=!allowed aria-label="Retained label instances">
                <span class="eyebrow">"SELECT ORIGINAL COPIES"</span>
                <h2>"Retained labels"</h2>
                <ul class="historical-instances">
                    {instances.into_iter().map(|instance| {
                        let id = instance.instance_id;
                        let description = format!("{} · copy {}", instance.record_id, instance.copy_number);
                        view! {
                            <li>
                                <label>
                                    {allowed.then(|| view! {
                                        <input type="checkbox" disabled=locked
                                            prop:checked=move || selected.with(|set| set.contains(&id))
                                            on:change=move |event| {
                                                let checked = event_target_checked(&event);
                                                selected.update(|set| {
                                                    if checked { set.insert(id); } else { set.remove(&id); }
                                                });
                                            }/>
                                    })}
                                    <span><strong>{description}</strong><code>{instance.serial}</code></span>
                                </label>
                            </li>
                        }
                    }).collect_view()}
                </ul>
            </section>
        </div>
    }
}
