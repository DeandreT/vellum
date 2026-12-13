use super::{connected::Publication, identity, service};
use crate::browser::download_bytes;
use ir::{RevisionPackage, Sha256Digest};
use leptos::prelude::*;
use serde::Deserialize;
use std::sync::Arc;
use uuid::Uuid;
use web_sys::{SubmitEvent, UrlSearchParams};

const MISMATCH: &str = "The package does not match the requested revision. Refresh the release.";

#[derive(Clone, Copy)]
struct Label {
    tenant: Uuid,
    label: Uuid,
}

impl Label {
    fn path(self, endpoint: &str) -> String {
        format!(
            "/v1/tenants/{}/labels/{}/{endpoint}",
            self.tenant, self.label
        )
    }
}

impl Label {
    pub fn package_path(self, number: u64) -> String {
        self.path(&format!("versions/{number}/package"))
    }
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
struct Revision {
    revision_id: Uuid,
    revision_number: u64,
    package_sha256: Sha256Digest,
}

#[derive(Deserialize)]
struct Candidate {
    #[serde(flatten)]
    revision: Revision,
    stage: String,
}

#[derive(Deserialize)]
struct Snapshot {
    candidate: Option<Candidate>,
    published: Option<Publication>,
}

impl Snapshot {
    /// Historical identities come only from the authorized version response.
    /// Compare any matching current pointer too, never use it as a fallback.
    pub fn verify_package(
        &self,
        requested: u64,
        id: &str,
        number: &str,
        digest: &str,
        bytes: &[u8],
    ) -> Result<Revision, &'static str> {
        let revision = Revision {
            revision_id: id.parse().map_err(|_| MISMATCH)?,
            revision_number: number.parse().map_err(|_| MISMATCH)?,
            package_sha256: Sha256Digest::try_from(digest.to_owned()).map_err(|_| MISMATCH)?,
        };
        if requested == 0
            || revision.revision_id.is_nil()
            || revision.revision_number != requested
            || bytes.is_empty()
            || Sha256Digest::of(bytes) != revision.package_sha256
            || self.candidate.as_ref().is_some_and(|candidate| {
                candidate.revision.revision_number == requested && candidate.revision != revision
            })
            || self.published.as_ref().is_some_and(|active| {
                active.revision_number == requested
                    && (active.revision_id != revision.revision_id
                        || active.package_sha256 != revision.package_sha256)
            })
        {
            return Err(MISMATCH);
        }
        Ok(revision)
    }
}

impl Revision {
    pub fn filename(&self) -> String {
        format!(
            "revision-{}-{}.vpack",
            self.revision_number, self.revision_id
        )
    }

    pub fn review_command(&self, prior: Option<&Self>) -> String {
        let mut command = format!(
            "vellum review {} --expected-sha256 {}",
            self.filename(),
            self.package_sha256.as_str()
        );
        if let Some(prior) = prior {
            command.push_str(&format!(
                " --against {} --against-sha256 {}",
                prior.filename(),
                prior.package_sha256.as_str()
            ));
        }
        command
    }
}

fn params() -> Option<UrlSearchParams> {
    let query = web_sys::window()?.location().search().ok()?;
    UrlSearchParams::new_with_str(&query).ok()
}

pub fn selected() -> bool {
    params().and_then(|p| p.get("mode")).as_deref() == Some("release")
}

fn label_from_url() -> Option<Label> {
    let p = params()?;
    let id = |key: &str| p.get(key)?.parse::<Uuid>().ok().filter(|id| !id.is_nil());
    Some(Label {
        tenant: id("tenant")?,
        label: id("label")?,
    })
}

pub fn app() -> impl IntoView {
    let label = label_from_url();
    view! {
        <main class="operator">
            <header class="top"><h1>"Label library"</h1></header>
            {match label {
                None => view! { <p role="alert">"Open a valid tenant and label link."</p> }.into_any(),
                Some(label) => identity::require(identity::LIBRARY_SCOPE, move |_| {
                    load_library(label).into_any()
                }),
            }}
        </main>
    }
}

fn load_library(label: Label) -> impl IntoView {
    let result = RwSignal::new(None::<Result<Arc<Snapshot>, String>>);
    leptos::task::spawn_local(async move {
        let snapshot = service::get::<Snapshot>(&label.path("release")).await;
        result.set(Some(snapshot.map(Arc::new).map_err(|_| {
            "Cannot read this label. Check access and reload the page.".to_owned()
        })));
    });
    move || match result.get() {
        None => view! { <p role="status">"Loading publication…"</p> }.into_any(),
        Some(Err(message)) => view! { <p role="alert">{message}</p> }.into_any(),
        Some(Ok(snapshot)) => library(label, snapshot).into_any(),
    }
}

fn library(label: Label, snapshot: Arc<Snapshot>) -> impl IntoView {
    let active = snapshot.published.as_ref().map_or_else(
        || "No active publication".to_owned(),
        |p| {
            format!(
                "Active version {} · activation {} · {}",
                p.revision_number, p.activation, p.revision_id
            )
        },
    );
    let candidate = snapshot.candidate.as_ref().map(|c| {
        format!(
            "Candidate {} · {} · {}",
            c.revision.revision_number, c.stage, c.revision.revision_id
        )
    });
    view! {
        <div class="operator-workspace hosted-library">
            <section class="operator-card">
                <h2>"Publication at page load"</h2>
                <code>{label.label.to_string()}</code>
                <p>{active}</p>
                {candidate.map(|text| view! { <p>{text}</p> })}
                <p>"Reload to check for changes. Downloading a retained version does not activate it."</p>
            </section>
            {downloads(label, snapshot)}
        </div>
    }
}

struct Package {
    revision: Revision,
    name: String,
    form: Option<ir::OperatorForm>,
}

async fn download(label: Label, snapshot: &Snapshot, number: u64) -> Result<Package, String> {
    let (headers, bytes) = service::package(&label.package_path(number))
        .await
        .map_err(|error| match error {
            service::Error::Status(401 | 403 | 404, _) => {
                "This version is unavailable. Check reviewer access and retention.".to_owned()
            }
            _ => "Could not fetch this version. Refresh the release and try again.".to_owned(),
        })?;
    let header = |name| {
        headers
            .get(name)
            .ok()
            .flatten()
            .ok_or("Missing retained package identity. Refresh the release.")
    };
    let revision = snapshot.verify_package(
        number,
        &header("X-Vellum-Revision-Id")?,
        &header("X-Vellum-Revision-Number")?,
        &header("X-Vellum-Package-Sha256")?,
        &bytes,
    )?;
    let template = RevisionPackage::reopen(&bytes, &revision.package_sha256)
        .map_err(|_| "Cannot verify the retained label package.")?;
    download_bytes(&bytes, "application/octet-stream", &revision.filename())?;
    Ok(Package {
        revision,
        name: template.name,
        form: template.operator_form,
    })
}

fn downloads(label: Label, snapshot: Arc<Snapshot>) -> impl IntoView {
    let busy = RwSignal::new(false);
    let number = RwSignal::new(String::new());
    let notice = RwSignal::new(None::<String>);
    let verified = RwSignal::new(Vec::<Arc<Package>>::new());
    let candidate = snapshot
        .candidate
        .as_ref()
        .filter(|c| c.stage == "in_review")
        .map(|c| c.revision.revision_number);
    let fetch = move |requested: u64| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        notice.set(None);
        let snapshot = snapshot.clone();
        leptos::task::spawn_local(async move {
            match download(label, &snapshot, requested).await {
                Ok(package) => verified.update(|items| {
                    items.retain(|item| item.revision.revision_number != requested);
                    items.push(Arc::new(package));
                    if items.len() > 2 {
                        items.remove(0);
                    }
                }),
                Err(message) => notice.set(Some(message)),
            }
            busy.set(false);
        });
    };
    let fetch_candidate = fetch.clone();
    let reopen = move |event: SubmitEvent| {
        event.prevent_default();
        match number.get_untracked().trim().parse::<u64>() {
            Ok(n) if n > 0 => fetch(n),
            _ => notice.set(Some("Enter a positive version number.".into())),
        }
    };
    view! {
        <section class="operator-card release-library" aria-label="Review packages">
            <h2>"Review packages"</h2>
            <p>"Reviewer access is required. Check the revision ID and whole-package SHA-256 against the intended version."</p>
            {candidate.map(|n| view! {
                <button class="download-candidate" type="button" disabled=move || busy.get()
                    on:click=move |_| fetch_candidate(n)>{format!("Download candidate · version {n}")}</button>
            })}
            <form on:submit=reopen>
                <label><span>"Retained version number"</span>
                    <input required inputmode="numeric" disabled=move || busy.get()
                        on:input=move |event| number.set(event_target_value(&event))/>
                </label>
                <button type="submit" disabled=move || busy.get()>"Download version"</button>
            </form>
            {move || notice.get().map(|message| view! { <p role="alert">{message}</p> })}
            <div role="status">
                {move || {
                    let mut items = verified.get();
                    items.sort_by_key(|item| item.revision.revision_number);
                    let latest = items.pop()?;
                    let command = latest.revision.review_command(items.first().map(|p| &p.revision));
                    items.push(latest);
                    Some(view! {
                        {items.into_iter().map(|item| view! {
                            <p class="verified-version">
                                <strong>{format!("Verified version {}", item.revision.revision_number)}</strong>
                                <code>{item.revision.revision_id.to_string()}</code>
                                <code>{item.revision.package_sha256.as_str().to_owned()}</code>
                            </p>
                            <h3>{item.name.clone()}</h3>
                            {item.form.as_ref().map(|form| view! {
                                <p>{form.title.clone()}</p>
                                <ol>{form.fields.iter().map(|field| view! {
                                    <li>{field.label.clone()}</li>
                                }).collect_view()}</ol>
                            })}
                        }).collect_view()}
                        <p>"Review the downloaded files in the CLI:" <code>{command}</code></p>
                    })
                }}
            </div>
        </section>
    }
}
