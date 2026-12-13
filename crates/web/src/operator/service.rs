use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Request, RequestCache, RequestInit, RequestMode, RequestRedirect, Response};

use super::identity;

#[derive(Debug)]
pub enum Error {
    Status(u16, Option<String>),
    Encode,
    Decode,
    SignIn,
    Unavailable,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::Status(409, Some(code)) if code == "stale_publication" => {
                "The publication changed. Look up the order again."
            }
            Self::Status(410, Some(code)) if code == "lookup_expired" => {
                "The order lookup expired. Look up the order again."
            }
            Self::Status(401 | 403, _) => "This operator isn’t authorized for the request.",
            Self::Status(404, _) => "The order or job is unavailable at this station.",
            Self::Status(409, _) => "The service reported a conflict. Contact a supervisor.",
            Self::Status(422, _) => "The service rejected these request details.",
            Self::Status(_, _) => "The service could not complete the request.",
            Self::Encode => "Could not prepare the service request.",
            Self::Decode => "The service returned an invalid response.",
            Self::SignIn => "Sign out of this tab and sign in to Vellum again.",
            Self::Unavailable => "The service did not respond.",
        };
        f.write_str(message)
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(alias = "error")]
    code: String,
}

pub async fn get<T: DeserializeOwned>(path: &str) -> Result<T, Error> {
    let response = fetch(path, None, None).await?;
    serde_json::from_str(&response).map_err(|_| Error::Decode)
}

pub async fn post<T: DeserializeOwned>(
    path: &str,
    payload: &impl Serialize,
    key: Option<Uuid>,
) -> Result<T, Error> {
    let body = serde_json::to_string(payload).map_err(|_| Error::Encode)?;
    let response = fetch(path, Some(&body), key).await?;
    serde_json::from_str(&response).map_err(|_| Error::Decode)
}

async fn fetch(path: &str, body: Option<&str>, key: Option<Uuid>) -> Result<String, Error> {
    let response = send(path, body, key).await?;
    let status = response.status();
    let text = JsFuture::from(response.text().map_err(|_| Error::Decode)?)
        .await
        .ok()
        .and_then(|body| body.as_string());
    if response.ok() {
        text.ok_or(Error::Decode)
    } else {
        let code = text
            .and_then(|body| serde_json::from_str::<ErrorBody>(&body).ok())
            .map(|body| body.code);
        Err(Error::Status(status, code))
    }
}

pub async fn package(path: &str) -> Result<(web_sys::Headers, Vec<u8>), Error> {
    let response = send(path, None, None).await?;
    let headers = response.headers();
    if response.status() != 200
        || headers.get("content-type").ok().flatten().as_deref() != Some("application/octet-stream")
    {
        return Err(Error::Decode);
    }
    let buffer = JsFuture::from(response.array_buffer().map_err(|_| Error::Decode)?)
        .await
        .map_err(|_| Error::Decode)?;
    Ok((headers, js_sys::Uint8Array::new(&buffer).to_vec()))
}

async fn send(path: &str, body: Option<&str>, key: Option<Uuid>) -> Result<Response, Error> {
    let options = RequestInit::new();
    options.set_mode(RequestMode::SameOrigin);
    options.set_cache(RequestCache::NoStore);
    options.set_redirect(RequestRedirect::Error);
    if let Some(body) = body {
        options.set_method("POST");
        options.set_body(&JsValue::from_str(body));
    }
    let request = Request::new_with_str_and_init(path, &options).map_err(|_| Error::Encode)?;
    if let Some(value) = identity::authorization(path)
        .await
        .map_err(|_| Error::SignIn)?
    {
        request
            .headers()
            .set("Authorization", &value)
            .map_err(|_| Error::Encode)?;
    }
    if body.is_some() {
        request
            .headers()
            .set("Content-Type", "application/json")
            .map_err(|_| Error::Encode)?;
    }
    if let Some(key) = key {
        request
            .headers()
            .set("Idempotency-Key", &key.to_string())
            .map_err(|_| Error::Encode)?;
    }
    let window = web_sys::window().ok_or(Error::Unavailable)?;
    let response = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|_| Error::Unavailable)?
        .dyn_into::<Response>()
        .map_err(|_| Error::Decode)?;
    Ok(response)
}
