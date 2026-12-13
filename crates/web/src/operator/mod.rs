#[cfg(target_arch = "wasm32")]
mod browser;
mod carton;
mod connected;
#[cfg(target_arch = "wasm32")]
mod connected_view;
#[cfg(target_arch = "wasm32")]
mod service;

#[cfg(target_arch = "wasm32")]
pub use browser::{app, selected};
