use super::{Desktop, SidePanel, action, column, gold, hint, row, title};
use crate::{documents, io};
use editor::studio::{StudioError, font_review::Review};
use formats::workstation;
use gpui::{Context, Div, PathPromptOptions, div, prelude::*, px, rgb};
use ir::{Dpi, FontIdentity};
use std::path::{Path, PathBuf};

pub(crate) struct Panel {
    review: Review,
    path: PathBuf,
    dpi: Dpi,
    installed: Vec<FontIdentity>,
    message: String,
    license: bool,
    fingerprints: Option<usize>,
    mapping_failed: bool,
}

impl Panel {
    pub(crate) fn mapping_failed(&mut self, error: String) {
        self.message = error;
        self.mapping_failed = true;
    }
}

impl Desktop {
    pub(crate) fn begin_review(
        &mut self,
        path: &Path,
        bytes: &[u8],
        mapping: Option<&[u8]>,
        dpi: Dpi,
        cx: &mut Context<Self>,
    ) -> Result<bool, StudioError> {
        let Some(review) = Review::prepare(&path.to_string_lossy(), bytes, mapping)? else {
            return Ok(false);
        };
        self.drag = None;
        self.ui.mapping_source = None;
        self.notice.clear();
        self.font_review = Some(Panel {
            review,
            path: path.into(),
            dpi,
            installed: vec![],
            message: String::new(),
            license: false,
            fingerprints: None,
            mapping_failed: false,
        });
        self.busy = true;
        self.ui.picker = true;
        let task = cx
            .background_executor()
            .spawn(async { workstation::discover() });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |v, cx| {
                v.busy = false;
                v.ui.picker = false;
                if let Some(panel) = &mut v.font_review {
                    match result {
                        Ok(faces) => panel.installed = faces,
                        Err(e) => {
                            panel.message =
                                format!("Could not check installed fonts. Choose a local file. {e}")
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        Ok(true)
    }

    pub(crate) fn cancel_review(&mut self, cx: &mut Context<Self>) {
        self.font_review = None;
        self.notice = "Opening canceled. Your label hasn’t changed.".into();
        cx.notify();
    }

    fn finish_review(&mut self, cx: &mut Context<Self>) {
        let Some(mut panel) = self.font_review.take() else {
            return;
        };
        let previous = self.studio.dpi;
        self.studio.dpi = panel.dpi;
        match panel.review.commit(&mut self.studio) {
            Ok(()) => {
                self.panel = SidePanel::Inspector;
                self.changed_document(cx);
                self.notice = documents::BTW_OPENED.into();
                self.remember(panel.path);
            }
            Err(e) => {
                self.studio.dpi = previous;
                panel.message = e.to_string();
                self.font_review = Some(panel);
            }
        }
        cx.notify();
    }

    fn select_face(&mut self, key: String, cx: &mut Context<Self>) {
        self.busy = true;
        self.ui.picker = true;
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Link a local font (.ttf or .otf)".into()),
        });
        cx.spawn(async move |entity, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(paths))) => {
                    cx.background_executor()
                        .spawn(async move {
                            paths
                                .first()
                                .map(|path| io::read_label(path).map_err(|e| e.to_string()))
                                .transpose()
                        })
                        .await
                }
                Ok(Ok(None)) => Ok(None),
                _ => Err("Could not open the font chooser.".to_owned()),
            };
            let _ = entity.update(cx, |v, cx| {
                v.busy = false;
                v.ui.picker = false;
                if let Some(panel) = &mut v.font_review {
                    match result {
                        Ok(Some(bytes)) => {
                            panel.message = panel
                                .review
                                .select_file(&key, bytes)
                                .err()
                                .map(|e| e.to_string())
                                .unwrap_or_default()
                        }
                        Ok(None) => (),
                        Err(e) => {
                            panel.review.failed_selection(&key);
                            panel.message = e;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

pub(super) fn render(panel: &Panel, cx: &Context<Desktop>) -> Div {
    let mut body=column().gap(px(12.)).p(px(24.)).flex_shrink_0()
        .child(title("Fonts and layout",25.))
        .child(hint("Link an exact face or approve a replacement. Replacements may change spacing. Local font files stay in this session and are not embedded in the label."));
    let mut next = 0usize;
    for (index, request) in panel
        .review
        .requests(&panel.installed)
        .into_iter()
        .enumerate()
    {
        let mut card = column()
            .gap(px(9.))
            .p(px(16.))
            .rounded(px(10.))
            .bg(rgb(0xffffff))
            .flex_shrink_0()
            .child(title(request.description, 18.));
        for detail in request.details {
            card = card.child(hint(detail));
        }
        if request.selectable {
            let key = request.key.clone();
            card = card.child(
                action(("local-face", index), "Link a local font…")
                    .on_click(cx.listener(move |v, _, _, cx| v.select_face(key.clone(), cx))),
            );
        }
        for choice in request.choices {
            next += 1;
            let key = request.key.clone();
            card = card.child(
                action(("face-choice", next), choice.label.clone()).on_click(cx.listener(
                    move |v, _, _, cx| {
                        if let Some(panel) = &mut v.font_review {
                            panel.message = panel
                                .review
                                .choose(&key, choice.clone())
                                .err()
                                .map(|e| e.to_string())
                                .unwrap_or_default();
                            cx.notify();
                        }
                    },
                )),
            );
        }
        if !request.fingerprints.is_empty() {
            let shown = panel.fingerprints == Some(index);
            let label = if shown {
                "Hide font fingerprints"
            } else {
                "Compare font fingerprints"
            };
            card = card.child(action(("fingerprints", index), label).on_click(cx.listener(
                move |v, _, _, cx| {
                    if let Some(panel) = &mut v.font_review {
                        panel.fingerprints = (!shown).then_some(index);
                        cx.notify();
                    }
                },
            )));
            if shown {
                for fingerprint in request.fingerprints {
                    card = card.child(hint(fingerprint));
                }
            }
        }
        body = body.child(card);
    }
    for issue in panel.review.blockers() {
        body = body.child(hint(issue).text_color(rgb(0xa73524)));
    }
    body = body.child(
        action("font-license", "Bundled Carlito license").on_click(cx.listener(|v, _, _, cx| {
            if let Some(panel) = &mut v.font_review {
                panel.license = !panel.license;
                cx.notify();
            }
        })),
    );
    if panel.license {
        body = body.child(hint(workstation::CARLITO_LICENSE));
    }
    let mut bar = row().px(px(24.)).py(px(15.)).flex_wrap().child(
        action("cancel-review", "Cancel").on_click(cx.listener(|v, _, _, cx| v.cancel_review(cx))),
    );
    if documents::is_btw(&panel.path) {
        let path = panel.path.clone();
        bar = bar.child(
            action("map-review", "Choose mapping JSON…").on_click(cx.listener(
                move |v, _, _, cx| {
                    v.replace(documents::Action::MapBtw(path.clone()), cx);
                },
            )),
        );
    }
    if panel.mapping_failed {
        bar = bar.child(hint("Choose a valid mapping or cancel."));
    } else if panel.review.ready() {
        bar = bar.child(
            gold("open-review", "Open a copy")
                .on_click(cx.listener(|v, _, _, cx| v.finish_review(cx))),
        );
    } else {
        bar = bar.child(hint("Resolve the listed issues before opening."));
    }
    column()
        .size_full()
        .text_size(px(16.))
        .child(
            div()
                .id("font-review")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .child(body),
        )
        .when(!panel.message.is_empty(), |d| {
            d.child(
                hint(panel.message.clone())
                    .px(px(24.))
                    .text_color(rgb(0xa73524)),
            )
        })
        .child(bar)
}
