use super::*;
use editor::studio::font_review::{Request, Review};

#[derive(Clone, Copy)]
pub(super) struct Panel {
    review: RwSignal<Option<Review>>,
    error: Status,
    loading: RwSignal<bool>,
    version: RwSignal<u64>,
}

impl Panel {
    pub(super) fn new(label: RwSignal<u64>, mapping: RwSignal<u64>) -> Self {
        let panel = Self {
            review: RwSignal::new(None),
            error: RwSignal::new(None),
            loading: RwSignal::new(false),
            version: RwSignal::new(0),
        };
        Effect::new(move |_| {
            label.track();
            mapping.track();
            panel.version.update(|v| *v = v.wrapping_add(1));
            panel.loading.set(false);
            panel.review.set(None);
            panel.error.set(None);
        });
        panel
    }
    pub(super) fn active(self) -> bool {
        self.review.with(Option::is_some)
    }
    pub(super) fn blocked(self) -> bool {
        self.loading.get() || self.review.with(|r| r.as_ref().is_some_and(|r| !r.ready()))
    }
    /// Return false only when the original plain-file path should handle it.
    pub(super) fn prepare(
        self,
        file: &LocalFile,
        mapping: ImportFile,
        studio: State,
        opened: impl FnOnce(),
    ) -> bool {
        self.error.set(None);
        if !self.review.with_untracked(Option::is_some) {
            match mapping.file.with_untracked(|m| {
                Review::prepare(
                    &file.name,
                    &file.bytes,
                    m.as_ref().map(|m| m.bytes.as_slice()),
                )
            }) {
                Ok(None) => return false,
                Ok(Some(review)) => self.review.set(Some(review)),
                Err(e) => self.error.set(Some(e.to_string())),
            }
        } else if everyday::replace_allowed(studio, true) {
            let result = self
                .review
                .try_update(|r| studio.try_update(|s| r.as_mut().unwrap().commit(s)));
            match result.flatten() {
                Some(Ok(())) => opened(),
                Some(Err(e)) => self.error.set(Some(e.to_string())),
                None => (),
            }
        }
        true
    }
    fn select(self, key: String, file: web_sys::File) {
        self.error.set(None);
        self.loading.set(true);
        let version = self.version.get_untracked();
        leptos::task::spawn_local(async move {
            let result = if file.size() > 16_777_216. {
                Err("Choose a font file up to 16 MiB.".to_string())
            } else {
                wasm_bindgen_futures::JsFuture::from(file.array_buffer())
                    .await
                    .map(|buffer| js_sys::Uint8Array::new(&buffer).to_vec())
                    .map_err(|_| "Could not read the selected font. Choose it again.".to_owned())
            };
            if self.version.try_get_untracked() != Some(version) {
                return;
            }
            self.loading.set(false);
            self.review.update(|review| {
                if let Some(review) = review {
                    if result.is_err() {
                        review.failed_selection(&key);
                    }
                    let result = result.and_then(|bytes| {
                        review.select_file(&key, bytes).map_err(|e| e.to_string())
                    });
                    self.error.set(result.err());
                }
            });
        });
    }
    fn request(self, request: Request) -> impl IntoView {
        let key = StoredValue::new(request.key);
        view! {
            <section>
                <strong>{request.description}</strong>
                {request.details.into_iter().map(|text|view!{<p>{text}</p>}).collect_view()}
                {request.selectable.then(||view!{
                    <label>"Link a local font"
                        <input type="file" accept=".ttf,.otf" disabled=move ||self.loading.get() on:change=move |ev|{
                            let input=event_target::<HtmlInputElement>(&ev);
                            if let Some(file)=input.files().and_then(|files|files.get(0)){
                                input.set_value("");
                                self.select(key.get_value(),file);
                            }
                        }/>
                    </label>
                })}
                {request.choices.into_iter().map(|choice|{
                    let label=choice.label.clone();
                    view!{
                        <button type="button" disabled=move ||self.loading.get() on:click=move |_|{
                            self.review.update(|r|if let Some(review)=r {
                                self.error.set(review.choose(&key.get_value(),choice.clone()).err().map(|e|e.to_string()));
                            });
                        }>{label}</button>
                    }
                }).collect_view()}
                {(!request.fingerprints.is_empty()).then(||view!{
                    <details>
                        <summary>"Compare font fingerprints"</summary>
                        {request.fingerprints.into_iter().map(|text|view!{<p>{text}</p>}).collect_view()}
                    </details>
                })}
            </section>
        }
    }
    pub(super) fn view(self) -> impl IntoView {
        view! {
            {move ||self.review.with(|review|review.as_ref().map(|review|{
                let requests=review.requests(&[]);
                view!{
                    <div class="font-review">
                        <h3>"Fonts and layout"</h3>
                        <p>"Choose the original font file or approve a replacement. A replacement can change spacing. Linked files stay in this tab and are not embedded in your label."</p>
                        {requests.into_iter().map(|request|self.request(request)).collect_view()}
                        <details><summary>"Bundled Carlito license"</summary><pre>{formats::workstation::CARLITO_LICENSE}</pre></details>
                        {review.blockers().into_iter().map(|issue|view!{<p class="problem">{issue}</p>}).collect_view()}
                        <strong>{if review.ready(){"Ready to open a copy"}else{"Resolve the issues above before opening."}}</strong>
                    </div>
                }
            }))}
            <p class="problem" role="alert">{move ||self.error.get()}</p>
        }
    }
}
