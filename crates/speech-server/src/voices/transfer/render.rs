use serde_json::{json, Value};

use super::modes::{Mode, Trial, FISH};
use crate::engines::{acpp, audio8, models, qwen_tts, tts_host};
use crate::voices::{library, snapshot, VoicePaths};

pub(in crate::voices) fn request<'a>(
    reference: &'a std::path::Path, samples: &[f32], rate: u32, transcript: Option<&'a str>,
    text: &'a str, lang: &'a str, params: &'a tts_host::Params,
) -> Result<tts_host::Request<'a>, String> {
    crate::audio::wavio::write_mono_f32(reference, samples, rate)?;
    Ok(tts_host::Request {
        pace: 1.0,
        text,
        lang,
        ref_wav: Some(reference),
        ref_text: transcript,
        preset: None,
        instruct: None,
        params,
        recommended: params,
        fresh_seed: params.seed,
        live: None,
    })
}

pub(in crate::voices) fn generate(
    paths: &VoicePaths, trial: &Trial, owner: &str, generation: &str, progress: &dyn Fn(Value),
) -> Result<Value, String> {
    crate::jobs::check_cancelled()?;
    progress(json!({"stage":"voice_transfer", "msg":t!("voice-transfer-preparing"), "pct":5}));
    let cap = &trial.capability;
    let verify_reference = || {
        crate::jobs::check_cancelled()?;
        crate::voices::api::REFERENCES.reviewed(paths, owner, &trial.reference_id, |review, current| {
            if current != generation || review.voice.revision != trial.revision || review.span != trial.span {
                return Err(library::CHANGED.into());
            }
            Ok(())
        })
    };
    verify_reference()?;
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
        Mode::Timbre if matches!(cap.engine, models::DRAMA_TTS | audio8::ENGINE | super::modes::FISH) => {
            return Err(t!("voice-ref-invalid"));
        }
        Mode::Timbre => None,
        Mode::RefText => Some(cap.ref_text.as_deref().filter(|s| !s.trim().is_empty() && !s.contains('\0'))
            .ok_or_else(|| t!("voice-ref-invalid"))?),
    };
    if trial.params.seed_mode != "fixed" || trial.rate == 0 || trial.samples.is_empty()
        || trial.span.len() != trial.samples.len() || trial.samples.iter().any(|s| !s.is_finite())
    {
        return Err(t!("voice-ref-invalid"));
    }
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let reference = work.path().join("reference.wav");
    let request = request(&reference, &trial.samples, trial.rate, transcript, &trial.engine_text, &cap.lang, &trial.params)?;
    progress(json!({"stage":"voice_transfer", "msg":t!("voice-transfer-generating"), "pct":25}));
    let mut recipe = json!({
        "seed": trial.params.seed,
        "engine": cap.engine, "version": cap.version, "mode": mode, "lang": cap.lang,
        "automatic_stress": cap.automatic_stress, "engine_text": trial.engine_text,
        "params": trial.params, "reference_id": trial.reference_id, "ref_text": transcript,
        "generation": generation,
        "voice": trial.voice, "source": trial.source, "revision": trial.revision,
        "span": trial.span, "rate": trial.rate,
    });
    let verify = || {
        cap.verify(paths)?;
        verify_reference()?;
        lock_snapshot(paths, &voice)
    };
    if cap.engine == FISH {
        let plan = cap.fish.as_ref().ok_or_else(|| t!("render-model-changed"))?;
        let audio = plan.generate(&request, work.path(), &mut recipe, || {
            cap.verify(paths)?;
            verify_reference()
        })?;
        return super::finish_bound(&paths.voices_dir, voice.card.clone(), &cap.lang, &trial.text,
            audio, progress, Some(recipe), None, None, verify);
    }
    let engine = match cap.engine {
        qwen_tts::ENGINE | qwen_tts::ENGINE_STRESS | acpp::HIGGS | models::DRAMA_TTS | audio8::ENGINE | acpp::mat3::MAT => {
            cap.host.as_ref().ok_or_else(|| t!("render-model-changed"))?
                .bind(&paths.repo_root, cap.engine, None)?
        }
        acpp::VOXCPM2 => tts_host::voxcpm(&paths.repo_root, &paths.models_root, &cap.version)?,
        id => return Err(format!("{id}: unsupported transfer engine")),
    };
    cap.verify(paths)?;
    if matches!(cap.engine, models::DRAMA_TTS | audio8::ENGINE | acpp::mat3::MAT) && engine.checked_tag(None)? != cap.version {
        return Err(t!("render-model-changed"));
    }
    verify_reference()?;
    let audio = tts_host::synth_for(&engine, &request, super::TRANSFER)?;
    if audio.seed != trial.params.seed {
        return Err(format!("{}: transfer seed changed", cap.engine));
    }
    recipe["temperature"] = json!(audio.temperature);
    if matches!(cap.engine, models::DRAMA_TTS | audio8::ENGINE) {
        recipe["max_tokens"] = json!(tts_host::transfer_limit(cap.engine, &request));
    }
    super::finish(&paths.voices_dir, voice.card.clone(), &cap.lang, &trial.text, audio, progress, Some(recipe), verify)
}

fn lock_snapshot(paths: &VoicePaths, voice: &snapshot::VoiceSnapshot) -> Result<Vec<std::fs::File>, String> {
    let dir = &paths.voices_dir;
    let mut guards = vec![library::namespace_access(dir)?, library::read_lock(dir, &voice.name)?];
    if let Some(parent) = &voice.parent {
        guards.push(library::read_lock(dir, &parent.name)?);
    }
    if !snapshot::same_snapshot(paths, voice)? {
        return Err(library::CHANGED.into());
    }
    Ok(guards)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{JobMeta, JobQueue};

    #[tokio::test]
    async fn queued_native_preview_survives_cancelled_and_stale_siblings() {
        use super::super::{finish, preview_audio, preview_root};
        use std::fs;
        let (tmp, paths) = crate::voices::ref_selection::tests::fixture();
        let dir = tmp.path();
        fs::copy(dir.join("A.wav"), dir.join("B.wav")).unwrap();
        library::write_card(dir, "B", &library::VoiceCard {
            variant_of: "A".into(), ..Default::default()
        }).unwrap();
        let originals = ["A.wav", "A.json", "A.txt", "A.words.json", "B.wav", "B.json"]
            .map(|name| (name, fs::read(dir.join(name)).unwrap()));
        let queue = JobQueue::new();
        let mut published = None;
        for action in ["publish", "cancel", "parent"] {
            let paths = paths.clone();
            let (ready, started) = tokio::sync::oneshot::channel();
            let (release, wait) = std::sync::mpsc::channel();
            let meta = JobMeta::new(crate::jobs::JobKind::VoiceTransfer, Some("voice:transfer"));
            let (id, result) = queue.enqueue_awaitable(meta, Box::new(move |_| {
                let voice = snapshot::capture(&paths, "B", "current")?;
                let audio = tts_host::Synth {
                    samples: vec![0.125; 22050], sr: 44100, seed: 9, temperature: 0.7,
                    seconds: 4.0, defects: vec![], flawed: None, reference_digest: None,
                };
                finish(&paths.voices_dir, voice.card.clone(), "en", "Hello", audio, &|_| {},
                    Some(json!({"seed":9})), || {
                        ready.send(()).unwrap();
                        wait.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                        lock_snapshot(&paths, &voice)
                    })
            })).await.unwrap();
            started.await.unwrap();
            match action {
                "cancel" => { queue.cancel(&id).await.unwrap(); }
                "parent" => fs::write(dir.join("A.txt"), "Edited").unwrap(),
                _ => (),
            }
            release.send(()).unwrap();
            let result = result.await.unwrap();
            match action {
                "cancel" => assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED),
                "parent" => assert_eq!(result.unwrap_err(), library::CHANGED),
                _ => {
                    let result = result.unwrap();
                    assert_eq!(result["duration_s"], 0.5);
                    assert_eq!(result["rate"], 44100);
                    assert_eq!(result["format"], "wav_f32");
                    assert_eq!(result["recipe"]["seed"], 9);
                    published = preview_audio(dir, result["id"].as_str().unwrap());
                }
            }
            assert_eq!(fs::read_dir(preview_root(dir)).unwrap().count(), 1);
            assert!(published.as_ref().unwrap().is_file());
            for (name, bytes) in &originals {
                let expected = if action == "parent" && *name == "A.txt" { &b"Edited"[..] } else { bytes.as_slice() };
                assert_eq!(fs::read(dir.join(name)).unwrap(), expected);
            }
        }
    }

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
