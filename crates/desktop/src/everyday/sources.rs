//! Local choices belong to Studio. A picker holds only its pending load token.
use gpui::{Context, Div, PathPromptOptions, prelude::*, px};

use super::{Desktop, column, hint, panels, row, title};
use crate::io;

impl Desktop {
    pub(super) fn source_changed(&mut self, message: String, cx: &mut Context<Self>) {
        // Supersede any in-flight render even when a choice was rejected.
        self.sync_fields(cx);
        self.refresh(cx);
        self.notice = message;
        cx.notify();
    }

    fn choose_sets(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let token = self.studio.begin_btw_sources();
        self.busy = true;
        self.ui.picker = true;
        self.source_changed(String::new(), cx);
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Replace choices from local JSON".into()),
        });
        cx.spawn(async move |entity, cx| {
            let file = match prompt.await {
                Ok(Ok(Some(paths))) => {
                    cx.background_executor()
                        .spawn(async move {
                            let path = paths.first().ok_or("Choose a local file.")?;
                            let name = path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned();
                            let bytes = io::read_label(path)
                                .map_err(|_| "Cannot read the local record sets.")?;
                            Ok((name, bytes))
                        })
                        .await
                }
                Ok(Ok(None)) => Err("Canceled. No record set is active."),
                _ => Err("Could not open the file chooser."),
            };
            let _ = entity.update(cx, |v, cx| {
                v.busy = false;
                v.ui.picker = false;
                let message = match file {
                    Ok((name, bytes)) => match v.studio.load_btw_sources(token, &bytes) {
                        Ok(()) => format!("{name} · Choose a record set to preview."),
                        Err(e) => e.to_string(),
                    },
                    Err(e) => e.into(),
                };
                v.source_changed(message, cx);
            });
        })
        .detach();
    }
}

pub(crate) fn panel(v: &Desktop, cx: &Context<Desktop>) -> Div {
    let mut panel = column()
        .flex_shrink_0()
        .gap(px(7.))
        .child(title("Local record sets", 16.))
        .child(hint("Name a CSV choice or replace all choices with typed JSON. Omit the selector column. Rows stay in this session."))
        .child(v.choice_name.clone())
        .child(row().flex_wrap()
            .child(panels::button("link-csv", "Add / replace CSV", false).on_click(cx.listener(|v,_,_,cx| {
                if v.busy { return; }
                let name = v.choice_name.read(cx).text().trim().to_owned();
                if name.is_empty() {
                    v.notice = "Enter a choice name first.".into();
                    cx.notify();
                    return;
                }
                let token = v.studio.begin_btw_add(&name);
                v.source_changed(String::new(),cx);
                v.choose_list_for(Some((token,name)),cx);
            })))
            .child(panels::button("link-sets", "Replace from JSON", false)
                .on_click(cx.listener(|v,_,_,cx|v.choose_sets(cx)))))
        .child(panels::button("manual-entry", "Manual entry · clear sets", false)
            .on_click(cx.listener(|v,_,_,cx| {
                v.studio.clear_btw_sources();
                v.choice_name.update(cx,|line,cx|line.set_text(String::new(),cx));
                v.source_changed(String::new(),cx);
            })));
    let choices = v.studio.btw_choices();
    if choices.is_empty() {
        return panel;
    }
    let active = v.studio.btw_selection();
    let mut options = column().gap(px(4.)).flex_shrink_0();
    for (i, choice) in choices.into_iter().enumerate() {
        let name = choice.to_owned();
        options = options.child(
            panels::button(
                ("source", i),
                name.clone(),
                active.is_some_and(|(a, _)| a == choice),
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                let result = v.studio.select_btw_source(&name);
                v.source_changed(result.err().map(|e| e.to_string()).unwrap_or_default(), cx);
            })),
        );
    }
    if let Some((choice, index)) = active {
        let count = v.studio.btw_rows().len();
        panel = panel.child(hint(format!("{choice} · Row {} of {count}", index + 1)));
        let mut steps = row();
        for (label, target) in [
            ("Previous", index.checked_sub(1)),
            ("Next", Some(index + 1)),
        ] {
            if let Some(target) = target.filter(|n| *n < count) {
                steps = steps.child(panels::button(label, label, false).on_click(cx.listener(
                    move |v, _, _, cx| {
                        let result = v.studio.select_btw_row(target);
                        v.source_changed(
                            result.err().map(|e| e.to_string()).unwrap_or_default(),
                            cx,
                        );
                    },
                )));
            }
        }
        panel = panel.child(steps);
    } else {
        panel = panel.child(hint("Choose a record set to preview."));
    }
    panel.child(options)
}
