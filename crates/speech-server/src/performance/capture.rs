use super::types::{AudioSlice, Availability, PerformanceSample, Purpose, Storage, TextRevision};
use crate::speech::acting_api::capture::Access;
use crate::voices::record::{Input, SampleCapture};
use crate::AppState;
use axum::http::HeaderMap;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

enum Phase {
    Form,
    Recording(SampleCapture),
    Ready(Vec<f32>, AudioSlice),
    Closed,
}

impl Phase {
    fn discard(self) -> Result<(), String> {
        match self {
            Self::Recording(capture) => capture.cancel(),
            Self::Ready(mut samples, _) => {
                samples.fill(0.0);
                Ok(())
            }
            Self::Form => Ok(()),
            Self::Closed => Err("request_conflict".into()),
        }
    }
}

pub(crate) struct Draft {
    id: Uuid,
    access: Access,
    purpose: Purpose,
    reading: Option<TextRevision>,
    storage: Storage,
    phase: Arc<Mutex<Phase>>,
    watcher: Option<tokio::task::JoinHandle<()>>,
}

impl Draft {
    pub(crate) fn new(
        access: Access, purpose: Purpose, reading: Option<TextRevision>, storage: Storage,
    ) -> Self {
        Self {
            id: Uuid::new_v4(), access, purpose, reading, storage,
            phase: Arc::new(Mutex::new(Phase::Form)), watcher: None,
        }
    }

    pub(crate) fn id(&self) -> Uuid {
        self.id
    }

    fn authorize(&self, state: &AppState, headers: &HeaderMap, id: Uuid, purpose: Purpose) -> Result<(), String> {
        if id != self.id || purpose != self.purpose {
            return Err("acting_forbidden".into());
        }
        self.access.verify(state, headers)
    }

    fn current(&self, state: &AppState, headers: &HeaderMap) -> Result<(), String> {
        self.access.check_target(state, headers, self.purpose, self.reading.as_ref())
    }

    fn take(&self) -> Phase {
        std::mem::replace(&mut *self.phase.lock().expect("capture"), Phase::Closed)
    }

    pub(crate) fn start(
        &mut self, state: &AppState, headers: &HeaderMap, id: Uuid, purpose: Purpose, input: Input,
    ) -> Result<(), String> {
        self.authorize(state, headers, id, purpose)?;
        if !matches!(*self.phase.lock().expect("capture"), Phase::Form) {
            return Err("request_conflict".into());
        }
        self.current(state, headers)?;
        let content = serde_json::to_vec(&(purpose, &self.reading, self.storage)).map_err(|e| e.to_string())?;
        let runtime = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
        let revoked = self.access.begin(state, id, &content)?;
        self.take();
        let capture = SampleCapture::start(input)?;
        self.current(state, headers)?;
        *self.phase.lock().expect("capture") = Phase::Recording(capture);
        let phase = Arc::downgrade(&self.phase);
        self.watcher = Some(runtime.spawn(async move {
            revoked.await;
            if let Some(phase) = phase.upgrade() {
                let old = std::mem::replace(&mut *phase.lock().expect("capture"), Phase::Closed);
                if !matches!(old, Phase::Closed) {
                    if tokio::task::spawn_blocking(move || old.discard()).await.expect("capture close").is_err() {
                        tracing::warn!("revoked capture stop failed");
                    }
                }
            }
        }));
        Ok(())
    }

    pub(crate) fn stop(
        &mut self, state: &AppState, headers: &HeaderMap, id: Uuid, purpose: Purpose,
    ) -> Result<AudioSlice, String> {
        self.authorize(state, headers, id, purpose)?;
        let capture = {
            let mut phase = self.phase.lock().expect("capture");
            if !matches!(*phase, Phase::Recording(_)) {
                return Err("request_conflict".into());
            }
            let Phase::Recording(capture) = std::mem::replace(&mut *phase, Phase::Closed) else { unreachable!() };
            capture
        };
        let (samples, sample_rate) = capture.finish()?;
        let mut hash = Sha256::new();
        hash.update(b"pcm_s16le_mono\0");
        hash.update(sample_rate.to_le_bytes());
        for value in &samples {
            hash.update(((value.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
        let audio = AudioSlice {
            hash: hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
            format: "pcm_s16le_mono".into(), sample_rate, from: 0, to: samples.len() as u32,
        };
        self.current(state, headers)?;
        let mut phase = self.phase.lock().expect("capture");
        self.access.verify(state, headers)?;
        *phase = Phase::Ready(samples, audio.clone());
        Ok(audio)
    }

    pub(crate) fn cancel(
        &mut self, state: &AppState, headers: &HeaderMap, id: Uuid, purpose: Purpose,
    ) -> Result<(), String> {
        self.authorize(state, headers, id, purpose)?;
        self.take().discard()
    }

    // Only the confirmed interval can leave the draft, never the unselected recording.
    pub(crate) fn confirm(
        &mut self, state: &AppState, headers: &HeaderMap, id: Uuid, sample: &PerformanceSample,
        consume: impl FnOnce(&[f32], u32, Storage) -> Result<(), String>,
    ) -> Result<(), String> {
        self.authorize(state, headers, id, sample.purpose)?;
        sample.check().map_err(|_| "invalid sample")?;
        if !sample.consent || sample.id != id.to_string() || sample.rev != 1
            || sample.storage != self.storage || sample.reading != self.reading
            || sample.availability != Availability::Detached
        {
            return Err("invalid sample consent".into());
        }
        let audio = &sample.audio;
        let mut samples = {
            let mut phase = self.phase.lock().expect("capture");
            let Phase::Ready(_, original) = &*phase else { return Err("request_conflict".into()) };
            if audio.hash != original.hash || audio.format != original.format
                || audio.sample_rate != original.sample_rate || audio.to > original.to
            {
                return Err("invalid sample range".into());
            }
            let Phase::Ready(samples, _) = std::mem::replace(&mut *phase, Phase::Closed) else { unreachable!() };
            samples
        };
        let result = self.current(state, headers).and_then(|()| {
            consume(&samples[audio.from as usize..audio.to as usize], audio.sample_rate, self.storage)
        });
        samples.fill(0.0);
        result
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        if let Some(watcher) = self.watcher.take() {
            watcher.abort();
        }
        let phase = self.take();
        if !matches!(phase, Phase::Closed) && phase.discard().is_err() {
            tracing::warn!("private draft stop failed");
        }
    }
}

#[cfg(test)]
#[path = "capture_tests.rs"]
mod tests;
