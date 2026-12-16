mod app;
mod batch_panel;
mod documents;
mod everyday;
mod input;
mod io;
mod panels;
mod presentation;
mod sheet_panel;
mod stage;
mod station;
mod stock_panel;

use app::Desktop;
use editor::studio::{Sample, Studio};
use gpui::{App, Application, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};

fn main() {
    if station::requested() {
        return;
    }
    let studio = match Studio::new(Sample::Carton) {
        Ok(studio) => studio,
        Err(error) => {
            eprintln!("Vellum: {error}");
            return;
        }
    };
    Application::new().run(move |cx: &mut App| {
        // GPUI's X11 and Wayland clients already stop when dropping their last
        // window. Calling quit inside X11's close callback reborrows the client.
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1390.0), px(910.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(900.0), px(620.0))),
            ..Default::default()
        };
        match cx.open_window(options, |window, cx| {
            window.set_window_title("Vellum Desktop — Warehouse labels");
            cx.new(|cx| {
                let desktop = Desktop::new(studio, cx);
                desktop.focus.focus(window);
                desktop
            })
        }) {
            Ok(_) => cx.activate(true),
            Err(error) => {
                eprintln!("Vellum: {error}");
                cx.quit();
            }
        }
    });
    formats::workstation::clear();
}
