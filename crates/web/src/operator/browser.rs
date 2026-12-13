use std::sync::Arc;

use leptos::prelude::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Request, RequestCache, RequestInit, RequestRedirect, Response, Storage};

use super::carton::{Carton, JobReceipt, JobState, PRINTER, TENANT};
use super::connected::StationEntry;

pub fn selected() -> bool {
    web_sys::window()
        .and_then(|window| window.location().search().ok())
        .and_then(|query| web_sys::UrlSearchParams::new_with_str(&query).ok())
        .and_then(|params| params.get("mode"))
        .as_deref()
        == Some("operator")
}

pub fn app() -> impl IntoView {
    let params = web_sys::window()
        .and_then(|window| window.location().search().ok())
        .and_then(|query| web_sys::UrlSearchParams::new_with_str(&query).ok());
    let param = |name| params.as_ref().and_then(|params| params.get(name));
    match StationEntry::from_query(param("profile").as_deref(), param("tenant"), param("site")) {
        Ok(StationEntry::Connected(profile, station)) => {
            super::connected_view::app(profile, station).into_any()
        }
        Ok(StationEntry::CartonFixture) if super::identity::local_station() => {
            carton_station().into_any()
        }
        Ok(StationEntry::CartonFixture) => view! {
            <main class="operator-start" role="alert">"Open a configured station link."</main>
        }
        .into_any(),
        Err(error) => view! { <main class="operator-start" role="alert">{error}</main> }.into_any(),
    }
}

fn carton_station() -> impl IntoView {
    let station = RwSignal::new(None);
    leptos::task::spawn_local(async move {
        let result = match request("operator-publication.json", None).await {
            Ok(publication) => Carton::from_publication(publication)
                .map(Arc::new)
                .map_err(str::to_owned),
            Err(_) => Err("This test station has no publication receipt.".to_owned()),
        };
        station.set(Some(result));
    });
    view! {
        <main class="operator">
            {station_header("Carton labels", "Capture only · Test station")}
            {move || match station.get() {
                Some(Ok(carton)) => form(carton).into_any(),
                Some(Err(error)) => view! {
                    <p class="operator-start" role="alert">{error}</p>
                }.into_any(),
                None => view! { <p class="operator-start" role="status">"Checking publication…"</p> }.into_any(),
            }}
        </main>
    }
}

pub(super) fn station_header(title: &'static str, mode: &'static str) -> impl IntoView {
    view! {
        <header class="top station-header">
            <div class="brand">
                <span class="brand-mark" aria-hidden="true">"V"</span>
                <div><h1>"Vellum "<span>"Operator"</span></h1><span class="eyebrow">{title}</span></div>
            </div>
            <span class="operator-mode">{mode}</span>
        </header>
    }
}

pub(super) fn order_review(
    order: String,
    destination: Option<String>,
    detail: String,
) -> impl IntoView {
    view! {
        <div class="order-review">
            <div><strong>"Order found"</strong><span>{order}</span></div>
            {destination.map(|name| view! { <h2><span>"Ship to "</span>{name}</h2> })}
            {(!detail.is_empty()).then(|| view! { <p>{detail}</p> })}
        </div>
    }
}

// A scanner's trailing Enter belongs to lookup, never to the print request.
pub(super) fn quantity_key(event: web_sys::KeyboardEvent) {
    if event.key() == "Enter" {
        event.prevent_default();
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Submission {
    key: Uuid,
    job_id: Option<Uuid>,
}

fn form(carton: Arc<Carton>) -> impl IntoView {
    let revision = carton.revision_id().to_string();
    let example = carton.order().to_owned();
    let (destination, detail) = carton.shipping_details();
    let order = example.clone();
    let storage_key = format!("vellum.operator.carton.{revision}");
    let saved = restore(&storage_key);
    let issue = RwSignal::new(saved.as_ref().err().cloned());
    let submission = RwSignal::new(saved.ok().flatten());
    let restored = submission.get_untracked().is_some();
    let scan = RwSignal::new(if restored {
        example.clone()
    } else {
        String::new()
    });
    let proof = RwSignal::new(if restored {
        carton.lookup(&example).ok().map(Arc::new)
    } else {
        None
    });
    let copies = RwSignal::new(String::from("1"));
    let printer = RwSignal::new(String::from(PRINTER));
    let busy = RwSignal::new(false);
    let last_job = RwSignal::new(None);

    let lookup_carton = carton.clone();
    let lookup = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if submission.get_untracked().is_some() {
            return;
        }
        match lookup_carton.lookup(&scan.get_untracked()) {
            Ok(label) => {
                proof.set(Some(Arc::new(label)));
                issue.set(None);
            }
            Err(error) => {
                proof.set(None);
                issue.set(Some(error.into()));
            }
        }
    };

    let submit = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let Some(proof) = proof.get_untracked() else {
            return;
        };
        let result = carton
            .job(&copies.get_untracked(), &printer.get_untracked())
            .map_err(str::to_owned)
            .and_then(|job| {
                serde_json::to_string(&job).map_err(|_| "Could not encode the job.".to_owned())
            });
        let body = match result {
            Ok(body) => body,
            Err(error) => {
                issue.set(Some(error));
                return;
            }
        };
        let outstanding = match submission.get_untracked() {
            Some(saved) => saved,
            None => match remember_new(&storage_key) {
                Ok(saved) => {
                    submission.set(Some(saved));
                    saved
                }
                Err(error) => {
                    issue.set(Some(error));
                    return;
                }
            },
        };
        busy.set(true);
        last_job.set(None);
        issue.set(None);
        let carton = carton.clone();
        let storage_key = storage_key.clone();
        leptos::task::spawn_local(async move {
            let result = async {
                let job_id = if let Some(id) = outstanding.job_id {
                    id
                } else {
                    let key = outstanding.key.to_string();
                    let receipt: JobReceipt = request(&jobs_path(), Some((&key, body))).await?;
                    let accepted = Submission {
                        job_id: Some(receipt.job_id),
                        ..outstanding
                    };
                    submission.set(Some(accepted));
                    remember(&storage_key, accepted)?;
                    receipt.job_id
                };
                let status = request(&format!("{}/{}", jobs_path(), job_id), None).await?;
                carton.verify_status(job_id, &proof, &status)?;
                last_job.set(Some((job_id, status.state)));
                Ok::<(), String>(())
            }
            .await;
            issue.set(result.err());
            busy.set(false);
        });
    };

    view! {
        <div class="operator-workspace station-workspace" class:recovering=move || submission.with(Option::is_some)>
            <form class="operator-card station-lookup" on:submit=lookup>
                <h2>"Carton labels"</h2>
                <label for="operator-scan"><span>"Scan or enter order number"</span></label>
                <div class="operator-scan-row">
                    <input id="operator-scan" type="text" autocomplete="off" autocapitalize="off"
                        spellcheck="false" maxlength="80" autofocus enterkeyhint="search"
                        prop:value=move || scan.get() disabled=move || submission.with(Option::is_some)
                        on:input=move |event| {
                            scan.set(event_target_value(&event));
                            proof.set(None);
                            issue.set(None);
                        } />
                    <button type="submit" disabled=move || submission.with(Option::is_some)>"Look up"</button>
                </div>
                <p class="small muted">"Synthetic order: " <code>{example}</code></p>
                <div aria-live="polite">
                    {move || proof.with(Option::is_some).then(|| {
                        order_review(order.clone(), destination.clone(), detail.clone())
                    })}
                </div>
            </form>
            <section class="operator-preview" aria-label="Published label preview">
                <div class="operator-paper-zone">
                    {move || match proof.get() {
                        Some(label) => view! {
                            <div class="operator-proof" role="img" aria-label="Rendered 4 by 6 inch carton label"
                                inner_html=label.svg.clone()></div>
                        }.into_any(),
                        None => view! {
                            <p class="operator-proof">"Look up the order to preview its label."</p>
                        }.into_any(),
                    }}
                </div>
                <header hidden=move || proof.with(Option::is_none)>
                    <h2>"Shipping carton · 4 × 6 in"</h2>
                    <span class="operator-released">"Published label"</span>
                </header>
                <footer hidden=move || proof.with(Option::is_none)>
                    <details prop:open=move || { proof.track(); false }>
                        <summary>"Label details"</summary>
                        <p>"GS1-128 · ZPL at 203 dpi"</p>
                        <p>"Exact revision " <code>{revision}</code></p>
                    </details>
                </footer>
            </section>
            <section class="operator-controls" aria-label="Order and print controls">
                <form class="operator-card" novalidate on:submit=submit>
                    <div class="operator-fields">
                        <label>
                            <span>"Allowed printer"</span>
                            <select prop:value=move || printer.get()
                                disabled=move || proof.with(Option::is_none) || submission.with(Option::is_some)
                                on:change=move |event| printer.set(event_target_value(&event))>
                                <option value=PRINTER>"Carton capture"</option>
                            </select>
                        </label>
                        <label>
                            <span>"Quantity"</span>
                            <input type="number" min="1" max="1" step="1" on:keydown=quantity_key prop:value=move || copies.get()
                                disabled=move || proof.with(Option::is_none) || submission.with(Option::is_some)
                                on:input=move |event| copies.set(event_target_value(&event)) />
                        </label>
                    </div>
                    <p class="station-review-note">{move || if submission.with(Option::is_some) {
                        "Carton capture · One label"
                    } else {
                        "Review one label before running the test."
                    }}</p>
                    <button class="primary" type="submit" disabled=move || busy.get() || proof.with(Option::is_none)>
                        {move || match (busy.get(), submission.get()) {
                            (true, _) => "Contacting Vellum…",
                            (false, Some(Submission { job_id: Some(_), .. })) => "Refresh job status",
                            (false, Some(_)) => "Retry same request",
                            (false, None) => "Run test label",
                        }}
                    </button>
                    <p class="station-output">"Sends one test label for capture. Nothing will print."</p>
                </form>
                <div class="operator-feedback">
                    {move || issue.get().map(|error| view! { <p role="alert" class="operator-warning">{error}</p> })}
                    <div role="status" aria-live="polite">
                        {move || {
                            if busy.get() {
                                return view! { <p>"Waiting for Vellum. Checking this capture request…"</p> }.into_any();
                            }
                            let status = last_job.get();
                            if let Some((job_id, state)) = status {
                                return job_status(job_id, state).into_any();
                            }
                            match submission.get() {
                                Some(Submission { job_id: Some(job_id), .. }) => view! {
                                    <p>"The service received job " <code>{job_id.to_string()}</code>
                                    ". Refresh to check its status."</p>
                                }.into_any(),
                                Some(_) => view! {
                                    <p>"No job receipt yet. Retry to check the same request without creating another job."</p>
                                }.into_any(),
                                _ => ().into_any(),
                            }
                        }}
                    </div>
                </div>
            </section>
        </div>
    }
}

pub(super) fn job_status(job_id: Uuid, state: JobState) -> impl IntoView {
    let (summary, detail) = match state {
        JobState::Pending => (
            "Job queued",
            "Pending dispatch. Refresh this job to check its progress.",
        ),
        JobState::Ready => (
            "Ready for capture",
            "Output verified. Capture is still pending.",
        ),
        JobState::Held => (
            "Job held",
            "Check with the site operator before proceeding.",
        ),
        JobState::Captured => (
            "Output captured",
            "The saved output matches the preview. No physical print confirmed.",
        ),
        JobState::Accepted => (
            "Handoff accepted",
            "Acceptance does not confirm a physical print.",
        ),
        JobState::Uncertain => (
            "Handoff uncertain",
            "Check this job with a supervisor. Do not submit a replacement.",
        ),
        JobState::QueueFailed => (
            "Queue failed",
            "Tell a supervisor the job ID. Do not submit a replacement.",
        ),
    };
    view! {
        <div class="operator-result">
            <strong>{summary}</strong>
            <p>{detail}</p>
            <code>{job_id.to_string()}</code>
        </div>
    }
}

pub(super) fn storage() -> Result<Storage, String> {
    web_sys::window()
        .and_then(|window| window.session_storage().ok().flatten())
        .ok_or_else(|| "Allow browser session storage before submitting a job.".into())
}

fn restore(key: &str) -> Result<Option<Submission>, String> {
    let entry = storage()?
        .get_item(key)
        .map_err(|_| "Could not read this tab’s previous job request.")?;
    entry
        .map(|entry| {
            serde_json::from_str(&entry).map_err(|_| "Could not recover this tab’s previous job.")
        })
        .transpose()
        .map_err(str::to_owned)
}

fn remember(key: &str, submission: Submission) -> Result<(), String> {
    let entry = serde_json::to_string(&submission)
        .map_err(|_| "Could not record the request for safe retries.")?;
    storage()?
        .set_item(key, &entry)
        .map_err(|_| "Could not record the request for safe retries.".into())
}

fn remember_new(storage_key: &str) -> Result<Submission, String> {
    if let Some(outstanding) = restore(storage_key)? {
        return Ok(outstanding);
    }
    let submission = Submission {
        key: new_request_key()?,
        job_id: None,
    };
    remember(storage_key, submission)?;
    Ok(submission)
}

pub(super) fn new_request_key() -> Result<Uuid, String> {
    let mut random = [0; 16];
    web_sys::window()
        .and_then(|window| window.crypto().ok())
        .ok_or("Could not create a unique print request.")?
        .get_random_values_with_u8_array(&mut random)
        .map_err(|_| "Could not create a unique print request.")?;
    Ok(uuid::Builder::from_random_bytes(random).into_uuid())
}

fn jobs_path() -> String {
    format!("/v1/tenants/{TENANT}/jobs")
}

async fn request<T: DeserializeOwned>(
    path: &str,
    post: Option<(&str, String)>,
) -> Result<T, String> {
    let options = RequestInit::new();
    options.set_cache(RequestCache::NoStore);
    options.set_redirect(RequestRedirect::Error);
    if let Some((_, body)) = post.as_ref() {
        options.set_method("POST");
        options.set_body(&JsValue::from_str(body));
    }
    let request = Request::new_with_str_and_init(path, &options)
        .map_err(|_| "Could not prepare the service request.")?;
    if let Some((key, _)) = post {
        let headers = request.headers();
        headers
            .set("Content-Type", "application/json")
            .and_then(|_| headers.set("Idempotency-Key", key))
            .map_err(|_| "Could not prepare the job headers.")?;
    }
    let window = web_sys::window().ok_or("No browser window.")?;
    let response = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|_| "The service did not respond.")?
        .dyn_into::<Response>()
        .map_err(|_| "Could not read the service response.")?;
    if !response.ok() {
        return Err(match response.status() {
            401 | 403 => "The service did not authorize this request for the signed-in operator.",
            404 => "The requested revision, printer, or job is unavailable.",
            409 => "The service reported a conflict. Contact a supervisor about this request.",
            _ => "The service could not complete the request.",
        }
        .into());
    }
    let text = JsFuture::from(
        response
            .text()
            .map_err(|_| "Could not read the response body.")?,
    )
    .await
    .map_err(|_| "Could not read the response body.")?
    .as_string()
    .ok_or("The service returned an unreadable response.")?;
    serde_json::from_str(&text).map_err(|_| "The service returned an invalid response.".into())
}
