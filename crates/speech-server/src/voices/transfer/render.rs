use serde_json::{json, Value};

use super::modes::{Mode, Trial};
use crate::engines::{acpp, qwen_tts, tts_host};
use crate::voices::{library, snapshot, VoicePaths};

pub(in crate::voices) fn generate(
    paths: &VoicePaths, trial: &Trial, progress: &dyn Fn(Value),
) -> Result<Value, String> {
    crate::jobs::check_cancelled()?;
    progress(json!({"stage":"voice_transfer", "msg":t!("voice-transfer-preparing"), "pct":5}));
    let cap = &trial.capability;
    let voice = snapshot::capture(paths, &trial.voice, trial.source)?;
    if voice.revision != trial.revision {
        return Err(library::CHANGED.into());
    }
    cap.verify(paths)?;
    let mode = match cap.mode {
        Mode::Timbre => "timbre",
        Mode::RefText => "ref_text",
    };
    let transcript = match cap.mode {
        Mode::Timbre => None,
        Mode::RefText => Some(cap.ref_text.as_deref().filter(|s| !s.trim().is_empty())
            .ok_or_else(|| t!("voice-ref-invalid"))?),
    };
    if trial.params.seed_mode != "fixed" || trial.rate == 0 || trial.samples.is_empty()
        || trial.span.len() != trial.samples.len() || trial.samples.iter().any(|s| !s.is_finite())
    {
        return Err(t!("voice-ref-invalid"));
    }
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let reference = work.path().join("reference.wav");
    crate::audio::wavio::write_mono_f32(&reference, &trial.samples, trial.rate)?;
    progress(json!({"stage":"voice_transfer", "msg":t!("voice-transfer-generating"), "pct":25}));
    let engine = match cap.engine {
        qwen_tts::ENGINE | qwen_tts::ENGINE_STRESS | acpp::HIGGS => {
            cap.host.as_ref().ok_or_else(|| t!("render-model-changed"))?
                .bind(&paths.repo_root, cap.engine, None)?
        }
        acpp::VOXCPM2 => tts_host::voxcpm(&paths.repo_root, &paths.models_root, &cap.version)?,
        id => return Err(format!("{id}: unsupported transfer engine")),
    };
    cap.verify(paths)?;
    let audio = tts_host::synth_for(&engine, &tts_host::Request {
        pace: 1.0,
        text: &trial.engine_text,
        lang: &cap.lang,
        ref_wav: Some(&reference),
        ref_text: transcript,
        preset: None,
        instruct: None,
        params: &trial.params,
        recommended: &trial.params,
        fresh_seed: trial.params.seed,
        live: None,
    }, super::TRANSFER)?;
    if audio.seed != trial.params.seed {
        return Err(format!("{}: transfer seed changed", cap.engine));
    }
    let recipe = json!({
        "engine": cap.engine, "version": cap.version, "mode": mode, "lang": cap.lang,
        "automatic_stress": cap.automatic_stress, "engine_text": trial.engine_text,
        "params": trial.params, "reference_id": trial.reference_id, "ref_text": transcript,
        "voice": trial.voice, "source": trial.source, "revision": trial.revision,
        "span": trial.span, "rate": trial.rate,
    });
    super::finish(&paths.voices_dir, voice.card.clone(), &cap.lang, &trial.text, audio, progress, Some(recipe), || {
        cap.verify(paths)?;
        if !snapshot::same_snapshot(paths, &voice)? {
            return Err(library::CHANGED.into());
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use crate::jobs::{JobMeta, JobQueue};

    #[tokio::test]
    async fn cancellation_before_commit_discards_the_staged_preview() {
        let queue = JobQueue::new();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (ready, started) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let (id, result) = queue.enqueue_awaitable(JobMeta::probe(None), Box::new(move |_| {
            ready.send(()).unwrap();
            wait.recv().unwrap();
            super::super::commit(dir)
        })).await.unwrap();
        started.await.unwrap();
        queue.cancel(&id).await.unwrap();
        release.send(()).unwrap();
        assert_eq!(result.await.unwrap().unwrap_err(), crate::jobs::CANCELLED);
        assert!(!path.exists());
    }
}
