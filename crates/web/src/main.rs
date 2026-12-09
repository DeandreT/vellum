#[cfg(target_arch = "wasm32")]
mod app;
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
mod canvas;
#[cfg(any(test, target_arch = "wasm32"))]
mod route;

#[cfg(target_arch = "wasm32")]
fn main() {
    leptos::mount::mount_to_body(app::app);
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("Build the Vellum web studio with Trunk.");
}
