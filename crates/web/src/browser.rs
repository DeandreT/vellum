use editor::studio::{Artifact, Output, Studio, StudioError};
use leptos::prelude::*;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, BlobPropertyBag, File, HtmlAnchorElement, Url, UrlSearchParams};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

pub fn notice(state: RwSignal<Option<String>>, result: Result<(), impl std::fmt::Display>) {
    state.set(result.err().map(|error| error.to_string()));
}

pub fn mutate(
    studio: RwSignal<Studio>,
    message: RwSignal<Option<String>>,
    action: impl FnOnce(&mut Studio) -> Result<(), StudioError>,
) {
    let result = studio.try_update(action);
    if let Some(result) = result {
        notice(message, result);
        studio.with(store_url);
    }
}

pub fn from_url() -> Result<Studio, StudioError> {
    let params = web_sys::window()
        .and_then(|window| window.location().search().ok())
        .and_then(|query| UrlSearchParams::new_with_str(&query).ok());
    crate::route::from_params(|name| params.as_ref().and_then(|p| p.get(name)))
}

fn store_url(studio: &Studio) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(url) = window
        .location()
        .href()
        .ok()
        .and_then(|href| Url::new(&href).ok())
    else {
        return;
    };
    let params = url.search_params();
    if let Some(sample) = studio.sample {
        params.set("template", sample.id());
        if let Some(id) = studio.editor.selection().first() {
            params.set("element", id);
        } else {
            params.delete("element");
        }
    } else {
        params.delete("template");
        params.delete("element");
    }
    params.set("output", studio.output.id());
    params.set("zoom", &studio.zoom.to_string());
    params.set("grid", if studio.grid { "on" } else { "off" });
    if let Ok(history) = window.history() {
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&url.href()));
    }
}

pub fn read_file(
    input: Option<File>,
    file: RwSignal<Option<LocalFile>>,
    generation: RwSignal<u64>,
    loading: RwSignal<bool>,
    message: RwSignal<Option<String>>,
) {
    generation.update(|current| *current = current.wrapping_add(1));
    let version = generation.get_untracked();
    file.set(None);
    loading.set(false);
    let Some(input) = input else {
        return;
    };
    if input.size() > formats::MAX_INPUT_BYTES as f64 {
        message.set(Some("File exceeds the 64 MiB import limit.".into()));
        return;
    }
    loading.set(true);
    leptos::task::spawn_local(async move {
        let result = JsFuture::from(input.array_buffer()).await;
        if generation.try_get_untracked() != Some(version) {
            return;
        }
        loading.set(false);
        match result {
            Ok(buffer) => {
                let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
                file.set(Some(LocalFile {
                    name: input.name(),
                    bytes,
                }));
                message.set(None);
            }
            Err(error) => message.set(Some(js_error("Could not read the local file", &error))),
        }
    });
}

pub fn download(artifact: &Artifact, output: Output) -> Result<(), String> {
    download_as(artifact, output, &output.filename())
}

pub fn download_as(artifact: &Artifact, output: Output, filename: &str) -> Result<(), String> {
    download_bytes(&artifact.bytes, output.media_type(), filename)
}

pub fn download_bytes(bytes: &[u8], media_type: &str, filename: &str) -> Result<(), String> {
    let window = web_sys::window().ok_or("No browser window")?;
    let document = window.document().ok_or("No browser document")?;
    let body = document.body().ok_or("No browser body")?;
    let chunks = js_sys::Array::new();
    chunks.push(&js_sys::Uint8Array::from(bytes));
    let options = BlobPropertyBag::new();
    options.set_type(media_type);
    let blob = Blob::new_with_u8_array_sequence_and_options(&chunks, &options)
        .map_err(|e| js_error("Download", &e))?;
    let anchor = document
        .create_element("a")
        .map_err(|e| js_error("Download", &e))?
        .dyn_into::<HtmlAnchorElement>()
        .map_err(|_| "Could not create download link")?;
    let url = Url::create_object_url_with_blob(&blob).map_err(|e| js_error("Download", &e))?;
    anchor.set_download(filename);
    anchor.set_href(&url);
    anchor.set_hidden(true);
    if let Err(error) = body.append_child(&anchor) {
        let _ = Url::revoke_object_url(&url);
        return Err(js_error("Download", &error));
    }
    anchor.click();
    anchor.remove();
    leptos::prelude::set_timeout(
        move || {
            let _ = Url::revoke_object_url(&url);
        },
        std::time::Duration::from_secs(1),
    );
    Ok(())
}

pub fn copy_text(text: String, message: RwSignal<Option<String>>) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let navigator = window.navigator();
    let clipboard = js_sys::Reflect::get(navigator.as_ref(), &"clipboard".into())
        .ok()
        .and_then(|value| value.dyn_into::<web_sys::Clipboard>().ok());
    let Some(clipboard) = clipboard else {
        message.set(Some("Clipboard access requires HTTPS or localhost. You can select output text or download the file.".into()));
        return;
    };
    let pending = clipboard.write_text(&text);
    leptos::task::spawn_local(async move {
        let _ = message.try_update(|slot| {
            *slot = Some("Copying to clipboard…".into());
        });
        let result = JsFuture::from(pending).await;
        let _ = message.try_update(|slot| {
            *slot = Some(match result {
                Ok(_) => "Copied to clipboard.".to_owned(),
                Err(error) => js_error("Clipboard access failed", &error),
            });
        });
    });
}

fn js_error(context: &str, error: &JsValue) -> String {
    let detail = error.as_string().or_else(|| {
        js_sys::Reflect::get(error, &"message".into())
            .ok()?
            .as_string()
    });
    detail.map_or_else(
        || context.to_owned(),
        |detail| format!("{context}: {detail}"),
    )
}
