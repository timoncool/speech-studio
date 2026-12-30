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
    prepare_service, set_ort_dylib_env, start_embedded, AppState, NativeDuplex,
};
pub use components::verify_windows_updater;

use std::future::Future;
use tokio::sync::watch;

static UPDATE_ACCESS: std::sync::OnceLock<fn() -> Option<UpdatePermit>> = std::sync::OnceLock::new();

/// Only the embedded service can issue a revocable grant to its shell.
pub fn automatic_update_permit() -> Option<UpdatePermit> {
    UPDATE_ACCESS.get()?()
}

#[derive(Clone)]
pub struct UpdatePermit(watch::Receiver<bool>);

impl UpdatePermit {
    fn acquire(source: &watch::Sender<bool>) -> Option<Self> {
        let permit = Self(source.subscribe());
        permit.active().then_some(permit)
    }

    pub fn active(&self) -> bool {
        *self.0.borrow() && matches!(self.0.has_changed(), Ok(false))
    }

    /// Serialize each poll with revocation, including sends and publication within the same poll.
    pub async fn run<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut revoked = self.0.clone();
        tokio::pin!(work);
        tokio::select! {
            biased;
            _ = revoked.changed() => None,
            result = std::future::poll_fn(|cx| {
                let enabled = self.0.borrow();
                if !*enabled || !matches!(self.0.has_changed(), Ok(false)) {
                    return std::task::Poll::Ready(None);
                }
                work.as_mut().poll(cx).map(Some)
            }) => result,
        }
    }
}
pub use dub_llm::net;
pub use engines::models::apply_faces_backend;
pub use jobs::JobQueue;
pub use speech::live_bench;
pub use platform::process_group;
#[cfg(windows)]
pub use setup::windows_downloads;
pub use setup::{Download, Extract, FileSpec, Requirement};
// recovery_tests includes speech-setup's transaction module directly.
#[cfg(test)]
use speech_setup::manifest;

// Experimental native VoxCPM adapter; not yet exposed in the production engine catalog.
