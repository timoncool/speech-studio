use std::path::{Path, PathBuf};

use super::{library, ref_pick};

const CJK_CACHE_EPOCH: &str = "cjk-sentence-end-v6";

fn cache_tag(key: &str) -> String {
    blake3::hash(key.as_bytes()).to_hex()[..16].to_string()
}

fn read_cjk_reference(dir: &Path) -> Option<(PathBuf, Option<String>)> {
    let wav = dir.join("reference.wav");
    let txt = std::fs::read_to_string(dir.join("reference.txt")).ok()?;
    wav.is_file().then(|| (wav, Some(txt).filter(|t| !t.trim().is_empty())))
}

fn publish_cjk_reference(stage: &Path, destination: &Path) -> Result<(PathBuf, Option<String>), String> {
    // Publish the two-file pair together. The destination of a concurrent
    // successful writer is non-empty; never overwrite its results or accept an orphan.
    let renamed = std::fs::rename(stage, destination);
    read_cjk_reference(destination).ok_or_else(|| match renamed {
        Ok(()) => "CJK reference cache: incomplete output".to_owned(),
        Err(e) => format!("CJK reference cache: {e}"),
    })
}

/// Реф голоса под лимит движка: короткий — как есть (WAV); длинный — лучший кусок по словам распознавания с его
/// текстом (у голоса с `rotate` — кусок по очереди для дубля `take`), а без таймингов — первые `limit` секунд без
/// текста (клон по одному звуку). Готовые куски кэшируются по размеру и времени файла.
pub(crate) fn prepare_reference(voices: &Path, name: &str, limit: f64, take: u32) -> Result<(PathBuf, Option<String>), String> {
    let guard = library::AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    let mut snapshot = library::reference_snapshot(voices, name, &guard)?;
    let cache = voices.join(".work").join("refs");
    std::fs::create_dir_all(&cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let lib = &snapshot.voice;
    let words = &snapshot.words;
    let turn = if lib.card.rotate { take.saturating_sub(1) as usize } else { 0 };
    // the text and the word timings are in the key: a piece cut before they were edited or recognised again is stale
    let timed = words.as_ref().map(serde_json::to_string).transpose().map_err(|e| e.to_string())?.unwrap_or_default();
    let key = format!("{name}|{}|{limit:.1}|{turn}|{}|{timed}", lib.audio_revision, lib.transcript.as_deref().unwrap_or(""));
    let cjk = words.as_deref().is_some_and(ref_pick::cjk_timed_reference);
    let rotate = lib.card.rotate;
    let source_stamp = if cjk {
        let hash = snapshot.sha256()?;
        let revision = super::ref_selection::source_revision(voices, name, snapshot.path(), &hash)?;
        Some((hash, revision))
    } else {
        None
    };
    let tag = if let Some((_, revision)) = &source_stamp {
        cache_tag(&format!("{key}|{CJK_CACHE_EPOCH}|{limit}|{revision}"))
    } else {
        cache_tag(&key)
    };
    let destination = cache.join(format!("{tag}.cjk"));
    if cjk {
        if let Some(hit) = read_cjk_reference(&destination) {
            return Ok(hit);
        }
    } else {
        let wav = cache.join(format!("{tag}.wav"));
        let txt = cache.join(format!("{tag}.txt"));
        if wav.is_file() {
            match std::fs::read_to_string(&txt) {
                Ok(text) => return Ok((wav, Some(text).filter(|t| !t.trim().is_empty()))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    tracing::warn!("incomplete reference cache: {}", txt.display());
                }
                Err(e) => return Err(format!("{}: {e}", txt.display())),
            }
        }
    }
    let stage = tempfile::Builder::new().prefix("ref-render-").tempdir_in(&cache).map_err(|e| e.to_string())?;
    let work = stage.path();
    let output = work.join("output");
    std::fs::create_dir(&output).map_err(|e| e.to_string())?;
    let wav = output.join("reference.wav");
    let txt = output.join("reference.txt");
    drop(guard);
    let staged = snapshot.stage_audio(work)?;
    let audio = staged.path();
    if let Some((hash, _)) = &source_stamp {
        if super::ref_selection::source_hash(audio)? != *hash {
            return Err(t!("voice-ref-source-changed"));
        }
    }
    let rendered_hash = if let Some((hash, _)) = &source_stamp {
        hash.clone()
    } else {
        super::ref_selection::source_hash(audio)?
    };
    let (lib, words) = (snapshot.voice, snapshot.words);
    let duration = crate::audio::media::duration(audio)?;
    let (start, end, text) = if duration <= if cjk { limit } else { limit + 0.5 } {
        (0.0, duration, lib.transcript.clone())
    } else if let Some(words) = words.as_deref() {
        let tmp = work.join(format!("{tag}-16k.wav"));
        crate::audio::media::to_16k_mono(audio, &tmp)?;
        let (samples, sr) = crate::audio::wavio::read_mono_f32(&tmp)?;
        let _ = std::fs::remove_file(&tmp);
        let pieces = ref_pick::candidates(
            words,
            &samples,
            (sr, crate::audio::media::audio_rate(&audio)?),
            (limit * 0.4).min(5.0),
            limit,
            if lib.card.rotate { 4 } else { 1 },
        );
        match pieces.get(turn % pieces.len().max(1)) {
            Some(c) => (c.start, c.end, Some(c.text.clone())),
            None => (0.0, limit, None),
        }
    } else {
        (0.0, limit, None)
    };
    if cjk {
        crate::audio::media::trim_timed_ref(audio, &wav, start, end)?;
        let reader = hound::WavReader::open(&wav).map_err(|_| t!("voice-ref-incomplete-timed-window"))?;
        let seconds = f64::from(reader.duration()) / f64::from(reader.spec().sample_rate);
        if seconds > limit + ref_pick::TIME_EPS {
            return Err(t!("voice-ref-incomplete-timed-window"));
        }
        if text.is_some() && (start != 0.0 || end != duration) {
            ref_pick::measured_words(words.as_deref().unwrap_or_default(), duration + 0.001, start, end, &wav, crate::audio::media::audio_rate(audio)?)?;
        }
    } else {
        crate::audio::media::trim_ref(audio, &wav, start, end)?;
    }
    if let Some((hash, revision)) = source_stamp {
        std::fs::write(&txt, text.as_deref().unwrap_or("")).map_err(|e| format!("{}: {e}", txt.display()))?;
        let _guard = library::AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
        let source = library::audio_path(voices, name).ok_or_else(|| t!("voice-ref-source-changed"))?;
        if super::ref_selection::source_hash(&source)? != hash
            || super::ref_selection::source_revision(voices, name, &source, &hash)? != revision
            || library::get(voices, name)?.card.rotate != rotate {
            return Err(t!("voice-ref-source-changed"));
        }
        crate::jobs::check_cancelled()?;
        publish_cjk_reference(&output, &destination)
    } else {
        let _guard = library::AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
        let current = library::get(voices, name)?;
        let source = library::audio_path(voices, name).ok_or_else(|| t!("voice-ref-source-changed"))?;
        if current.audio_revision != lib.audio_revision || current.transcript != lib.transcript
            || current.card.rotate != rotate || library::read_words(voices, name) != words
            || super::ref_selection::source_hash(&source)? != rendered_hash {
            return Err(t!("voice-ref-source-changed"));
        }
        let final_wav = cache.join(format!("{tag}.wav"));
        let final_txt = cache.join(format!("{tag}.txt"));
        // A complete pair published by another caller wins. An orphan must not become
        // a speaker-only cache hit, and an existing WAV must not mark an unfinished repair.
        if final_wav.is_file() {
            match std::fs::read_to_string(&final_txt) {
                Ok(text) => return Ok((final_wav, Some(text).filter(|t| !t.trim().is_empty()))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::remove_file(&final_wav).map_err(|e| format!("{}: {e}", final_wav.display()))?;
                }
                Err(e) => return Err(format!("{}: {e}", final_txt.display())),
            }
        }
        crate::jobs::check_cancelled()?;
        crate::platform::fs::write_atomic(&final_txt, text.as_deref().unwrap_or("").as_bytes())?;
        std::fs::rename(&wav, &final_wav).map_err(|e| format!("{}: {e}", final_wav.display()))?;
        Ok((final_wav, text.filter(|t| !t.trim().is_empty())))
    }
}

#[cfg(test)]
mod tests;
