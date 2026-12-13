#[cfg(target_arch = "wasm32")]
mod app;
#[cfg(any(test, target_arch = "wasm32"))]
mod authoring;
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
mod canvas;
#[cfg(any(test, target_arch = "wasm32"))]
mod operator;
#[cfg(any(test, target_arch = "wasm32"))]
mod route;

#[cfg(target_arch = "wasm32")]
fn main() {
    if operator::selected() {
        leptos::mount::mount_to_body(operator::app);
    } else if operator::reprint_selected() {
        leptos::mount::mount_to_body(operator::reprint_app);
    } else if operator::library::selected() {
        leptos::mount::mount_to_body(operator::library::app);
    } else {
        leptos::mount::mount_to_body(app::app);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("Build the Vellum web studio with Trunk.");
}
