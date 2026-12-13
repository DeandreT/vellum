#[cfg(target_arch = "wasm32")]
mod browser;
mod carton;
mod connected;
#[cfg(target_arch = "wasm32")]
mod connected_view;
mod historical;
#[cfg(target_arch = "wasm32")]
mod historical_view;
#[cfg(target_arch = "wasm32")]
mod identity;
#[cfg(target_arch = "wasm32")]
pub mod library;
#[cfg(target_arch = "wasm32")]
mod service;

#[cfg(target_arch = "wasm32")]
pub use browser::{app, selected};
#[cfg(target_arch = "wasm32")]
pub use historical_view::{app as reprint_app, selected as reprint_selected};
