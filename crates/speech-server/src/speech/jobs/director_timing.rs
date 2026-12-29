use super::{Block, SpeechPaths, SpeechProject, SR};
use crate::app::recognition::{CheckModel, Heard};
use crate::performance::{alignment::Alignment, compound_qc, types::digest};
use crate::speech::preparation::reading_map;
use std::path::Path;

pub(in crate::speech) struct Timing {
    pub words: Vec<[u32; 2]>,
    pub protected: Vec<bool>,
}

pub(in crate::speech) fn measure(
    p: &SpeechPaths, book: &SpeechProject, block: &Block, lang: &str, pcm: &[f32], work: &Path,
) -> Result<Timing, String> {
    let binding = book.performance.iter().flat_map(|doc| doc.bindings.iter().flatten())
        .find(|b| b.block_id == block.id).ok_or("unverified")?;
    let reading = binding.reading.as_ref().ok_or("unverified")?;
    let plan = binding.language_plan.as_ref().ok_or("unverified")?;
    if !reading.approved || plan.speech_lang.effective != lang || lang.is_empty() || lang == "auto"
        || plan.segments.iter().any(|s| s.speech_lang.effective != lang)
    {
        return Err("unverified_language_or_reading".into());
    }
    let key = format!("{}@{}", reading.selected.id, reading.selected.rev);
    let text = book.reading_revisions.get(&key).ok_or("stale_reading")?;
    if digest(text) != reading.selected.digest || digest(&block.text) != reading.original.digest {
        return Err("stale_reading".into());
    }
    let (dictionary, indices) = book.reading_dictionary(Some(&p.repo_root))?;
    let permitted = book.reading_boundaries(plan, text, Some((block, &dictionary, &indices)), true)?;
    let mapped = reading_map::prepare(p, book, block, text, reading, plan, &permitted)?;
    if digest(&mapped.engine_text) != reading.prepared_digest {
        return Err("stale_reading".into());
    }
    let alignment = Alignment {
        reading, plan, map: &mapped.map, source: &mapped.source, normalized: &mapped.normalized,
        stressed: &mapped.stressed, engine: &mapped.engine_text,
    };
    let model = CheckModel::selected(&p.repo_root, &p.models_root)?;
    model.supports(lang, true)?;
    let guard = || {
        crate::jobs::check_cancelled()?;
        model.verify(&p.repo_root, &p.models_root, true)
    };
    guard()?;
    let wav = work.join("director-timing.wav");
    crate::audio::wavio::write_mono_f32(&wav, pcm, SR)?;
    let files = [(wav, lang.to_owned(), block.id.clone())];
    let [answer]: [Result<Heard, String>; 1] = model.transcribe(&p.models_root, &files, &guard)?
        .try_into().map_err(|_| "unexpected ASR result count")?;
    guard()?;
    let heard = answer?;
    let words: Vec<_> = heard.words.into_iter().map(|w| (w.word, w.start, w.end)).collect();
    let joined = dub_asr::join_text(words.iter().map(|word| word.0.as_str()));
    if words.is_empty() || crate::audio::qc::normalize_in(&joined, lang) != crate::audio::qc::normalize_in(&heard.text, lang) {
        return Err("unverified_transcript".into());
    }
    let protected = compound_qc::protected_edges(&alignment, &permitted, &words)
        .map_err(|_| "unverified_alignment")?;
    let mut previous = 0;
    let mut intervals = Vec::new();
    for (_, start, end) in words {
        let frame = |s: f64| (s * SR as f64).round() as u32;
        let (a, b) = (frame(start), frame(end));
        if !start.is_finite() || !end.is_finite() || start < 0.0 || a < previous || a >= b || b as usize > pcm.len() {
            return Err("invalid_asr_boundary".into());
        }
        intervals.push([a, b]);
        previous = b;
    }
    Ok(Timing { words: intervals, protected })
}
