mod client;
mod job;
mod proof;

use std::sync::Arc;

use gpui::{
    App, Application, Bounds, Context, Div, Entity, FocusHandle, FontWeight, Image, ImageFormat,
    KeyDownEvent, ObjectFit, Render, RenderImage, Window, WindowBounds, WindowOptions, div, img,
    prelude::*, px, rgb, size,
};

use crate::input::{FieldEvent, InputLine};
use client::{Destination, Setup};
use job::{Outcome, Review, Session, State};

type Result<T> = std::result::Result<T, &'static str>;

pub(super) fn requested() -> bool {
    let mut args = std::env::args_os().skip(1);
    let Some(mode) = args.next() else {
        return false;
    };
    let kiosk = mode == "--kiosk";
    if (!kiosk && mode != "--operator") || args.next().is_some() {
        eprintln!("Use --operator or --kiosk from the station launcher.");
        return true;
    }
    Application::new().run(move |cx: &mut App| {
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1040.), px(750.)), cx);
        let options = WindowOptions {
            window_bounds: Some(if kiosk {
                WindowBounds::Fullscreen(bounds)
            } else {
                WindowBounds::Windowed(bounds)
            }),
            window_min_size: Some(size(px(760.), px(560.))),
            ..Default::default()
        };
        match cx.open_window(options, move |window, cx| {
            window.set_window_title(if kiosk {
                "Vellum — Scanner kiosk"
            } else {
                "Vellum — Print station"
            });
            cx.new(|cx| Station::new(kiosk, cx))
        }) {
            Ok(_) => cx.activate(true),
            Err(_) => {
                eprintln!("Couldn't open the station window.");
                cx.quit();
            }
        }
    });
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Review,
    Confirm,
    Submit,
}

impl Step {
    fn advance(self, key: &str) -> Self {
        match (self, key) {
            (Self::Review, "f4") => Self::Confirm,
            (Self::Confirm, "f8") => Self::Submit,
            _ => self,
        }
    }
}

#[cfg(test)]
#[test]
fn scanner_and_repeated_keys_cannot_submit_a_review() {
    assert_eq!(Step::Review.advance("enter").advance("f8"), Step::Review);
    let confirmed = Step::Review.advance("f4");
    assert_eq!(confirmed.advance("enter").advance("f4"), Step::Confirm);
    assert_eq!(confirmed.advance("f8"), Step::Submit);
}

enum Screen {
    Busy(&'static str),
    Stop(&'static str),
    Scan(&'static str),
    Review(Box<Review>, Arc<RenderImage>, Step),
    Check(&'static str),
    Status(State),
}

struct Station {
    kiosk: bool,
    session: Option<Arc<Session>>,
    field: Entity<InputLine>,
    focus: FocusHandle,
    screen: Screen,
    refocus: bool,
    retired: Option<Arc<RenderImage>>,
}

impl Station {
    fn new(kiosk: bool, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            let mut field = InputLine::new(String::new(), "Scan or type an order number", cx);
            field.large = true;
            field
        });
        cx.subscribe(&field, |view, _, event, cx| {
            if let FieldEvent::Commit(order) = event {
                view.lookup(order, cx);
            }
        })
        .detach();
        let open = cx
            .background_executor()
            .spawn(async { Setup::read().and_then(Session::open) });
        cx.spawn(async move |entity,cx| {
            let result = open.await;
            let _ = entity.update(cx,|view,cx| {
                view.screen = match result {
                    Ok((session,saved)) => {
                        view.session = Some(Arc::new(session));
                        if saved {Screen::Check("A request is saved for you. Check it before starting another order.")}
                        else {Screen::Scan("")}
                    }
                    Err(message) => Screen::Stop(message),
                };
                view.refocus = true;
                cx.notify();
            });
        }).detach();
        Self {
            kiosk,
            session: None,
            field,
            focus: cx.focus_handle(),
            screen: Screen::Busy("Checking station access…"),
            refocus: true,
            retired: None,
        }
    }

    fn lookup(&mut self, input: &str, cx: &mut Context<Self>) {
        if !matches!(self.screen, Screen::Scan(_)) {
            return;
        }
        let order = match job::scan(input) {
            Ok(order) => order.to_owned(),
            Err(message) => {
                self.screen = Screen::Scan(message);
                cx.notify();
                return;
            }
        };
        let Some(session) = self.session.clone() else {
            return;
        };
        self.field
            .update(cx, |field, cx| field.set_text(String::new(), cx));
        self.screen = Screen::Busy("Finding the published label…");
        self.refocus = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { session.lookup(order) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |view, cx| {
                view.screen = match result {
                    Ok(mut review) => {
                        let image =
                            Image::from_bytes(ImageFormat::Png, std::mem::take(&mut review.png));
                        match image.to_image_data(cx.svg_renderer()) {
                            Ok(image) => Screen::Review(Box::new(review), image, Step::Review),
                            Err(_) => Screen::Scan(proof::UNAVAILABLE),
                        }
                    }
                    Err(client::SIGN_IN) => Screen::Stop(client::SIGN_IN),
                    Err(message) => Screen::Scan(message),
                };
                view.refocus = true;
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Screen::Review(_, image, _) = &self.screen {
            self.retired = Some(image.clone());
            self.screen = Screen::Scan("");
            self.refocus = true;
            cx.notify();
        }
    }

    fn act(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        match (&mut self.screen, key) {
            (Screen::Scan(_), "enter") => {
                let order = self.field.read(cx).text().to_owned();
                return self.lookup(&order, cx);
            }
            (Screen::Review(_, _, step), "f4" | "f8") => {
                *step = step.advance(key);
                if *step != Step::Submit {
                    cx.notify();
                    return;
                }
            }
            (Screen::Check(_), "f5") => (),
            (Screen::Status(state), "f5") if !state.finished() => (),
            (Screen::Status(state), "f2") if state.finished() => {
                self.screen = match session.next(*state) {
                    Ok(()) => Screen::Scan(""),
                    Err(message) => Screen::Stop(message),
                };
                self.refocus = true;
                cx.notify();
                return;
            }
            (_, "escape") => return self.cancel(cx),
            _ => return,
        }
        let review = match std::mem::replace(
            &mut self.screen,
            Screen::Busy("Checking this request. Please wait…"),
        ) {
            Screen::Review(review, image, _) => {
                self.retired = Some(image);
                Some(*review)
            }
            _ => None,
        };
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { session.advance(review) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |view, cx| {
                view.screen = match result {
                    Ok(Outcome::Scan(reason)) => Screen::Scan(reason),
                    Ok(Outcome::Check(reason)) => Screen::Check(reason),
                    Ok(Outcome::Status(state)) => Screen::Status(state),
                    Err(message) => Screen::Stop(message),
                };
                view.refocus = true;
                cx.notify();
            });
        })
        .detach();
    }
}

fn heading(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(25.))
        .font_weight(FontWeight::BOLD)
        .child(text.into())
}

fn button(key: &'static str, label: &'static str, cx: &Context<Station>) -> gpui::Stateful<Div> {
    div()
        .id(key)
        .flex()
        .items_center()
        .justify_center()
        .min_h(px(50.))
        .px(px(14.))
        .rounded(px(8.))
        .cursor_pointer()
        .font_weight(FontWeight::BOLD)
        .bg(rgb(if key == "escape" { 0xe6ebf1 } else { 0xffc65c }))
        .hover(|s| s.bg(rgb(0xffda90)))
        .child(label)
        .on_click(cx.listener(move |v, _, _, cx| v.act(key, cx)))
}

impl Render for Station {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(image) = self.retired.take() {
            let _ = window.drop_image(image);
        }
        if std::mem::take(&mut self.refocus) {
            if matches!(self.screen, Screen::Scan(_)) {
                self.field.read(cx).focus.focus(window);
            } else {
                self.focus.focus(window);
            }
        }
        let setup = self.session.as_ref().map(|s| s.setup());
        let capture = setup.is_some_and(|s| s.destination == Destination::Capture);
        let mut header = div()
            .flex()
            .items_center()
            .justify_between()
            .p(px(20.))
            .bg(rgb(0x191f29))
            .text_color(rgb(0xffffff))
            .child(heading(if self.kiosk {
                "Vellum  /  Scanner kiosk"
            } else {
                "Vellum  /  Print station"
            }));
        let mut body = div().flex().flex_col().gap(px(16.)).flex_1().min_w(px(0.));
        if let Some(s) = setup {
            header = header.child(
                div()
                    .text_color(rgb(0xffda90))
                    .font_weight(FontWeight::BOLD)
                    .child(if capture {
                        "TEST CAPTURE · No printing"
                    } else {
                        "LIVE · Sends to printer"
                    }),
            );
            body = body.child(format!("{}  /  {}", s.site_name, s.destination_name));
        }
        let mut workspace = div().flex().items_start().gap(px(24.)).p(px(24.));
        body=match &self.screen {
            Screen::Busy(message)=>body.child(heading(*message)),
            Screen::Stop(message)=>body.child(heading("Station paused")).child(*message),
            Screen::Scan(message)=>body.child(heading("Scan an order"))
                .child("Or type the number, including any zeros at the start.")
                .child(self.field.clone()).child(button("enter","Look up order   ↵",cx))
                .child(div().text_color(rgb(0x932d20)).child(*message)),
            Screen::Review(review,image,confirmed)=>{
                let width=(window.viewport_size().width*0.42).min(px(480.));
                workspace=workspace.child(div().w(width).h(width*1.5).flex_shrink_0().bg(rgb(0xffffff))
                    .child(img(image.clone()).object_fit(ObjectFit::Contain).size_full()));
                let mut details=body.child(heading(format!("Order {}",review.order)))
                    .child(format!("Published revision {}  ·  4 × 6 in  ·  1 label",review.revision));
                if let Some(form)=&review.form {
                    details=details.child(heading(form.title.clone()))
                        .children(form.fields.iter().map(|field|div().child(field.label.clone())));
                }
                if *confirmed == Step::Confirm {
                    details.child(if capture {"Capture this label for testing?"} else {"Send one label to this printer?"})
                        .child(button("f8",if capture {"Capture test label   F8"} else {"Send to printer   F8"},cx))
                        .child(button("escape","Different order   Esc",cx))
                } else {
                    details.child("Check the order, label and destination before continuing.")
                        .child(button("escape","Different order   Esc",cx))
                        .child(button("f4","I’ve checked the label   F4",cx))
                }
            }
            Screen::Check(message)=>body.child(heading("Request saved · outcome unknown")).child(*message)
                .child("Check uses the same request and may complete delivery. Do not start another print.")
                .child(button("f5","Check existing job   F5",cx)),
            Screen::Status(state)=>{
                let details=body.child(heading("Job status")).child(state.message());
                if state.finished() {details.child(button("f2","Next order   F2",cx))}
                else {details.child(button("f5","Check existing job   F5",cx))}
            }
        };
        div()
            .id("station")
            .size_full()
            .overflow_y_scroll()
            .bg(rgb(0xf6f8fb))
            .text_color(rgb(0x192332))
            .text_size(px(17.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                if !event.is_held {
                    view.act(event.keystroke.key.as_str(), cx);
                }
            }))
            .child(header)
            .child(workspace.child(body))
    }
}
