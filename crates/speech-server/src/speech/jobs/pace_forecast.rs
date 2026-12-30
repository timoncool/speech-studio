use std::collections::{HashMap, HashSet};
use super::{sp, stx, Block, CloudVoice, KeyBatch, SpeechProject};
use serde_json::{json, Value};

pub(in crate::speech) fn forecast_draft(
    project: &SpeechProject, block: &Block, voice: Option<&str>, compiled: &crate::text::pron_dict::Compiled,
) -> crate::text::prep::Draft {
    let opts = speech_engines::prepare::Opts {
        lang: project.lang_of(block), voice, engine: project.engine_of(block), entries: &[],
        normalize: project.settings.normalize, normalize_off: &project.settings.normalize_off, stress: false,
    };
    crate::text::prep::prepare_compiled(&block.text, &opts.rules(), compiled)
}

pub(in crate::speech) fn table_seconds(project: &SpeechProject, block: &Block, prepared: &str, lang: &str) -> f64 {
    let engine = project.engine_of(block);
    let code = project.lang_of(block);
    let inferred;
    let table = if matches!(code, "auto" | "") {
        inferred = super::alignment::comparable_language(code, prepared);
        inferred.as_deref().unwrap_or_else(|| {
            if crate::engines::stress::is_russian(prepared, "auto") { "ru" } else { "en" }
        })
    } else { code };
    let cps = dub_core::fit::table_cps(table);
    let mut rate = 1.0;
    let mut units = 0.0;
    for piece in stx::pieces(prepared) {
        match piece {
            stx::Piece::Rate(value) if value.is_finite() && value > 0.0 => rate = value,
            stx::Piece::Say(text) => {
                let spoken = super::projected_words(&text, lang, engine);
                let count = dub_core::fit::text_units(&spoken);
                if count > 0 {
                    units += (count + usize::from(units > 0.0)) as f64 / rate;
                }
            }
            _ => {}
        }
    }
    units / cps * pace(project, block) + stx::written_pause(prepared).inserted_s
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

pub(in crate::speech) struct Cue {
    slot: dub_core::fit::Slot,
    room: f64,
    free: f64,
    rules: dub_core::fit::FitRules,
}

impl Cue {
    pub(in crate::speech) fn new(project: &SpeechProject, start: f64, end: f64, next: Option<f64>, previous_end: f64) -> Self {
        let rules = dub_core::fit::FitRules {
            speech_rate_on: false, qc_duration: true, max_stretch: project.settings.max_stretch,
            lead_into_silence: project.settings.lead_into_silence,
        };
        let slot = dub_core::fit::slot(start, end, start, next.unwrap_or(end.max(start) + 3600.0), &rules);
        // Synthesis reserves a minimum slot and an open tail; neither is real cue time.
        let room = (next.unwrap_or(end) - start).max(0.0);
        Self { slot, room, free: (start - previous_end).max(0.0), rules }
    }

    fn lead(&self, seconds: f64) -> f64 {
        dub_core::fit::lead(seconds, &self.slot, self.free, &self.rules)
    }

    pub(in crate::speech) fn verdict(&self, seconds: f64, lead: Option<f64>) -> dub_core::fit::Verdict {
        let target = self.room + lead.unwrap_or_else(|| self.lead(seconds));
        if target <= 0.05 && seconds > target + 1e-9 {
            return dub_core::fit::Verdict::Impossible;
        }
        dub_core::fit::verdict(seconds, &dub_core::fit::Slot { target, ..self.slot }, &self.rules)
    }
}

pub(super) fn cues(project: &SpeechProject) -> HashMap<&str, Cue> {
    let mut cues = HashMap::new();
    if !project.settings.timeline {
        return cues;
    }
    // Match synthesis cue_slot: silent timed lines still delimit a slot, hidden ones do not.
    let neighbors = sp::cue_neighbors(project);
    for block in project.blocks().filter(|b| !b.hidden) {
        if let (Some(start), Some(end)) = (block.start, block.end) {
            let (next, previous_end) = neighbors[block.id.as_str()];
            cues.insert(block.id.as_str(), Cue::new(project, start, end, next, previous_end));
        }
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

fn group(batch: &KeyBatch<'_>, block: &Block, voice: &str, prepared: &str) -> Option<String> {
    let project = batch.project;
    let engine = project.engine_of(block);
    if voice.trim().is_empty() || block.own_ref.is_some() || block.match_previous.is_some()
        || (batch.sources.contains_key(block.id.as_str()) && crate::engines::get(engine)?.continuation)
        || project.voxcpm_adapter(block).is_some()
    {
        return None;
    }
    let lang = super::alignment::comparable_language(project.lang_of(block), prepared)?;
    if super::alignment::comparable_language(project.lang_of(block), &block.text).as_ref() != Some(&lang) {
        return None;
    }
    let mut params = project.params_of(block);
    if !params.speed.is_finite() || params.speed <= 0.0 { return None; }
    params.seed = 0;
    // A single syllable rate cannot represent multiple deliveries within a line.
    for piece in stx::pieces(prepared) {
        match piece {
            stx::Piece::Rate(r) if r != 1.0 => return None,
            stx::Piece::Say(text) if text.contains(['<', '[', '(']) => return None,
            _ => {}
        }
    }
    Some(json!([engine, voice, lang, project.lang_of(block), block.direction.trim(), params]).to_string())
}

fn evidence(batch: &KeyBatch<'_>, block: &Block, take: &sp::Take) -> Option<Value> {
    let origin = take.origin.as_ref()?;
    let sp::TakeOrigin::Rendered { engine, model, weights, manifest_revisions, voice, language,
        direction_digest, engine_speed, rates, fit_stretch, .. } = origin else { return None };
    let project = batch.project;
    let lang = super::alignment::comparable_language(project.lang_of(block), &take.text)?;
    if !origin.safe_render() || engine != project.engine_of(block) || *fit_stretch != take.fit_stretch
        || rates.is_empty() || rates.iter().any(|rate| *rate != 1.0) || take.direction.trim() != block.direction.trim()
        || language.iter().chain(&take.spoken_lang).any(|code| {
            !matches!(code.as_str(), "na" | "auto" | "") && code.split(['-', '_']).next() != Some(lang.as_str())
        })
        || take.spoken_text.as_ref().is_some_and(|text| {
            super::alignment::comparable_language(&lang, text).as_ref() != Some(&lang)
        })
    {
        return None;
    }
    let digest = |value: &str| format!("blake3:{}", blake3::hash(value.as_bytes()).to_hex());
    let cloud = crate::engines::is_cloud(engine);
    let expected = if cloud {
        &batch.providers.get(engine)?.as_ref().ok()?.model
    } else {
        batch.engines.get(engine)?
    };
    if expected.starts_with('!') || (model != expected && model != &digest(expected))
        || (!cloud && &take.engine != expected)
        || (cloud && take.engine != format!("{engine}:{expected}"))
    {
        return None;
    }
    match voice {
        sp::VoiceOrigin::Cloud { id: Some(id) } if cloud && *id == digest(&take.voice) => {}
        sp::VoiceOrigin::Preset { id } if super::preset_of(engine, Some(&take.voice)).is_some()
            && *id == digest(&take.voice) => {}
        sp::VoiceOrigin::Library { audio_revision, .. } => {
            let tag = batch.tags.get(&(engine.clone(), Some(take.voice.clone())))?;
            if tag.generation.as_ref()?.revision() != audio_revision.as_str() { return None; }
        }
        _ => return None,
    }
    let direction = block.direction.trim();
    if direction_digest.as_ref().is_some_and(|id| direction.is_empty() || *id != digest(direction)) {
        return None;
    }
    let speeds = crate::engines::get(engine)?.params.iter().any(|param| param.key == "speed");
    match engine_speed {
        Some(speed) if speeds && (*speed / take.native_speed - project.params_of(block).speed).abs() < 1e-8 => {}
        None if !speeds && take.native_speed == 1.0 => {}
        _ => return None,
    }
    Some(json!([model, weights, manifest_revisions, voice, language, direction_digest]))
}

#[derive(Default)]
pub(super) struct Rates {
    groups: HashMap<String, Vec<(String, f64)>>,
    recordings: HashSet<String>,
    summaries: HashMap<String, (f64, usize, f64)>,
    training: HashSet<String>,
}

impl Rates {
    pub(super) fn collect(
        batch: &mut KeyBatch<'_>, pid: &str, blocks: &[&Block],
        keys: Option<&std::collections::BTreeMap<String, String>>,
    ) -> Result<Self, String> {
        let mut rates = Self::default();
        let active = blocks.iter().filter(|b| b.active.is_some()).count();
        if active < MIN_SAMPLES || active == blocks.len() {
            return Ok(rates);
        }
        let project = batch.project;
        let dir = super::takes_dir(batch.paths, pid);
        let mut identities = HashMap::new();
        let mut ambiguous = HashSet::new();
        for &block in blocks {
            let Some(take) = block.takes.iter().find(|t| Some(t.n) == block.active) else { continue };
            if !take.duration.is_finite() || take.duration <= 0.0 || !take.native_speed.is_finite()
                || take.native_speed <= 0.0 || take.pending_recording.is_some() || !take.flawed.is_empty()
                || !sp::recording_file(&take.file) || take.matched_audio.is_some() || take.alignment_trial.is_some()
                || block.match_previous.is_some() || take.text != block.text || take.fit_over
                || take.bytes == 0 || take.origin.is_none()
            {
                continue;
            }
            let key = keys.and_then(|k| k.get(&block.id)).cloned().unwrap_or_else(|| batch.key(block, None));
            if key.is_empty() || key.starts_with('!') || take.key != key || sp::status_for(project, block, &key) != "ready"
                || take.cut.is_some() || take.qc.as_ref().is_some_and(|qc| !qc.ok())
                || take.voice.is_empty() || voice(batch, block).as_deref() != Some(take.voice.as_str())
                || take.engine.split(':').next() != Some(project.engine_of(block))
                || !matches!(take.source.as_str(), "synth" | "multitake" | "retry" | "ab")
            {
                continue;
            }
            let Some(identity) = evidence(batch, block, take) else { continue };
            let scope = if crate::engines::is_cloud(project.engine_of(block)) {
                Some(take.voice.clone())
            } else { project.voice_of(block) };
            let draft = forecast_draft(project, block, scope.as_deref(), &batch.compiled);
            let Some(group) = group(batch, block, &take.voice, &draft.prepared.text) else { continue };
            let path = dir.join(&take.file);
            let meta = match path.metadata() {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            };
            if !meta.is_file() || take.bytes != meta.len() {
                continue;
            }
            let qc = take.qc.as_ref();
            let Some(syllables) = qc.and_then(|q| q.syllables)
                .or_else(|| take.spoken_text.as_deref().map(crate::audio::flags::syllables)) else { continue };
            let pauses = super::checked_pauses(take, &take.text);
            let words = match qc.and_then(|q| q.speech_secs) {
                Some(seconds) => {
                    let inserted = qc.and_then(|q| q.inserted_inner_s).unwrap_or(pauses.inserted_inner_s);
                    if inserted < 0.0 || seconds > take.duration { continue; }
                    seconds - inserted
                }
                None => take.duration - pauses.inserted_s,
            };
            // Cue fitting speeds the whole recording; native speed changes only speech.
            let seconds = words * super::fit_pace(take) * take.native_speed / pace(project, block);
            if *identities.entry(group.clone()).or_insert_with(|| identity.clone()) != identity {
                ambiguous.insert(group);
                continue;
            }
            rates.insert(group, block.id.clone(), take.file.to_lowercase(), seconds, syllables);
        }
        for group in ambiguous {
            rates.groups.remove(&group);
        }
        for group in rates.groups.keys() {
            if let Some(summary) = rates.estimate(group, "", 1, 0.0) {
                rates.summaries.insert(group.clone(), summary);
            }
        }
        Ok(rates)
    }

    pub(super) fn forecast(&self, batch: &mut KeyBatch<'_>, block: &Block, cue: Option<&Cue>) -> (f64, f64, Value) {
        let project = batch.project;
        let engine = project.engine_of(block);
        let resolved = voice(batch, block);
        // Local dictionary rules use the assigned voice before implicit preset selection.
        let scope = if crate::engines::is_cloud(engine) { resolved.clone() } else { project.voice_of(block) };
        let draft = forecast_draft(project, block, scope.as_deref(), &batch.compiled);
        let speed = pace(project, block);
        let estimate = resolved
            .filter(|_| !self.groups.is_empty())
            .and_then(|voice| group(batch, block, &voice, &draft.prepared.text))
            .and_then(|group| {
                let spoken = super::projected_words(&draft.prepared.text, &draft.lang, engine);
                self.estimate(&group, &block.id, crate::audio::flags::syllables(&spoken), 0.0)
            });
        let (seconds, mut forecast) = match estimate {
            Some((words, samples, spread)) => (words * speed + stx::written_pause(&draft.prepared.text).inserted_s,
                json!({"source": "voice", "samples": samples, "spread": spread * speed})),
            None => {
                let seconds = table_seconds(project, block, &draft.prepared.text, &draft.lang);
                (seconds, json!({"source": "table", "samples": 0}))
            }
        };
        forecast["seconds"] = json!(seconds);
        let mut lead = 0.0;
        if let Some(cue) = cue {
            lead = cue.lead(seconds);
            let available = cue.room + lead;
            forecast["available"] = json!(available);
            forecast["overflow"] = json!(seconds > available + 1e-9);
        }
        (seconds, lead, forecast)
    }

    pub(super) fn insert(&mut self, group: String, block: String, recording: String, seconds: f64, syllables: usize) {
        if syllables == 0 || !seconds.is_finite() || seconds <= 0.0 || !self.recordings.insert(recording) {
            return;
        }
        self.training.insert(block.clone());
        self.groups.entry(group).or_default().push((block, seconds / syllables as f64));
    }

    pub(super) fn estimate(&self, group: &str, block: &str, syllables: usize, pauses: f64) -> Option<(f64, usize, f64)> {
        if syllables == 0 || !pauses.is_finite() || pauses < 0.0 {
            return None;
        }
        if !self.training.contains(block) {
            if let Some(&(median, count, deviation)) = self.summaries.get(group) {
                let seconds = median * syllables as f64 + pauses;
                let spread = deviation * syllables as f64;
                return (seconds.is_finite() && spread.is_finite()).then_some((seconds, count, spread));
            }
        }
        let mut rates: Vec<f64> = self.groups.get(group)?.iter()
            .filter(|(id, _)| id != block).map(|(_, rate)| *rate).collect();
        if rates.len() < MIN_SAMPLES {
            return None;
        }
        let middle = rates.len() / 2;
        let median = *rates.select_nth_unstable_by(middle, f64::total_cmp).1;
        for value in &mut rates {
            *value = (*value - median).abs();
        }
        let seconds = median * syllables as f64 + pauses;
        let spread = *rates.select_nth_unstable_by(middle, f64::total_cmp).1 * syllables as f64;
        (seconds.is_finite() && spread.is_finite()).then_some((seconds, rates.len(), spread))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{keys_checked, takes_dir, timeline_for, SpeechPaths};

    #[test]
    fn language_evidence_is_not_the_table_guess() {
        for (code, text, expected) in [
            ("ru", "Привет", Some("ru")), ("en", "Hello", Some("en")),
            ("auto", "Київ", Some("uk")), ("auto", "Привет", None),
            ("auto", "Hello", None), ("auto", "Hello мир", None), ("auto", "中文", None),
        ] {
            assert_eq!(super::super::alignment::comparable_language(code, text).as_deref(), expected);
        }
    }

    #[test]
    fn table_and_badge_share_block_language_speed_pauses_and_boundary() {
        let mut book = sp::from_lines("Book", "你好世界你好世界你好世\nNext.\nLast.", "N");
        book.settings.engine = "supertonic".into();
        book.settings.lang = "en".into();
        book.settings.timeline = true;
        book.settings.lead_into_silence = false;
        let blocks = &mut book.chapters[0].blocks;
        blocks[0].lang = "zh".into();
        blocks[0].start = Some(0.0);
        blocks[0].end = Some(1.0);
        blocks[1].start = Some(1.0);
        blocks[1].end = Some(2.0);
        let check = |book: &SpeechProject, seconds: f64, available: f64, fit: &str| {
            let b = &book.chapters[0].blocks[0];
            let rows = super::super::timeline(book);
            let forecast = &rows[0]["forecast"];
            assert_eq!(forecast["source"], "table");
            assert!((forecast["seconds"].as_f64().unwrap() - seconds).abs() < 1e-8);
            assert_eq!(forecast["available"], available);
            assert_eq!(forecast["overflow"], seconds > available);
            assert!(rows[2]["forecast"].get("available").is_none());
            assert_eq!(sp::fit_forecast(book, b), Some(fit));
            assert_eq!(sp::with_status(book, &Default::default())["status"][&b.id]["fit"], fit);
        };
        book.settings.params.speed = crate::engines::supertonic::DEFAULT_SPEED;
        check(&book, 2.0, 1.0, "impossible");
        book.settings.params.speed *= 2.0;
        check(&book, 1.0, 1.0, "fits");
        book.chapters[0].blocks[0].text = "[pause 1s] 你好 [pause 2s] 世界 [pause 3s]".into();
        check(&book, 6.0 + 5.0 / 11.0, 1.0, "impossible");
        book.chapters[0].blocks[1].start = Some(0.0);
        check(&book, 6.0 + 5.0 / 11.0, 0.0, "impossible");
        book.chapters[0].blocks[1].start = Some(1.0);
        let b = &mut book.chapters[0].blocks[0];
        b.active = Some(1);
        b.takes.push(sp::Take { n: 1, duration: 3.0, cut: Some([0.5, 1.25]), ..Default::default() });
        assert_eq!(sp::fit_forecast(&book, &book.chapters[0].blocks[0]), Some("fits"));
        let rows = super::super::timeline(&book);
        assert_eq!(rows[0]["end"], 0.75);
        assert!(rows[0].get("forecast").is_none());
    }

    #[test]
    fn rendered_preset_groups_are_indexed_and_only_predict_unrecorded_peers() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("workspace"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
        };
        let pid = sp::new_id();
        let dir = takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        let mut book = sp::from_lines("Book", &"Mama mama.\n".repeat(1000), "Reader");
        book.settings.engine = "supertonic".into();
        book.settings.lang = "en".into();
        book.settings.voice = Some("F1".into());
        let speed = book.settings.params.speed;
        let blocks = &mut book.chapters[0].blocks;
        blocks[501].voice = Some("F2".into());
        blocks[502].direction = "calm".into();
        let mut faster = book.settings.params.clone();
        faster.speed *= 1.1;
        blocks[503].params = Some(faster);
        blocks[504].lang = "auto".into();
        let keys = keys_checked(&p, &book).unwrap();
        for (index, b) in book.chapters[0].blocks[..500].iter_mut().enumerate() {
            let file = format!("{index}.wav");
            std::fs::write(dir.join(&file), b"audio").unwrap();
            let id = format!("blake3:{}", blake3::hash(if index == 0 { b"F2" } else { b"F1" }).to_hex());
            let origin = sp::TakeOrigin::Rendered {
                app_version: "1.0".into(), engine: "supertonic".into(), model: "supertonic:int8".into(),
                weights: sp::WeightOrigin::Unknown, manifest_revisions: vec![], voice: sp::VoiceOrigin::Preset { id },
                language: Some("en".into()), direction_digest: None, engine_speed: Some(speed),
                rates: vec![1.0], rate_chars: vec![10], fit_stretch: 1.0,
            };
            b.active = Some(1);
            b.takes.push(sp::Take {
                n: 1, key: keys[&b.id].clone(), file, bytes: 5, duration: 3.0, text: b.text.clone(),
                spoken_text: Some(b.text.clone()), source: "synth".into(), voice: "F1".into(),
                engine: "supertonic:int8".into(), native_speed: 1.0, fit_stretch: 1.0,
                origin: Some(origin), ..Default::default()
            });
        }
        let blocks = &mut book.chapters[0].blocks;
        blocks[1].takes[0].origin = Some(sp::TakeOrigin::Partial);
        blocks[2].takes[0].file = "3.wav".into();
        blocks[4].takes[0].origin = None;
        if let Some(sp::TakeOrigin::Rendered { model, .. }) = &mut blocks[5].takes[0].origin {
            *model = "supertonic:q8_0".into();
        }
        if let Some(sp::TakeOrigin::Rendered { rates, .. }) = &mut blocks[6].takes[0].origin {
            rates[0] = 1.5;
        }
        blocks[7].takes[0].flawed.push("silence".into());
        blocks[8].takes[0].file = "missing.wav".into();
        blocks[9].takes[0].cut = Some([0.0, 1.0]);
        let rows = timeline_for(&p, &pid, &book).unwrap();
        assert_eq!(rows[0]["start"], 0.0);
        assert_eq!(rows[0]["end"], 3.0);
        assert_eq!(rows[0]["take_secs"], 3.0);
        assert!(rows[0].get("forecast").is_none());
        assert_eq!(rows[500]["forecast"]["source"], "voice");
        assert_eq!(rows[500]["forecast"]["samples"], 491);
        assert!((rows[500]["forecast"]["seconds"].as_f64().unwrap() - 3.0).abs() < 1e-8);
        for row in &rows[501..505] {
            assert_eq!(row["forecast"]["source"], "table");
        }
        assert_eq!(rows[999]["forecast"]["samples"], 491);
    }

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
