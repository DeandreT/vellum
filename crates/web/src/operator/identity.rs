use std::cell::Cell;

use js_sys::Promise;
use leptos::prelude::*;
use uuid::Uuid;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

pub const STATION_SCOPE: &str = "Jobs.Operate";
pub const LIBRARY_SCOPE: &str = "Releases.Review";

#[derive(Clone, Copy)]
enum Access {
    Pending,
    Gateway,
    SignedIn(&'static str),
}

thread_local! {
    static ACCESS: Cell<Access> = const { Cell::new(Access::Pending) };
}

#[wasm_bindgen(inline_js = "
let auth;
export async function prepareVellumIdentity() {
    if (location.protocol !== 'https:') throw new Error('HTTPS required');
    const response = await fetch('/v1/browser-identity', {
        mode: 'same-origin', cache: 'no-store', redirect: 'error', credentials: 'omit'
    });
    // Only explicit route absence leaves authentication to the existing gateway.
    if (response.status === 404) return false;
    if (response.status !== 200) throw new Error('Identity configuration unavailable');
    const module = await import('/enterprise-auth/browser.mjs');
    await module.prepare(await response.json());
    auth = module;
    return true;
}
export function signInToVellum(scope) { return auth.signIn(scope); }
export function vellumAccessToken(scope) { return auth.token(scope); }
export function signOutOfVellum() { return auth.signOut(); }
")]
extern "C" {
    #[wasm_bindgen(js_name = prepareVellumIdentity)]
    fn prepare() -> Promise;
    #[wasm_bindgen(js_name = signInToVellum)]
    fn sign_in(scope: &str) -> Promise;
    #[wasm_bindgen(js_name = vellumAccessToken)]
    fn token(scope: &str) -> Promise;
    #[wasm_bindgen(js_name = signOutOfVellum)]
    fn sign_out() -> Promise;
}

pub(super) fn local_station() -> bool {
    web_sys::window().is_some_and(|window| {
        let location = window.location();
        location
            .protocol()
            .is_ok_and(|protocol| protocol == "http:")
            && location
                .hostname()
                .is_ok_and(|host| matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]"))
    })
}

pub async fn authorization(path: &str) -> Result<Option<String>, ()> {
    if !path.starts_with("/v1/tenants/") {
        return Err(());
    }
    if local_station() {
        return Ok(None);
    }
    let scope = match ACCESS.get() {
        Access::Gateway => return Ok(None),
        Access::Pending => return Err(()),
        Access::SignedIn(scope) => scope,
    };
    let result = JsFuture::from(token(scope)).await.map_err(|_| ())?;
    result
        .as_string()
        .filter(|value| !value.is_empty())
        .map(|value| Some(format!("Bearer {value}")))
        .ok_or(())
}

pub fn require(
    scope: &'static str,
    content: impl Fn(Option<Uuid>) -> AnyView + Send + 'static,
) -> AnyView {
    if local_station() {
        return content(None);
    }
    let ready = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let gateway = RwSignal::new(false);
    let subject = RwSignal::new(None::<Uuid>);
    let issue = RwSignal::new(None::<&'static str>);
    leptos::task::spawn_local(async move {
        match JsFuture::from(prepare())
            .await
            .ok()
            .and_then(|v| v.as_bool())
        {
            Some(false) => {
                ACCESS.set(Access::Gateway);
                gateway.set(true);
            }
            Some(true) => ready.set(true),
            None => issue.set(Some("Enterprise sign-in is unavailable for this site.")),
        }
    });
    let start = move |_| {
        if !ready.get_untracked() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        issue.set(None);
        // Initiate the MSAL popup while the activating click is still current.
        let popup = JsFuture::from(sign_in(scope));
        leptos::task::spawn_local(async move {
            let actor = popup
                .await
                .ok()
                .and_then(|value| value.as_string())
                .and_then(|value| value.parse::<Uuid>().ok());
            if let Some(actor) = actor {
                ACCESS.set(Access::SignedIn(scope));
                subject.set(Some(actor));
            } else {
                issue.set(Some(
                    "Sign-in did not finish. Check the popup and try again.",
                ));
            }
            busy.set(false);
        });
    };
    let end = move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        ACCESS.set(Access::Pending);
        subject.set(None);
        leptos::task::spawn_local(async move {
            let _ = JsFuture::from(sign_out()).await;
            if let Some(window) = web_sys::window() {
                let _ = window.location().reload();
            }
        });
    };
    let card = move || {
        view! {
            <div class="operator-card">
                {move || if subject.get().is_some() {
                    view! {
                        <p role="status">"Signed in for this tab"</p>
                        <button type="button" disabled=move || busy.get() on:click=end>"Sign out of this tab"</button>
                    }.into_any()
                } else {
                    view! {
                        <h2>"Sign in with Microsoft"</h2>
                        <button class="primary" type="button"
                            disabled=move || !ready.get() || busy.get() on:click=start>
                            "Sign in with Microsoft"
                        </button>
                    }.into_any()
                }}
                {move || issue.get().map(|message| view! { <p role="alert">{message}</p> })}
            </div>
        }
    };
    view! {
        {move || (ready.get() || issue.get().is_some()).then(card)}
        {move || if gateway.get() { Some(content(None)) } else {
            subject.get().map(|actor| content(Some(actor)))
        }}
    }
    .into_any()
}
