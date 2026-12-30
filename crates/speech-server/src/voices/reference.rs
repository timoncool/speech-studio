use std::fs;
use std::io::Seek;
use std::path::{Path, PathBuf};

use super::{library, ref_pick, ref_selection, snapshot};
use crate::audio::{media, wavio};
use crate::speech::SpeechPaths;

type Piece = (PathBuf, Option<String>);

fn request_key(voice: &snapshot::VoiceSnapshot, limit: f64, turn: usize) -> Result<String, String> {
    // Bundle revisions cover the names and byte digests of all sidecars and the recording.
    let version = if voice.words.as_deref().is_some_and(ref_pick::cjk_timed_reference) {
        "reference-cjk-v3"
    } else {
        "reference-v2"
    };
    let bytes = serde_json::to_vec(&(
        version, voice.source, &voice.name, &voice.revision, &voice.audio_revision,
        voice.parent.as_ref().map(|p| (&p.name, &p.revision)), limit.to_bits(), turn,
    )).map_err(|e| e.to_string())?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Receipt {
    first: usize,
    frames: usize,
    rate: u32,
    tag: String,
}

impl Receipt {
    fn digest(&self, key: &str, audio_revision: &str, text: Option<&str>) -> Result<String, String> {
        let bytes = serde_json::to_vec(&(
            key, self.first, self.frames, self.rate, audio_revision, text,
        )).map_err(|e| e.to_string())?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }
}

fn cached(
    dir: &Path, key: &str, verify: impl FnOnce() -> Result<(), String>,
) -> Result<Option<(Piece, [snapshot::Identity; 3])>, String> {
    let Some(ready) = snapshot::Pin::open(&dir.join("ready.json"))? else { return Ok(None) };
    let ready_guard = ready.guard()?;
    let bytes = ready.bytes()?;
    let Ok(receipt) = serde_json::from_slice::<Receipt>(&bytes) else { return Ok(None) };
    if receipt.tag.len() != 64 || !receipt.tag.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let wav = dir.join(format!("{}.wav", receipt.tag));
    let Some(txt) = snapshot::Pin::open(&wav.with_extension("txt"))? else { return Ok(None) };
    let Some(audio) = snapshot::Pin::open(&wav)? else { return Ok(None) };
    let text_guard = txt.guard()?;
    let audio_guard = audio.guard()?;
    let bytes = txt.bytes()?;
    let Ok(text) = String::from_utf8(bytes) else { return Ok(None) };
    let text = Some(text).filter(|s| !s.is_empty());
    let revision = library::recording_digest(audio_guard.file(), &wav)?;
    if receipt.digest(key, &revision, text.as_deref())? != receipt.tag {
        return Ok(None);
    }
    verify()?;
    for (pin, guard) in [(&ready, &ready_guard), (&txt, &text_guard), (&audio, &audio_guard)] {
        guard.verify(&pin.path)?;
        if !pin.matches()? {
            return Err(library::CHANGED.into());
        }
    }
    Ok(Some(((wav, text), [ready.id, txt.id, audio.id])))
}

fn publish(
    dir: &Path, key: &str, start: f64, text: Option<String>,
    encode: impl FnOnce(&Path) -> Result<(), String>,
    verify: impl FnOnce() -> Result<(), String>,
    write_text: impl FnOnce(&Path, &str) -> std::io::Result<()>,
) -> Result<Piece, String> {
    let io = |e: std::io::Error| e.to_string();
    let stage = tempfile::tempdir_in(dir.parent().ok_or(library::CHANGED)?).map_err(io)?;
    let wav = stage.path().join("piece.wav");
    SpeechPaths::cache_reference(&wav, encode, || Ok(()))?;
    let encoded = snapshot::Pin::open(&wav)?.ok_or(library::CHANGED)?.guard()?;
    let reader = hound::WavReader::new(encoded.file()).map_err(|e| e.to_string())?;
    let rate = reader.spec().sample_rate;
    let frames = reader.duration() as usize;
    drop(reader);
    if rate == 0 || frames == 0 {
        return Err(t!("voice-ref-invalid"));
    }
    let first = ref_selection::sample_window(start, start, rate).start;
    let mut receipt = Receipt { first, frames, rate, tag: String::new() };
    encoded.file().rewind().map_err(io)?;
    let revision = library::recording_digest(encoded.file(), &wav)?;
    receipt.tag = receipt.digest(key, &revision, text.as_deref())?;
    encoded.verify(&wav)?;
    drop(encoded);
    let file = format!("{}.wav", receipt.tag);
    let staged = stage.path().join(&file);
    fs::rename(wav, &staged).map_err(io)?;
    write_text(&staged.with_extension("txt"), text.as_deref().unwrap_or("")).map_err(io)?;
    fs::write(stage.path().join("ready.json"), serde_json::to_vec(&receipt).map_err(|e| e.to_string())?).map_err(io)?;

    // Only a complete directory is visible. A prior corrupt generation stays
    // in place until the replacement and its source have both been checked.
    let _publication = SpeechPaths::queued_guard()?;
    let ((checked, checked_text), identities) = cached(stage.path(), key, verify)?.ok_or(library::CHANGED)?;
    if checked != staged || checked_text != text {
        return Err(library::CHANGED.into());
    }
    let retired = if dir.try_exists().map_err(io)? {
        let retired = tempfile::tempdir_in(dir.parent().ok_or(library::CHANGED)?).map_err(io)?;
        fs::rename(dir, retired.path().join("previous")).map_err(io)?;
        Some(retired)
    } else {
        None
    };
    // Windows requires releasing the directory guards for rename. Reopen all
    // three entries at their final names before discarding the old generation.
    let mut installed = false;
    let result = (|| {
        fs::rename(stage.path(), dir).map_err(io)?;
        installed = true;
        let (piece, published) = cached(dir, key, || Ok(()))?.ok_or(library::CHANGED)?;
        if published != identities || piece.0 != dir.join(file) || piece.1 != text {
            return Err(library::CHANGED.to_string());
        }
        Ok(piece)
    })();
    result.map_err(|mut error| {
        if installed {
            if let Err(e) = fs::rename(dir, stage.path()) {
                error.push_str(&format!("; rollback {}: {e}", dir.display()));
            }
        }
        if let Some(retired) = retired {
            if let Err(e) = fs::rename(retired.path().join("previous"), dir) {
                error.push_str(&format!("; rollback: {e}; recovery: {}", retired.keep().display()));
            }
        }
        error
    })
}

pub(crate) fn prepare_reference(voices: &Path, name: &str, limit: f64, take: u32) -> Result<Piece, String> {
    if !limit.is_finite() || limit <= 0.0 {
        return Err(t!("voice-ref-invalid"));
    }
    library::get(voices, name)?;
    let voice = snapshot::capture_in(voices, name, "current")?;
    prepare_snapshot(voices, &voice, limit, take, || {
        if !snapshot::same_snapshot_in(voices, &voice)? {
            return Err(library::CHANGED.into());
        }
        Ok(())
    })
}

pub(super) fn prepare_snapshot(
    voices: &Path, voice: &snapshot::VoiceSnapshot, limit: f64, take: u32,
    verify: impl Fn() -> Result<(), String>,
) -> Result<Piece, String> {
    if !limit.is_finite() || limit <= 0.0 {
        return Err(t!("voice-ref-invalid"));
    }
    let turn = if voice.card.rotate { take.saturating_sub(1) as usize } else { 0 };
    let key = request_key(voice, limit, turn)?;
    let work = voices.join(library::WORK);
    let cache = work.join("refs");
    fs::create_dir_all(&cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let dir = cache.join(&key);
    let locks = work.join("ref-locks");
    fs::create_dir_all(&locks).map_err(|e| format!("{}: {e}", locks.display()))?;
    let lock = fs::File::options().read(true).write(true).create(true).truncate(false)
        .open(locks.join(&key)).map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    if let Some((piece, _)) = cached(&dir, &key, &verify)? {
        return Ok(piece);
    }
    SpeechPaths::check_dispatch()?;
    let frozen = voice.freeze_audio()?;
    let audio = &frozen.path;
    let duration = media::duration(audio)?;
    let cjk = voice.words.as_deref().is_some_and(ref_pick::cjk_timed_reference);
    let mut strict = None;
    let (start, end, text) = if duration <= limit || (!cjk && duration <= limit + 0.5) {
        // The seek API accepts milliseconds; let EOF, not rounding down, end a complete word.
        let end = if cjk { (duration * 1000.0).ceil() / 1000.0 } else { duration };
        (0.0, end, voice.transcript.clone())
    } else if let Some(words) = &voice.words {
        let tmp = tempfile::Builder::new().suffix(".wav").tempfile_in(&cache)
            .map_err(|e| e.to_string())?.into_temp_path();
        let rate = ref_selection::convert(audio, &tmp)?;
        let (samples, sr) = wavio::read_mono_f32(&tmp)?;
        if cjk {
            if sr != 16_000 || rate == 0 || samples.iter().any(|x| !x.is_finite()) {
                return Err(t!("voice-ref-invalid"));
            }
            let mut pieces = ref_selection::windows(words, &samples, sr, rate, limit);
            pieces.truncate(4);
            if pieces.is_empty() {
                return Err(t!("voice-ref-invalid"));
            }
            let candidate = pieces.swap_remove(turn % pieces.len());
            let cut = (candidate.start, candidate.end, Some(candidate.text.clone()));
            strict = Some((words, candidate, samples.len() as f64 / sr as f64, rate.min(48_000)));
            cut
        } else {
            let pieces = ref_pick::candidates(words, &samples, sr, (limit * 0.4).min(5.0), limit,
                if voice.card.rotate { 4 } else { 1 });
            match pieces.get(turn % pieces.len().max(1)) {
                Some(c) => (c.start, c.end, Some(c.text.clone())),
                None => (0.0, limit, None),
            }
        }
    } else {
        (0.0, limit, None)
    };
    publish(&dir, &key, start, text.filter(|s| !s.trim().is_empty()), |dst| {
        if let Some((words, candidate, total, rate)) = strict {
            ref_selection::render_candidate(audio, dst, words, &candidate, total, rate, limit, media::trim_ref)?;
            Ok(())
        } else {
            media::trim_ref(audio, dst, start, end)?;
            if cjk {
                let (samples, rate) = wavio::read_mono_f32(dst)?;
                let total = samples.len() as f64 / rate as f64;
                let words = voice.words.as_deref().ok_or(library::CHANGED)?;
                if total > limit || samples.iter().any(|x| !x.is_finite()) || !ref_selection::usable_audio(&samples)
                    || ref_pick::whole_words_in(words, total, 0.0, total).is_none() {
                    return Err(t!("voice-ref-invalid"));
                }
            }
            Ok(())
        }
    }, || {
        frozen.verify()?;
        verify()
    }, |path, text| fs::write(path, text))
}

#[cfg(test)]
mod tests;
