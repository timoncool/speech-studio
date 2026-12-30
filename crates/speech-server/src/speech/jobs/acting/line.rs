use super::{context, hash, render_preset, Inputs, Preview, Row, SpeechPaths, SpeechProject};
use crate::app::recognition;
use crate::performance::{alignment::Alignment, alignment_line::{Observation, RecognizedLine}, compile, types::*};
use crate::speech::acting::style;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone)]
pub(in crate::speech) struct Word {
    text: String,
    frames: [u32; 2],
}

pub(in crate::speech) fn observations(
    heard: recognition::Heard, audio: &AudioSlice,
) -> Result<(Transcript, Vec<Word>), String> {
    let frame = |seconds: f64| {
        let value = seconds * f64::from(audio.sample_rate);
        if !value.is_finite() || value < 0.0 || value.round() > f64::from(audio.to - audio.from) {
            return Err("invalid_frames");
        }
        Ok(audio.from + value.round() as u32)
    };
    if audio.from >= audio.to || audio.sample_rate == 0 || heard.words.is_empty() {
        return Err("invalid_frames".into());
    }
    let mut end = audio.from;
    let mut words = Vec::new();
    for word in heard.words {
        let frames = [frame(word.start)?, frame(word.end)?];
        if frames[0] < end || frames[0] >= frames[1] || word.word.trim().is_empty() {
            return Err("invalid_frames".into());
        }
        end = frames[1];
        words.push(Word { text: word.word, frames });
    }
    Ok((Transcript { text: heard.text, rev: 1, confirmed: true }, words))
}

pub(in crate::speech) fn recognize(
    paths: &SpeechPaths, sample: &PerformanceSample, pcm: &[f32], requested: Option<&str>,
) -> Result<(Transcript, Vec<Word>), String> {
    let lang = sample.sample_lang.as_str();
    let options = recognition::reference_asr_options(&paths.repo_root, &paths.models_root, lang)?;
    let id = requested.or_else(|| options["preferred"].as_str()).ok_or("line_asr_missing")?;
    if !options["models"].as_array().is_some_and(|choices| choices.iter().any(|m| m["id"] == id)) {
        return Err("line_asr_missing".into());
    }
    let dir = tempfile::tempdir().map_err(|_| "acting_unavailable")?;
    let wav = dir.path().join("line.wav");
    crate::audio::wavio::write_mono_f32(&wav, pcm, sample.audio.sample_rate)?;
    let (heard, receipt) = recognition::transcribe_reference(
        &paths.repo_root, &paths.models_root, &wav, lang, "line", Some(id),
    ).map_err(|_| "line_asr_failed")?;
    if receipt["id"] != id || receipt["language"] != lang { return Err("line_asr_failed".into()); }
    observations(heard, &sample.audio)
}

pub(in crate::speech) fn dictionary(paths: &SpeechPaths, book: &SpeechProject) -> Result<String, String> {
    let compiled = crate::text::pron_dict::compiled_with_global(&paths.repo_root, &book.dictionary)?;
    hash(&(&book.dictionary, compiled.content_key()))
}

pub(in crate::speech) fn fingerprint(
    paths: &SpeechPaths, book: &SpeechProject, bid: &str,
) -> Result<String, String> {
    let block = book.blocks().find(|b| b.id == bid && !b.hidden).ok_or("request_conflict")?;
    if let Some(preset) = render_preset(book, block) {
        return hash(&(preset, Option::<String>::None));
    }
    let voice = book.voice_of(block).ok_or("missing_voice")?;
    let generation = crate::voices::VoiceGeneration::read(&paths.voices_dir, &voice)?.ok_or("missing_voice")?;
    hash(&(voice, generation.signature()))
}

pub(in crate::speech) struct Target {
    pub original: String,
    pub language: LanguagePlan,
    pub preview: Preview,
    pub rows: Vec<Row>,
    pub permitted: BTreeSet<u32>,
}

impl Target {
    pub fn language(&self, sample: &PerformanceSample) -> Result<(), String> {
        let plan = &self.language;
        let lang = &sample.sample_lang;
        if !matches!(lang.as_str(), "ru" | "zh") || plan.speech_lang.effective != *lang
            || plan.profile.id != *lang || plan.profile.version != "1"
            || plan.sample_lang.as_ref().is_some_and(|s| s.effective != *lang)
            || plan.segments.iter().any(|s| s.speech_lang.effective != *lang
                || s.profile.id != *lang || s.profile.version != "1")
            || sample.reading.as_ref() != Some(&self.preview.reading.selected)
            || sample.purpose != Purpose::Line || !sample.consent
        {
            return Err("line_mismatch".into());
        }
        Ok(())
    }

    pub fn review(
        &self, current: &LineReviewContext, transcript: &Transcript, words: &[Word],
        pcm: &[f32], anchors: &[LineAnchor], focus: Option<(&Focus, u32)>,
    ) -> Result<LineReviewEvidence, String> {
        Self::review_audio(&self.preview.reading, &self.language, &self.preview.mapped, &self.original,
            &self.permitted, current, transcript, words, pcm, anchors, focus)
    }

    pub(super) fn review_audio(
        reading: &Reading, language: &LanguagePlan, mapped: &super::MappedReading, original: &str,
        permitted: &BTreeSet<u32>, current: &LineReviewContext, transcript: &Transcript, words: &[Word],
        pcm: &[f32], anchors: &[LineAnchor], focus: Option<(&Focus, u32)>,
    ) -> Result<LineReviewEvidence, String> {
        let alignment = Alignment {
            reading, plan: language, map: &mapped.map,
            source: &mapped.source, normalized: &mapped.normalized, stressed: &mapped.stressed,
            engine: &mapped.engine_text,
        };
        let observations: Vec<_> = words.iter().map(|w| Observation {
            text: &w.text, frames: w.frames, language: &language.speech_lang.effective,
        }).collect();
        let allowed = |i| permitted.contains(&i);
        let line = RecognizedLine {
            context: current, original, transcript, words: &observations,
            pronunciation_confirmed: transcript.confirmed, anchors, pcm,
        };
        let evidence = alignment.review_line(&line, current, &allowed).map_err(|_| {
            if anchors.is_empty() { "line_mismatch" } else { "source_pause_unverified" }
        })?;
        if let Some((focus, frame)) = focus {
            alignment.project_at(focus, frame, &allowed, &evidence, current).map_err(|_| "invalid_frames")?;
        }
        Ok(evidence)
    }

    pub fn plan(
        self, paths: &SpeechPaths, book: &SpeechProject, candidate: &Candidate, fingerprint: &str,
        sample: &PerformanceSample, current: &LineReviewContext, evidence: &LineReviewEvidence,
        focus: Option<&Focus>,
    ) -> Result<(PerformancePlan, Inputs, Vec<Row>), String> {
        let pid = &current.project_id;
        let bid = &current.block_id;
        let block = book.blocks().find(|b| &b.id == bid && !b.hidden).ok_or("request_conflict")?;
        let ctx = context(book, block, &self.rows)?;
        let binding = ctx.binding;
        if candidate.performance.route != Route::TtsLine || candidate.expected_revision != current.language_plan_rev
            || candidate.performance.variant != "line" || candidate.performance.budget != 1
            || book.performance.iter().flat_map(|d| d.plans.iter().flatten()).any(|p| p.id == candidate.performance.plan_id)
            || binding.sample.as_ref().is_some_and(|s| s.id != sample.id || s.purpose != Purpose::Line)
            || binding.axes.as_ref().is_some_and(|axes| !axes.is_empty()) || binding.intent.is_some()
            || binding.pauses.as_ref().is_some_and(|p| !p.is_empty()) || binding.intensity.is_some()
        {
            return Err("line_mismatch".into());
        }
        let inputs = Inputs::capture(paths, pid, bid, candidate, self.preview, &self.rows)?;
        let snapshot = &inputs.snapshot;
        if snapshot.voice_fingerprint != fingerprint { return Err("request_conflict".into()); }
        let mapped = inputs.mapped();
        let engine = crate::engines::get(&inputs.engine).ok_or("line_mismatch")?;
        let lang = &sample.sample_lang;
        if !crate::engines::supports(&engine, lang) { return Err("line_mismatch".into()); }
        let accepted: Vec<_> = self.rows.iter().filter(|r| &r.block == bid).cloned().collect();
        let locks: BTreeSet<_> = ctx.role.locks.iter().chain(binding.locks.iter().flatten()).map(String::as_str).collect();
        if candidate.rate.is_some_and(|r| r != 1.0) && (locks.contains("pace")
            || accepted.iter().any(|row| row.locks.iter().any(|lock| lock == "pace")))
        {
            return Err("line_mismatch".into());
        }
        let plan = compile::compile(&compile::Input {
            id: &candidate.performance.plan_id, snapshot, original_key: &snapshot.original_key,
            proposed_key: &snapshot.proposed_key, route: Route::TtsLine,
            projection: compile::Projection {
                reading: &snapshot.reading, language: &snapshot.language_plan, map: &mapped.map,
                source: &mapped.source, normalized: &mapped.normalized, stressed: &mapped.stressed,
                engine_text: &mapped.engine_text, permitted: &self.permitted,
            },
            engine: &inputs.engine, adapter_version: &inputs.adapter_version, voice_id: &inputs.voice_id,
            voice_kind: inputs.voice_kind, voice_fingerprint: fingerprint, reference: inputs.policy.as_ref(),
            sample: Some(sample), review: Some((current, evidence)), conversion: None, converter: None,
            languages: BTreeMap::from([(lang.as_str(), compile::LanguageSupport {
                axes: BTreeSet::new(), tone: style::tone(lang),
            })]),
            accepted_rows: &accepted, focus, locks, controls: Vec::new(), report: None, targets: BTreeMap::new(),
        }).map_err(|_| "line_mismatch")?;
        plan.check_current_binding(binding)?;
        inputs.check_plan(paths, &plan, &self.rows).map_err(|_| "request_conflict")?;
        Ok((plan, inputs, self.rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognition_never_clamps_or_retimes() {
        let audio = AudioSlice {
            hash: digest("fixture"), format: "pcm_s16le_mono".into(),
            from: 320, to: 16320, sample_rate: 16000,
        };
        let convert = |start, end| {
            let words = vec![
                crate::voices::ref_pick::Word { word: "我".into(), start: 0.0, end: 0.25 },
                crate::voices::ref_pick::Word { word: "来".into(), start, end },
            ];
            observations(recognition::Heard { text: "我来".into(), words }, &audio)
        };
        let (_, words) = convert(0.25, 1.0).unwrap();
        assert_eq!(words[0].frames, [320, 4320]);
        assert_eq!(words[1].frames, [4320, 16320]);
        for (start, end) in [(0.2, 1.0), (0.4, 0.4), (0.9, 1.1), (-0.1, 0.5), (f64::NAN, 1.0)] {
            assert!(convert(start, end).is_err());
        }
    }
}
