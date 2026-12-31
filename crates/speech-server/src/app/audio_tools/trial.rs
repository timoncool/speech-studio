use super::*;
use crate::audio::wavio;
use crate::engines::{profiles::slots::Recording, tts_host};
use crate::jobs;
use acpp_server::{DeviceIntent, DeviceKey, Servers};
use futures_util::StreamExt;
use std::num::NonZeroU64;

#[cfg(test)]
#[path = "trial_tests.rs"]
mod trial_tests;

fn private_model(root: &Path, selection: &Value) -> Result<ModelEntry, String> {
    let mut entry = model(root, selection)?;
    entry.session_options.remove("fish_audio.reference_cache_dir");
    Ok(entry)
}

pub(crate) struct Plan {
    batch: BatchConfig,
}

impl Plan {
    pub(crate) fn capture(repo: &Path, root: &Path, build: Build, selection: &Value) -> Result<Self, String> {
        let entry = private_model(root, selection)?;
        Ok(Self { batch: config(repo, build, entry)? })
    }

    pub(crate) fn weights(&self) -> Result<(&Path, u64, &str), String> {
        let path = self.batch.server.models[0].path.as_path();
        if let Some(lease) = &self.batch.weights {
            let (selected, bytes, sha) = lease.fish_weights().map_err(|e| e.to_string())?;
            if selected != path { return Err(t!("render-model-changed")); }
            Ok((path, bytes, sha))
        } else {
            Ok((path, FISH_AUDIO_FILE.size, FISH_AUDIO_FILE.sha256))
        }
    }

    pub(crate) fn exe(&self) -> &Path {
        &self.batch.server.exe
    }

    pub(crate) fn generate(
        &self, request: &tts_host::Request<'_>, work: &Path, recipe: &mut Value,
        verify: impl Fn() -> Result<(), String>,
    ) -> Result<Recording, String> {
        let mut config = self.batch.server.clone();
        config.data_dir = work.join("server");
        recipe["params"] = json!({
            "seed":request.params.seed, "seed_mode":"fixed", "max_tokens":MAX_TOKENS,
            "build":self.batch.build.folder(), "device":config.device, "cache":false,
            "codec_window":config.models[0].session_options["fish_audio.codec_window_frames"],
            "quantization":"Q8_0"
        });
        recipe["max_tokens"] = recipe["params"]["max_tokens"].clone();

        let intent = DeviceIntent::default();
        let _guard = acpp::one_at_a_time_or_cancel(acpp::backend_key(config.backend), &intent.cancelled)?;
        verify()?;
        let _child_pins = self.batch.program.iter().chain(&self.batch.weights)
            .filter(|lease| lease.isolated_audio())
            .map(|lease| lease.child_pin().map_err(|e| e.to_string())).collect::<Result<Vec<_>, _>>()?;
        // A private registry provides interruptible startup without sharing a resident server.
        let servers = Servers::new();
        let key = DeviceKey { physical: NonZeroU64::MIN, mapping: NonZeroU64::MIN, package: NonZeroU64::MIN };
        let job = jobs::current().ok_or_else(invalid)?;
        let started = std::thread::scope(|scope| {
            let (stop, stopped) = std::sync::mpsc::channel::<()>();
            let cancel = &intent.cancelled;
            scope.spawn(move || {
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(Duration::from_millis(40)) {
                    if job.is_cancelled() {
                        cancel.store(true, Ordering::Release);
                        break;
                    }
                }
            });
            let result = servers.get_on(key, &config, Duration::from_secs(60), &|_| {}, &intent);
            drop(stop);
            result
        });
        jobs::check_cancelled()?;
        let server = started.map_err(|e| format!("Fish S2 Pro: {e}"))?;
        if self.batch.weights.is_some() {
            crate::components::capabilities::check_voice(server.config(), &config.models[0], self.batch.build,
                &intent.cancelled)?;
        }
        let port = server_port(&server)?;
        verify()?;
        exchange(port, request, work)
    }
}

const MAX_TOKENS: u32 = 1200;

pub(crate) fn exchange(port: u16, request: &tts_host::Request<'_>, work: &Path) -> Result<Recording, String> {
    let body = payload(request)?;
    let runtime = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
    let bytes = runtime.block_on(receive(port, &body))?;
    jobs::check_cancelled()?;
    decode(work, &bytes)
}

fn payload(request: &tts_host::Request<'_>) -> Result<Value, String> {
    let path = request.ref_wav.and_then(Path::to_str).ok_or_else(invalid)?;
    let source = request.ref_text.filter(|s| !s.trim().is_empty() && !s.contains('\0')).ok_or_else(invalid)?;
    let seed = u32::try_from(request.params.seed).map_err(|_| invalid())?;
    if request.params.seed_mode != "fixed" || request.text.trim().is_empty()
        || request.text.contains('\0') || request.text.chars().count() > 1200 {
        return Err(invalid());
    }
    Ok(json!({"model":ID,"requests":[{
        "text":request.text, "voice_ref":{"type":"path","path":path},
        "options":{"seed":seed,"max_tokens":MAX_TOKENS,"reference_text":source}
    }]}))
}

async fn receive(port: u16, body: &Value) -> Result<Vec<u8>, String> {
    let stream = async {
        let response = post(port, body).await?;
        let mut chunks = response.bytes_stream();
        let mut parser = Events::new(1);
        let mut audio = None;
        let mut ended = false;
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|_| incomplete())?;
            for part in chunk.split_inclusive(|b| *b == b'\n') {
                if ended {
                    return Err(incomplete());
                }
                match parser.push(part)? {
                    Some(BatchEvent::Result(0, bytes)) => audio = Some(bytes),
                    Some(BatchEvent::Result(_, _)) => return Err(incomplete()),
                    Some(BatchEvent::End) => ended = true,
                    None => (),
                }
            }
        }
        audio.filter(|_| ended).ok_or_else(incomplete)
    };
    tokio::select! {
        biased;
        _ = async {
            while !jobs::cancelled() {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        } => Err(jobs::CANCELLED.into()),
        result = tokio::time::timeout(Duration::from_secs(180), stream) => result.map_err(|_| incomplete())?,
    }
}

fn decode(work: &Path, bytes: &[u8]) -> Result<Recording, String> {
    let wav = work.join("result.wav");
    std::fs::write(&wav, bytes).map_err(|e| e.to_string())?;
    if wavio::take_audio(&wav)? != wavio::TakeAudio::Wav(1) {
        return Err(incomplete());
    }
    let (samples, rate) = wavio::read_mono_f32(&wav)?;
    if rate > u32::MAX / 4 || samples.is_empty() || samples.iter().any(|s| !s.is_finite())
        || samples.iter().all(|s| *s == 0.0) {
        return Err(incomplete());
    }
    Ok(Recording { samples, rate })
}
