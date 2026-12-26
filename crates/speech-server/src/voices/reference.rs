use std::path::{Path, PathBuf};

use super::{library, ref_pick};

const CJK_CACHE_EPOCH: &str = "cjk-sentence-end-v2";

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
    let lib = library::get(voices, name)?;
    let audio = library::audio_path(voices, name).ok_or_else(|| t!("voice-missing", name = name.to_string()))?;
    let cache = voices.join(".work").join("refs");
    std::fs::create_dir_all(&cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let words = library::read_words(voices, name);
    let turn = if lib.card.rotate { take.saturating_sub(1) as usize } else { 0 };
    // the text and the word timings are in the key: a piece cut before they were edited or recognised again is stale
    let timed = words.as_ref().map(serde_json::to_string).transpose().map_err(|e| e.to_string())?.unwrap_or_default();
    let key = format!("{name}|{}|{limit:.1}|{turn}|{}|{timed}", lib.audio_revision, lib.transcript.as_deref().unwrap_or(""));
    let cjk = words.as_deref().is_some_and(ref_pick::cjk_timed_reference);
    let source_stamp = if cjk {
        let hash = super::ref_selection::source_hash(&audio)?;
        let revision = super::ref_selection::source_revision(voices, name, &audio, &hash)?;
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
    let cjk_stage = if cjk {
        if let Some(hit) = read_cjk_reference(&destination) {
            return Ok(hit);
        }
        let stage = tempfile::Builder::new().prefix("cjk-ref-").tempdir_in(&cache).map_err(|e| e.to_string())?;
        std::fs::create_dir(stage.path().join("output")).map_err(|e| e.to_string())?;
        Some(stage)
    } else {
        None
    };
    let work = cjk_stage.as_ref().map_or(cache.as_path(), |stage| stage.path());
    let (wav, txt) = if cjk {
        (work.join("output/reference.wav"), work.join("output/reference.txt"))
    } else {
        let wav = cache.join(format!("{tag}.wav"));
        let txt = cache.join(format!("{tag}.txt"));
        if wav.is_file() {
            return Ok((wav, std::fs::read_to_string(&txt).ok().filter(|t| !t.trim().is_empty())));
        }
        (wav, txt)
    };
    let audio = if let Some((hash, _)) = &source_stamp {
        super::ref_selection::copy_checked(&audio, work, hash)?
    } else {
        audio
    };
    drop(guard);
    let duration = crate::audio::media::duration(&audio)?;
    let (start, end, text) = if duration <= if cjk { limit } else { limit + 0.5 } {
        (0.0, duration, lib.transcript.clone())
    } else if let Some(words) = words.as_deref() {
        let tmp = work.join(format!("{tag}-16k.wav"));
        crate::audio::media::to_16k_mono(&audio, &tmp)?;
        let (samples, sr) = crate::audio::wavio::read_mono_f32(&tmp)?;
        let _ = std::fs::remove_file(&tmp);
        let pieces = ref_pick::candidates(
            words,
            &samples,
            sr,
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
    crate::audio::media::trim_ref(&audio, &wav, start, end)?;
    if cjk {
        let unsafe_window = || t!("voice-ref-incomplete-timed-window");
        let reader = hound::WavReader::open(&wav).map_err(|_| unsafe_window())?;
        let seconds = f64::from(reader.duration()) / f64::from(reader.spec().sample_rate);
        if seconds > limit {
            return Err(unsafe_window());
        }
        if text.is_some() && (start != 0.0 || end != duration) {
            let words = words.as_deref().unwrap_or_default();
            let seek: f64 = format!("{start:.3}").parse().map_err(|_| unsafe_window())?;
            let requested = ref_pick::whole_words_in(words, duration + 0.001, start, end);
            let measured = ref_pick::whole_words_in(words, duration + 0.001, seek, seek + seconds);
            if !requested.zip(measured).is_some_and(|(wanted, heard)| {
                wanted == heard && heard.iter().all(|w| w.end - seek <= seconds)
            }) {
                return Err(unsafe_window());
            }
        }
    }
    std::fs::write(&txt, text.as_deref().unwrap_or("")).map_err(|e| format!("{}: {e}", txt.display()))?;
    if let Some((hash, revision)) = source_stamp {
        let _guard = library::AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
        let source = library::audio_path(voices, name).ok_or_else(|| t!("voice-ref-source-changed"))?;
        if super::ref_selection::source_hash(&source)? != hash
            || super::ref_selection::source_revision(voices, name, &source, &hash)? != revision
            || library::get(voices, name)?.card.rotate != lib.card.rotate {
            return Err(t!("voice-ref-source-changed"));
        }
        publish_cjk_reference(&work.join("output"), &destination)
    } else {
        Ok((wav, text.filter(|t| !t.trim().is_empty())))
    }
}

#[cfg(test)]
mod tests;
