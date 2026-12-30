use super::*;
use crate::engines::models::DRAMA_TTS;
use crate::speech::review_montage::digest;

#[cfg(test)]
mod tests;

fn language(book: &SpeechProject, b: &Block) -> Option<String> {
    comparable_language(book.lang_of(b), &b.text)
}

pub(in crate::speech) fn comparable_language(code: &str, text: &str) -> Option<String> {
    let code = code.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    let text = stx::visible(text).to_lowercase();
    let mut scripts = 0;
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        scripts |= match c {
            'a'..='z' | 'À'..='ɏ' => 1,
            'Ѐ'..='ӿ' => 2,
            '㐀'..='鿿' => 4,
            'ぁ'..='ヿ' => 8,
            '가'..='힣' => 16,
            _ => return None,
        };
    }
    let uk = text.contains(['ї','і','є','ґ']);
    let ru = text.contains(['ы','э','ъ','ё']);
    match (code.as_str(), scripts) {
        ("en" | "es" | "pt" | "fr" | "de" | "it" | "nl" | "pl" | "tr", 1)
        | ("zh", 4) | ("ja", 4 | 8 | 12) | ("ko", 16) => Some(code),
        ("ru", 2) if !uk => Some(code),
        ("uk", 2) if !ru => Some(code),
        ("auto" | "", 8 | 12) => Some("ja".into()),
        ("auto" | "", 2) if uk && !ru => Some("uk".into()),
        _ => None,
    }
}

fn active(b: &Block) -> Option<&Take> {
    b.takes.iter().find(|t| Some(t.n) == b.active)
}

fn rate(take: &Take) -> Option<f64> {
    let qc = take.qc.as_ref().filter(|qc| qc.ok() && qc.timed.len() >= 2)?;
    let mut seconds = take.duration;
    let mut last = 0.0;
    for (i, (_, start, end)) in qc.timed.iter().enumerate() {
        if *start < last || end <= start || *end > take.duration { return None; }
        if i > 0 && start - last >= 1.0 { seconds -= start - last; }
        last = *end;
    }
    (seconds > 0.0).then(|| 60.0 * qc.timed.len() as f64 / seconds)
}

pub(in crate::speech) struct Match<'a> {
    pub source: &'a Block,
    pub take: &'a Take,
    pub correction: Option<f64>,
    pub fingerprint: String,
}

pub(in crate::speech) fn match_previous<'a>(book: &'a SpeechProject, b: &Block) -> Result<Match<'a>, &'static str> {
    if book.engine_of(b) != DRAMA_TTS { return Err("not_drama"); }
    let (chapter, index) = book.chapters.iter().find_map(|c| {
        c.blocks.iter().position(|line| line.id == b.id).map(|i| (c, i))
    }).ok_or("unknown_block")?;
    let source = &chapter.blocks[index.checked_sub(1).ok_or("chapter_start")?];
    if let Some(link) = &b.match_previous {
        if link.target != b.id || link.source != source.id { return Err("previous_changed"); }
    }
    if source.hidden || b.hidden { return Err("hidden"); }
    if source.match_previous.is_some() || book.blocks().any(|line| {
        line.match_previous.as_ref().is_some_and(|link| link.source == b.id)
    }) { return Err("chain"); }
    if source.speaker.trim().is_empty() || source.speaker != b.speaker { return Err("speaker"); }
    if sp::silent_for(book, source) || sp::silent_for(book, b) { return Err("silent"); }
    let lang = language(book, source).ok_or("unknown_language")?;
    if language(book, b).as_ref() != Some(&lang) { return Err("language"); }
    let take = active(source).ok_or("no_active")?;
    if take.cut.is_some() || b.cut_previous || take.fit_over { return Err("cut"); }
    if take.pending_recording.is_some() || !take.flawed.is_empty() || take.qc.as_ref().is_some_and(|qc| !qc.ok()) {
        return Err("failed_qc");
    }
    if take.matched_audio.is_some() || take.alignment_trial.is_some() { return Err("chain"); }
    if !sp::recording_file(&take.file) || !(take.duration > 0.0) || take.text != source.text
        || take.spoken_text.as_deref().is_none_or(sp::says_nothing)
    { return Err("missing_speech"); }
    let baseline = match &b.match_previous {
        Some(link) => link.baseline_wpm,
        None => active(b).and_then(rate),
    };
    let correction = rate(take).zip(baseline.filter(|n| *n > 0.0)).map(|(a, b)| (a / b).clamp(0.92, 1.08));
    let fingerprint = digest(&json!(["drama-match-v1", chapter.id, index, source.id, b.id, lang, b.speaker,
        source.lang, b.lang, book.settings.lang, book.params_of(source), source.direction, source.own_ref,
        take.n, take.file, take.created, take.bytes, take.engine, take.text, take.spoken_text, take.duration,
        take.qc, correction]));
    Ok(Match { source, take, correction, fingerprint })
}

pub(super) fn propose(book: &SpeechProject, b: &Block) -> Result<sp::Alignment, String> {
    let previous = match_previous(book, b)?;
    Ok(sp::Alignment { target:b.id.clone(), source:previous.source.id.clone(), baseline_wpm:active(b).and_then(rate) })
}

pub(super) fn recording(p: &SpeechPaths, pid: &str, previous: &Match) -> Result<String, String> {
    let take = previous.take;
    let path = recording_path(&takes_dir(p, pid), &take.file)?;
    let hash = crate::setup::sha256_file(&path, &|| false).map_err(|e| e.to_string())?.ok_or("missing source digest")?;
    if take.bytes != 0 && std::fs::metadata(&path).map_err(|e| e.to_string())?.len() != take.bytes {
        return Err(t!("speech-fragment-edited"));
    }
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wav")) {
        let (samples, sr) = crate::audio::wavio::read_mono_f32(&path)?;
        verify_samples(&samples, sr, take.duration)?;
    }
    Ok(hash)
}

#[derive(Default)]
pub(super) struct SourceRead {
    recordings: BTreeMap<(String, u64, u64), Result<String, String>>,
}

impl SourceRead {
    pub(super) fn stale(&mut self, p: &SpeechPaths, pid: &str, book: &SpeechProject, b: &Block, key: &str) -> bool {
        if b.match_previous.is_none() || sp::status_for(book, b, key) != "ready" {
            return false;
        }
        let Ok(previous) = match_previous(book, b) else { return true };
        let take = previous.take;
        let identity = (take.file.clone(), take.bytes, take.duration.to_bits());
        let actual = self.recordings.entry(identity).or_insert_with(|| recording(p, pid, &previous));
        match actual {
            Ok(hash) => active(b).and_then(|t| t.matched_audio.as_deref()) != Some(hash.as_str()),
            Err(_) => true,
        }
    }
}

pub(super) fn verify_samples(samples: &[f32], sr: u32, duration: f64) -> Result<(), String> {
    if sr == 0 || (samples.len() as f64 / sr as f64 - duration).abs() > 0.01
        || !samples.iter().any(|s| s.abs() > 0.0001) {
        return Err("silent or truncated source".into());
    }
    Ok(())
}
