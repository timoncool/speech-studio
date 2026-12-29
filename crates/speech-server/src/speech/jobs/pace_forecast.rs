use std::collections::{HashMap, HashSet};
use super::{sp, stx, Block, CloudVoice, KeyBatch, SpeechProject};
use serde_json::{json, Value};

fn language<'a>(project: &'a SpeechProject, block: &'a Block) -> &'a str {
    match project.lang_of(block) {
        "auto" if crate::engines::stress::is_russian(&block.text, "auto") => "ru",
        "auto" => "en",
        lang => lang,
    }
}

fn group(project: &SpeechProject, block: &Block, voice: &str) -> String {
    format!("{}\0{}\0{voice}", project.engine_of(block), language(project, block))
}

fn voice(batch: &mut KeyBatch<'_>, block: &Block) -> Option<String> {
    let project = batch.project;
    let engine = project.engine_of(block);
    if crate::engines::is_cloud(engine) {
        let paths = batch.paths;
        let provider = batch.providers.entry(engine.into())
            .or_insert_with(|| CloudVoice::resolve(paths, project, engine));
        return match provider {
            Ok(provider) => provider.voice.clone(),
            Err(_) => None,
        };
    }
    project.voice_of(block).or_else(|| super::render_preset(project, block))
}

pub(super) struct Cue {
    slot: dub_core::fit::Slot,
    free: f64,
    rules: dub_core::fit::FitRules,
}

pub(super) fn cues(project: &SpeechProject) -> HashMap<&str, Cue> {
    let mut cues = HashMap::new();
    if !project.settings.timeline {
        return cues;
    }
    // Match synthesis cue_slot: silent timed lines still delimit a slot, hidden ones do not.
    let mut timed = project.blocks().filter(|b| !b.hidden && b.start.is_some()).peekable();
    let mut previous_end = 0.0;
    while let Some(block) = timed.next() {
        if let (Some(start), Some(end)) = (block.start, block.end) {
            let next = timed.peek().and_then(|b| b.start).unwrap_or(end.max(start) + 3600.0);
            let rules = dub_core::fit::FitRules {
                speech_rate_on: false,
                qc_duration: true,
                max_stretch: project.settings.max_stretch,
                lead_into_silence: project.settings.lead_into_silence,
            };
            let slot = dub_core::fit::slot(start, end, start, next, &rules);
            cues.insert(block.id.as_str(), Cue { slot, free: (start - previous_end).max(0.0), rules });
        }
        previous_end = block.end.unwrap_or(0.0);
    }
    cues
}

fn pace(project: &SpeechProject, block: &Block) -> f64 {
    if crate::engines::get(project.engine_of(block)).is_some_and(|m| m.params.iter().any(|p| p.key == "speed")) {
        super::tts_host::pace_of(project.params_of(block).speed)
    } else {
        1.0
    }
}

const MIN_SAMPLES: usize = 3;

#[derive(Default)]
pub(super) struct Rates {
    groups: HashMap<String, Vec<(String, f64)>>,
    recordings: HashSet<String>,
}

impl Rates {
    pub(super) fn collect(
        batch: &mut KeyBatch<'_>, pid: &str, blocks: &[&Block],
    ) -> Result<Self, String> {
        let mut rates = Self::default();
        let active = blocks.iter().filter(|b| b.active.is_some()).count();
        if active < MIN_SAMPLES || active == blocks.len() {
            return Ok(rates);
        }
        let project = batch.project;
        let dir = super::takes_dir(batch.paths, pid);
        for &block in blocks {
            let Some(take) = block.takes.iter().find(|t| Some(t.n) == block.active) else { continue };
            let key = batch.key(block, None);
            if take.key != key || sp::status_for(project, block, &key) != "ready"
                || take.cut.is_some() || take.qc.as_ref().is_some_and(|qc| !qc.ok())
                || take.voice.is_empty() || voice(batch, block).as_deref() != Some(take.voice.as_str())
                || take.engine.split(':').next() != Some(project.engine_of(block))
                || block.own_ref.is_some() || block.match_previous.is_some()
                || matches!(take.source.as_str(), "own" | "own-fragment")
            {
                continue;
            }
            let path = dir.join(&take.file);
            let meta = match path.metadata() {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            };
            if !meta.is_file() || meta.len() == 0 || (take.bytes > 0 && take.bytes != meta.len()) {
                continue;
            }
            let qc = take.qc.as_ref();
            let syllables = qc.and_then(|q| q.syllables)
                .unwrap_or_else(|| crate::audio::flags::syllables(take.spoken_text.as_deref().unwrap_or(&take.text)));
            let pauses = super::checked_pauses(take, &take.text);
            let words = match qc.and_then(|q| q.speech_secs) {
                Some(seconds) => seconds - qc.and_then(|q| q.inserted_inner_s).unwrap_or(pauses.inserted_inner_s),
                None => take.duration - pauses.inserted_s,
            };
            // Cue fitting speeds the whole recording; native speed changes only speech.
            let seconds = words * super::fit_pace(take) * take.native_speed / pace(project, block);
            rates.insert(group(project, block, &take.voice), block.id.clone(), take.file.to_lowercase(), seconds, syllables);
        }
        Ok(rates)
    }

    pub(super) fn forecast(&self, batch: &mut KeyBatch<'_>, block: &Block, cue: Option<&Cue>) -> (f64, f64, Value) {
        let project = batch.project;
        let engine = project.engine_of(block);
        let resolved = voice(batch, block);
        // Local dictionary rules use the assigned voice before implicit preset selection.
        let scope = if crate::engines::is_cloud(engine) { resolved.clone() } else { project.voice_of(block) };
        let opts = super::prep_opts(batch.paths, project, project.lang_of(block), engine, scope.as_deref(), &[], false);
        let draft = crate::text::prep::prepare_compiled(&block.text, &opts.rules(), &batch.compiled);
        let spoken = super::projected_words(&draft.prepared.text, &draft.lang, engine);
        let pauses = stx::written_pause(&draft.prepared.text).inserted_s;
        let speed = pace(project, block);
        let estimate = resolved
            .filter(|_| block.own_ref.is_none() && block.match_previous.is_none())
            .and_then(|voice| self.estimate(
                &group(project, block, &voice), &block.id, crate::audio::flags::syllables(&spoken), 0.0,
            ));
        let (seconds, mut forecast) = match estimate {
            Some((words, samples, spread)) => (words * speed + pauses,
                json!({"source": "voice", "samples": samples, "spread": spread * speed})),
            None => {
                let cps = dub_core::fit::table_cps(language(project, block));
                let words = dub_core::fit::estimate(&spoken, cps);
                (words * speed + pauses, json!({"source": "table", "samples": 0}))
            }
        };
        forecast["seconds"] = json!(seconds);
        let mut lead = 0.0;
        if let Some(cue) = cue {
            lead = dub_core::fit::lead(seconds, &cue.slot, cue.free, &cue.rules);
            let available = cue.slot.target + lead;
            forecast["available"] = json!(available);
            forecast["overflow"] = json!(seconds > available);
        }
        (seconds, lead, forecast)
    }

    pub(super) fn insert(&mut self, group: String, block: String, recording: String, seconds: f64, syllables: usize) {
        if syllables == 0 || !seconds.is_finite() || seconds <= 0.0 || !self.recordings.insert(recording) {
            return;
        }
        self.groups.entry(group).or_default().push((block, seconds / syllables as f64));
    }

    pub(super) fn estimate(&self, group: &str, block: &str, syllables: usize, pauses: f64) -> Option<(f64, usize, f64)> {
        if syllables == 0 || !pauses.is_finite() || pauses < 0.0 {
            return None;
        }
        let mut rates: Vec<f64> = self.groups.get(group)?.iter()
            .filter(|(id, _)| id != block).map(|(_, rate)| *rate).collect();
        if rates.len() < MIN_SAMPLES {
            return None;
        }
        rates.sort_by(f64::total_cmp);
        let median = rates[rates.len() / 2];
        let mut deviations: Vec<f64> = rates.iter().map(|rate| (rate - median).abs()).collect();
        deviations.sort_by(f64::total_cmp);
        let seconds = median * syllables as f64 + pauses;
        let spread = deviations[deviations.len() / 2] * syllables as f64;
        (seconds.is_finite() && spread.is_finite()).then_some((seconds, rates.len(), spread))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify29_pace_indexed_cues_match_synthesis_neighbors() {
        let mut project = sp::from_lines("Book", "First.\nHidden.\nUntimed.\nSecond.\nLast.", "N");
        project.settings.timeline = true;
        for (i, block) in project.chapters[0].blocks.iter_mut().enumerate() {
            if i != 2 {
                block.start = Some(i as f64);
                block.end = Some(i as f64 + 0.5);
            }
            block.hidden = i == 1;
        }
        let indexed = cues(&project);
        assert_eq!(indexed.len(), 3);
        for block in project.blocks().filter(|b| !b.hidden && b.start.is_some()) {
            let (slot, free, _) = super::super::cue_slot(&project, block).unwrap();
            let cue = &indexed[block.id.as_str()];
            assert_eq!((cue.slot.target, cue.free), (slot.target, free));
        }
    }

    #[test]
    fn independent_rates_exclude_the_target_and_duplicate_recordings() {
        let mut rates = Rates::default();
        for (id, secs) in [("a", 2.0), ("b", 2.2), ("c", 1.8), ("target", 20.0)] {
            rates.insert("voice".into(), id.into(), id.into(), secs, 10);
        }
        rates.insert("voice".into(), "duplicate".into(), "a".into(), 50.0, 10);
        let (seconds, samples, spread) = rates.estimate("voice", "target", 10, 3.0).unwrap();
        assert!((seconds - 5.0).abs() < 1e-9);
        assert_eq!(samples, 3);
        assert!((spread - 0.2).abs() < 1e-9);
        assert!(rates.estimate("other", "target", 10, 0.0).is_none());
    }

    #[test]
    fn rejects_unusable_inputs_and_small_groups() {
        let mut rates = Rates::default();
        rates.insert("v".into(), "a".into(), "a".into(), f64::NAN, 1);
        rates.insert("v".into(), "b".into(), "b".into(), 1.0, 0);
        rates.insert("v".into(), "c".into(), "c".into(), 1.0, 1);
        assert!(rates.estimate("v", "target", 1, 0.0).is_none());
        assert!(rates.estimate("v", "target", 0, 0.0).is_none());
        assert!(rates.estimate("v", "target", 1, f64::NAN).is_none());
    }

    #[test]
    fn independent_synthetic_phrases_compare_voice_and_table() {
        let mut rates = Rates::default();
        for (voice, rate) in [("fast", 0.12), ("slow", 0.4)] {
            for (id, syllables) in [("train1", 8), ("train2", 12), ("train3", 16)] {
                rates.insert(voice.into(), id.into(), format!("{voice}-{id}"), rate * syllables as f64, syllables);
            }
        }
        for (voice, rate) in [("fast", 0.12), ("slow", 0.4)] {
            let mut voice_error = 0.0;
            let mut table_error = 0.0;
            let mut voice_missed = 0;
            let mut table_missed = 0;
            for text in ["Mama made marmalade", "A familiar melody", "The rain is falling"] {
                let syllables = crate::audio::flags::syllables(text);
                let actual = rate * syllables as f64;
                let cue = actual * 0.9;
                let predicted = rates.estimate(voice, "held-out", syllables, 0.0).unwrap().0;
                let table = dub_core::fit::estimate(text, dub_core::fit::table_cps("en"));
                voice_error += (predicted - actual).abs();
                table_error += (table - actual).abs();
                voice_missed += usize::from(actual > cue && predicted <= cue);
                table_missed += usize::from(actual > cue && table <= cue);
            }
            println!("{voice}: voice absolute error {voice_error:.3}, missed {voice_missed}; table absolute error {table_error:.3}, missed {table_missed}");
            assert!(voice_error < 1e-9);
            assert_eq!(voice_missed, 0);
        }
    }
}
