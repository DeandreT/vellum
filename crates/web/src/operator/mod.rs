#[cfg(target_arch = "wasm32")]
mod browser;
mod carton;

#[cfg(target_arch = "wasm32")]
pub use browser::{app, selected};
