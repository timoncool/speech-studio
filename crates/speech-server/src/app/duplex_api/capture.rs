//! The trusted Live start action may open the normal recorder; a native
//! inference session only taps it. It must never stop an existing recording.
use super::*;
use std::path::PathBuf;

pub(super) struct Capture {
    pid: String,
    workspace: PathBuf,
    runtime: tokio::runtime::Handle,
    stopped: tokio::sync::OnceCell<Result<(), &'static str>>,
}

async fn finalize(workspace: PathBuf, pid: String) -> Result<(), &'static str> {
    match crate::listening::stop_recording_if(&workspace, Some(&pid)).await {
        Ok(_) => Ok(()),
        Err(crate::listening::StopError::NotRecording) => Ok(()),
        Err(_) => Err("record_failed"),
    }
}

impl Capture {
    pub(super) async fn finish(&self) -> Result<(), &'static str> {
        *self.stopped.get_or_init(|| finalize(self.workspace.clone(), self.pid.clone())).await
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if self.stopped.get().is_none() {
            // Opening outlived a cancelled dispatch, or ownership was revoked
            // before the session could be published.
            self.runtime.spawn(finalize(self.workspace.clone(), self.pid.clone()));
        }
    }
}

pub(super) async fn acquire(st: &AppState, owner: &LivePlayer, prior: Option<String>)
    -> Result<(String, Option<Capture>), &'static str>
{
    if owner.0.lock().map_err(|_| "live_unavailable")?.revoked { return Err("session_closed"); }
    if crate::listening::recording() != prior { return Err("capture_changed"); }
    if let Some(pid) = prior { return Ok((pid, None)); }
    let state = st.clone();
    let owner = owner.clone();
    // This task runs to completion even if the UI leaves while CPAL opens.
    // Dropping its undelivered result then closes only the newly opened mic.
    tokio::spawn(async move {
        if owner.0.lock().map_err(|_| "live_unavailable")?.revoked { return Err("session_closed"); }
        let workspace = state.workspace.clone();
        let pid = crate::listening::start_input(state, None, false, "auto".into(), String::new())
            .await.map_err(|_| "record_failed")?;
        let capture = Capture {
            pid: pid.clone(), workspace, runtime: tokio::runtime::Handle::current(), stopped: Default::default(),
        };
        if owner.0.lock().map_err(|_| "live_unavailable")?.revoked { return Err("session_closed"); }
        Ok((pid, Some(capture)))
    }).await.map_err(|_| "record_failed")?
}
