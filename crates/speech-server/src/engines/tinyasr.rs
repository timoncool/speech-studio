//! TinyASR language packs run on the common audio.cpp server. Files are
//! submitted intact; microphone previews revise only an unfinished phrase.
use crate::app::component_sessions::JobSnapshot;
use crate::engines::acpp::tiny::Client;
use dub_asr::{Segment, Word};
use serde_json::Value;
use std::path::Path;

mod choice;
pub(crate) mod dictation;
mod window;

pub(crate) use choice::{selected, snapshot, Choice};

thread_local! {
    static COMPONENTS: std::cell::RefCell<Option<JobSnapshot>> = const { std::cell::RefCell::new(None) };
}

// Inventory and microphone requests have a pinned generation, but no job controller.
pub(crate) fn with_components<T>(snapshot: &JobSnapshot, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<JobSnapshot>);
    impl Drop for Restore {
        fn drop(&mut self) { COMPONENTS.replace(self.0.take()); }
    }
    let _restore = Restore(COMPONENTS.replace(Some(snapshot.clone())));
    run()
}

pub(crate) fn components() -> Option<JobSnapshot> {
    crate::jobs::current_components().or_else(|| COMPONENTS.with_borrow(Clone::clone))
}

#[cfg(all(test,speech_profile = "tinyasr"))]
pub(crate) fn live_candidate() -> Value {
    crate::components::capabilities::tinyasr_routes(None,false)[1].clone()
}

pub(crate) struct Runtime {
    client: Client,
    // Release the shared client before the selected job and model.
    choice: Choice,
}

impl Runtime {
    pub(crate) fn transcribe(&self, path: &Path, cancelled: &dyn Fn() -> bool) -> Result<Vec<Segment>, String> {
        if cancelled() { return Err("cancelled".into()); }
        self.choice.confirm()?;
        let result = self.client.transcribe(path, cancelled);
        if cancelled() { return Err("cancelled".into()); }
        self.choice.confirm()?;
        result
    }

    pub(crate) fn into_session(self, language: &str) -> Result<Recognition, String> {
        if self.choice.language() != language { return Err("language_changed".into()); }
        self.choice.confirm()?;
        Ok(Recognition { runtime: self, turn: window::Turn::default() })
    }
}

pub(crate) struct Recognition {
    runtime: Runtime,
    turn: window::Turn,
}

impl Recognition {
    pub(crate) fn live(&mut self, pcm: &[f32], seal: bool, cancelled: &dyn Fn() -> bool)
        -> Result<(String, Vec<Word>), String>
    {
        let runtime = &self.runtime;
        runtime.choice.confirm()?;
        self.turn.live(pcm, seal, cancelled, |audio| runtime.client.recognize(audio, cancelled))
    }

    pub(crate) fn dictate(&mut self, pcm: &[f32], finish: bool, cancelled: &dyn Fn() -> bool)
        -> Result<Vec<Value>, String>
    {
        let runtime = &self.runtime;
        runtime.choice.confirm()?;
        self.turn.dictate(pcm, finish, cancelled, |audio| runtime.client.recognize(audio, cancelled))
    }
}

#[cfg(test)]
mod tests;
