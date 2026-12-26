//! Speech Studio service and desktop embedding API.

#[macro_use]
extern crate speech_i18n;

pub mod i18n;
#[cfg(test)]
mod alloc_meter;
mod app;
mod audio;
mod components;
mod engines;
mod integrations;
mod jobs;
mod listening;
mod model_storage;
mod mcp;
mod performance;
mod platform;
mod setup;
mod speech;
mod text;
mod voice_gate;
mod voices;
mod wake_word;

pub use app::flush_hub_on_exit;
pub use app::{
    apply_gpu_choice, augment_path_for_tools, build_router, diagnostics, ensure_library_path, init_proxy_route, serve, serve_blocking, service,
    set_ort_dylib_env, AppState,
};
pub use components::verify_windows_updater;
pub use dub_llm::net;
pub use engines::models::apply_faces_backend;
pub use jobs::JobQueue;
pub use speech::live_bench;
pub use platform::process_group;
#[cfg(windows)]
pub use setup::windows_downloads;
pub use setup::{Download, Extract, FileSpec, Requirement};

// Experimental native VoxCPM adapter; not yet exposed in the production engine catalog.
