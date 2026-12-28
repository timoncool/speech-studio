use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{library as lib, prepare_reference};
use crate::engines::{qwen_tts, tts_host};

pub(super) mod assistant;
pub(super) mod modes;
pub(super) mod render;
pub(super) mod snapshot;

const MAX_CHARS: usize = 240;
const PREVIEW_ID_LEN: usize = 20;
const PREVIEW_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
const AUDIO_FILE: &str = "sample.wav";
const METADATA_FILE: &str = "sample.json";
const TRANSFER: tts_host::Operation = tts_host::Operation::Transfer(1);

#[derive(Deserialize, Serialize)]
struct Preview {
    card: lib::VoiceCard,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    recipe: Option<Value>,
}

pub(super) fn model_installed(models: &Path) -> bool {
    qwen_tts::installed(
        models,
        &crate::engines::models::qwen_quant(models),
        true,
        false,
    )
}

pub(super) fn validate_text(lang: &str, text: &str) -> Result<(), String> {
    if !qwen_tts::LANGS.contains(&lang) {
        return Err(t!("voice-transfer-language"));
    }
    validate_content(text)
}

fn validate_content(text: &str) -> Result<(), String> {
    if text.chars().count() > MAX_CHARS
        || text.contains('\0')
        || !text.chars().any(char::is_alphanumeric)
    {
        return Err(t!("voice-transfer-text", max = MAX_CHARS as i64));
    }
    Ok(())
}

fn preview_root(voices: &Path) -> PathBuf {
    voices.join(".work").join("transfers")
}

fn valid_id(id: &str) -> bool {
    id.len() == PREVIEW_ID_LEN && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(super) fn preview_audio(voices: &Path, id: &str) -> Option<PathBuf> {
    if !valid_id(id) {
        return None;
    }
    let path = preview_root(voices).join(id).join(AUDIO_FILE);
    path.is_file().then_some(path)
}

fn prune_previews(root: &Path) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && valid_id(&entry.file_name().to_string_lossy())
            && entry
                .metadata()?
                .modified()?
                .elapsed()
                .is_ok_and(|age| age > PREVIEW_LIFETIME)
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

pub(super) fn generate(
    models: &Path,
    voices: &Path,
    source: &str,
    lang: &str,
    text: &str,
    progress: &dyn Fn(Value),
) -> Result<Value, String> {
    progress(json!({ "stage": "voice_transfer", "msg": t!("voice-transfer-preparing"), "pct": 5 }));
    let original = lib::read_card(voices, source)?;
    let (reference, _) = prepare_reference(voices, source, 12.0, 1)?;
    crate::jobs::check_cancelled()?;

    progress(
        json!({ "stage": "voice_transfer", "msg": t!("voice-transfer-generating"), "pct": 25 }),
    );
    let engine = tts_host::qwen(models, true, false)?;
    let params =
        crate::engines::recommended_sampling(qwen_tts::ENGINE, &tts_host::Params::default());
    let audio = tts_host::synth_for(
        &engine,
        &tts_host::Request {
            pace: 1.0,
            text,
            lang,
            ref_wav: Some(&reference),
            // Conditioning on the speaker alone keeps the source language out of the spoken prompt.
            ref_text: None,
            preset: None,
            instruct: None,
            params: &params,
            recommended: &params,
            fresh_seed: uuid::Uuid::new_v4().as_u128() as u64,
            live: None,
        },
        TRANSFER,
    )?;
    finish(voices, original, lang, text, audio, progress, None, || Ok(()))
}

fn finish<G>(
    voices: &Path, original: lib::VoiceCard, lang: &str, text: &str, audio: tts_host::Synth,
    progress: &dyn Fn(Value), recipe: Option<Value>, verify: impl FnOnce() -> Result<G, String>,
) -> Result<Value, String> {
    if let Some(defect) = audio.flawed {
        return Err(tts_host::defect_name(defect));
    }
    if audio.sr <= 0 || audio.samples.is_empty() || audio.samples.iter().any(|s| !s.is_finite())
        || audio.samples.iter().all(|s| *s == 0.0)
    {
        return Err(t!("voice-ref-invalid"));
    }
    crate::jobs::check_cancelled()?;

    progress(
        json!({ "stage": "voice_transfer", "msg": t!("voice-transfer-finishing"), "pct": 90 }),
    );
    let root = preview_root(voices);
    fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    if let Err(e) = prune_previews(&root) {
        tracing::warn!("voice transfer preview cleanup: {}: {e}", root.display());
    }
    let dir = tempfile::Builder::new()
        .prefix("")
        .rand_bytes(PREVIEW_ID_LEN)
        .tempdir_in(&root)
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let sample = dir.path().join(AUDIO_FILE);
    let duration = audio.samples.len() as f64 / f64::from(audio.sr);
    if recipe.is_some() {
        crate::audio::wavio::write_mono_f32(&sample, &audio.samples, audio.sr as u32)?;
        let (decoded, rate) = crate::audio::wavio::read_mono_f32(&sample)?;
        if rate != audio.sr as u32 || decoded != audio.samples {
            return Err(t!("voice-ref-invalid"));
        }
    } else {
        let raw_dir = tempfile::tempdir_in(&root).map_err(|e| format!("{}: {e}", root.display()))?;
        let raw = raw_dir.path().join(AUDIO_FILE);
        crate::audio::wavio::write_mono_f32(&raw, &audio.samples, audio.sr as u32)?;
        lib::normalize_reference(&raw, &sample)?;
    }

    let card = lib::VoiceCard {
        lang: lang.into(),
        source: "transfer".into(),
        gender: original.gender,
        age: original.age,
        tags: original.tags,
        consent: original.consent,
        license: original.license,
        description: original.description,
        birth_year: original.birth_year,
        duration_s: Some(duration),
        ..Default::default()
    };
    let metadata = serde_json::to_vec(&Preview {
        card,
        text: text.into(),
        recipe: recipe.clone(),
    })
    .map_err(|e| e.to_string())?;
    let path = dir.path().join(METADATA_FILE);
    fs::write(&path, metadata).map_err(|e| format!("{}: {e}", path.display()))?;
    let _guards = verify()?;
    let mut result = commit(dir)?;
    if let Some(recipe) = recipe {
        result["recipe"] = recipe;
        result["format"] = json!("wav_f32");
        result["channels"] = json!(1);
        result["rate"] = json!(audio.sr);
        result["duration_s"] = json!(duration);
    }
    Ok(result)
}

fn commit(dir: tempfile::TempDir) -> Result<Value, String> {
    let id = dir.path()
        .file_name()
        .expect("temporary directory has a name")
        .to_string_lossy().into_owned();
    let publish = || { let _ = dir.keep(); };
    if let Some(job) = crate::jobs::current() {
        job.commit_preview(publish)?;
    } else {
        publish();
    }
    Ok(json!({ "id": id }))
}

fn publish_new(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> Result<(), String> {
    let parent = path.parent().expect("voice files are inside the library");
    let mut staged =
        tempfile::NamedTempFile::new_in(parent).map_err(|e| format!("{}: {e}", path.display()))?;
    write(staged.as_file_mut()).map_err(|e| format!("{}: {e}", path.display()))?;
    staged
        .into_temp_path()
        .persist_noclobber(path)
        .map_err(|e| format!("{}: {}", path.display(), e.error))
}

pub(super) fn keep(voices: &Path, id: &str, name: &str) -> Result<lib::Voice, String> {
    let sample = preview_audio(voices, id).ok_or_else(|| t!("voice-transfer-gone"))?;
    if lib::audio_path(voices, name).is_some() {
        return Err(t!("voice-transfer-name-taken", name = name.to_string()));
    }
    let path = sample.with_file_name(METADATA_FILE);
    let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let preview: Preview =
        serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let card = serde_json::to_vec_pretty(&preview.card).map_err(|e| e.to_string())?;
    let work;
    let sample = if preview.recipe.is_some() {
        work = tempfile::tempdir_in(preview_root(voices)).map_err(|e| e.to_string())?;
        let normalized = work.path().join(AUDIO_FILE);
        lib::normalize_reference(&sample, &normalized)?;
        normalized
    } else {
        sample
    };
    let mut audio = fs::File::open(&sample).map_err(|e| format!("{}: {e}", sample.display()))?;
    let mut published = Vec::new();
    // The voice becomes visible only after its card and transcript are ready.
    let result = (|| {
        for (ext, bytes) in [("json", card.as_slice()), ("txt", preview.text.as_bytes())] {
            let path = voices.join(format!("{name}.{ext}"));
            publish_new(&path, |file| file.write_all(bytes))?;
            published.push(path);
        }
        publish_new(&voices.join(format!("{name}.wav")), |file| {
            io::copy(&mut audio, file).map(|_| ())
        })
    })();
    if let Err(mut error) = result {
        for path in published {
            if let Err(e) = fs::remove_file(&path) {
                error.push_str(&format!("\n{}: {e}", path.display()));
            }
        }
        return Err(error);
    }
    lib::get(voices, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_qwen_transfer_names_its_operation_not_a_block() {
        let error = tts_host::tests::simulate_stall("Qwen3-TTS", TRANSFER, false);
        assert!(error.starts_with(crate::jobs::ENGINE_STUCK));
        assert!(error.contains("transfer #1") && !error.contains("synth phrase"), "{error}");
    }
}
