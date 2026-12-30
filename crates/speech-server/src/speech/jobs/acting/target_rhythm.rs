use super::*;
use crate::audio::media::acting_process::{self as codec, FlacError, TemporaryFlac};
use crate::performance::prosody_qc::{neighbors_at, QuietMasks, SourcePause};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub(in crate::speech) const VERSION: &str = "native_flac_neighbor_core_v2";
const UNVERIFIED: &str = "source_pause_unverified";

struct Native {
    pcm: Vec<f32>,
    audio: pt::AudioSlice,
}

impl Native {
    fn decode(file: &TemporaryFlac, guard: &dyn Fn() -> Result<(), String>) -> Result<Self, String> {
        let check = || guard().map_err(FlacError::Cancelled);
        let held = crate::voices::RenderInput::open(file.path())?;
        file.verify_encoded(check).map_err(|e| e.to_string())?;
        let (rate, channels, bits, count) = codec::streaminfo(file.path()).map_err(|e| e.to_string())?;
        if channels != 1 || bits != 24 || count == 0 || count > 24 * u64::from(rate) {
            return Err(UNVERIFIED.into());
        }
        // The ordinary QC WAV is PCM16. Preserve even sub-PCM16 samples around the splice.
        let work = std::sync::Arc::new(tempfile::tempdir().map_err(|e| e.to_string())?);
        let wav = work.path().join("native.wav");
        codec::decode_flac(file.path(), &wav, Instant::now() + Duration::from_secs(60), guard, work.clone())
            .map_err(|e| e.to_string())?;
        let decoded = crate::voices::RenderInput::open(&wav)?;
        let (pcm, actual) = crate::audio::wavio::read_mono_f32(&wav)?;
        decoded.verify(&wav)?;
        if rate != actual || pcm.len() as u64 != count { return Err(UNVERIFIED.into()); }
        let digest = codec::content_digest(file.path(), check).map_err(|e| e.to_string())?;
        file.verify_encoded(check).map_err(|e| e.to_string())?;
        held.verify(file.path())?;
        Ok(Self { pcm, audio: pt::AudioSlice {
            hash: digest.to_hex().to_string(), format: "flac_s24_mono".into(),
            sample_rate: rate, from: 0, to: count.try_into().map_err(|_| UNVERIFIED)?,
        } })
    }

    fn gap(&self, left: [u32; 2], right: [u32; 2]) -> Result<[u32; 2], String> {
        let core = QuietMasks::new(&self.audio, &self.pcm).and_then(|m| m.core(left, right))
            .map_err(|_| UNVERIFIED)?;
        if core[1] - core[0] < 2 * self.audio.sample_rate.div_ceil(100) {
            return Err(UNVERIFIED.into());
        }
        Ok(core)
    }

    fn measure(
        &self, attempt: &Attempt, block: &Block, take: &Take, source: &SourcePause,
        permitted: &BTreeSet<u32>, context: &pt::LineReviewContext,
    ) -> Result<[u32; 2], String> {
        let qc = take.qc.as_ref().ok_or(UNVERIFIED)?;
        let heard = crate::app::recognition::Heard {
            text: qc.heard.clone(),
            words: qc.timed.iter().map(|(word, start, end)| crate::voices::ref_pick::Word {
                word: word.clone(), start: *start, end: *end,
            }).collect(),
        };
        let (transcript, words) = line::observations(heard, &self.audio)?;
        let snapshot = &attempt.inputs.snapshot;
        let current = pt::LineReviewContext {
            audio: self.audio.clone(), sample_id: self.audio.hash.clone(), sample_rev: 1,
            transcript_rev: transcript.rev, transcript_digest: pt::digest(&transcript.text),
            ..context.clone()
        };
        let evidence = line::Target::review_audio(&snapshot.reading, &snapshot.language_plan,
            attempt.inputs.mapped(), &block.text, permitted, &current, &transcript, &words, &self.pcm, &[], None)?;
        let receipt = evidence.revalidate(&current).map_err(|_| UNVERIFIED)?;
        let pair = neighbors_at(&receipt.units, source.after)?;
        if [pair[0].source, pair[1].source] != source.neighbors { return Err(UNVERIFIED.into()); }
        self.gap(pair[0].frames, pair[1].frames)
    }

    fn extend(&self, core: [u32; 2], requested: u32) -> Result<(u32, u32, Vec<f32>), String> {
        let added = requested.saturating_sub(core[1] - core[0]);
        let at = core[0] + (core[1] - core[0]) / 2;
        if self.audio.to.checked_add(added).is_none_or(|n| n > 24 * self.audio.sample_rate) {
            return Err(UNVERIFIED.into());
        }
        let mut samples = self.pcm.clone();
        samples.splice(at as usize..at as usize, std::iter::repeat_n(0.0, added as usize));
        Ok((at, added, samples))
    }
}

pub(in crate::speech) struct Pending {
    attempt: Attempt,
    take: Take,
    file: TemporaryFlac,
    before: BTreeMap<String, f64>,
    after: BTreeMap<String, f64>,
    alignment: String,
}

pub(in crate::speech) fn render(
    inputs: Inputs, plan: pt::PerformancePlan, rows: Vec<Row>, source: SourcePause,
    permitted: BTreeSet<u32>, context: &pt::LineReviewContext,
    state: crate::AppState, headers: HeaderMap, access: Access,
) -> Result<Pending, String> {
    if !crate::jobs::current().is_some_and(|job| job.probe) || plan.route != pt::Route::TtsLine
        || !plan.commands.is_empty() || plan.conversion.is_some() || inputs.candidate.check == Some(false)
        || plan.constraints.iter().any(|v| matches!(v.as_str(), "locked:pause" | "locked:pauses" | "locked:rhythm" | "locked:pace"))
    {
        return Err("line_mismatch".into());
    }
    inputs.check_plan(&inputs.paths, &plan, &rows).map_err(|_| "request_conflict")?;
    let mut keys = compile::keys(&plan, &inputs.render_base, Some(&compile::Applied {
        artifacts: inputs.artifacts.iter().map(|(k,v)| (k.as_str(), v.as_str())).collect(),
        audio: BTreeMap::new(), seed: Some(inputs.seed),
        fit_multiplier: inputs.candidate.rate.filter(|r| *r != 1.0),
    })).map_err(|_| "line_mismatch")?;
    keys.target_key = hash(&(VERSION, &keys.target_key, &context.sample_id, context.sample_rev,
        &context.audio, &context.selected, &source))?;
    let recognition = crate::app::recognition::CheckModel::selected(&inputs.paths.repo_root, &inputs.paths.models_root)?;
    recognition.supports(&inputs.snapshot.language_plan.speech_lang.effective, true)?;
    let attempt = Attempt { inputs, plan, rows, keys, state, headers, access, recognition, session_line: None };
    let book = attempt.current()?;
    let block = book.blocks().find(|b| b.id == context.block_id).ok_or("request_conflict")?;
    let (samples, mut take) = attempt.render_line(&book, block)?;
    let mut file = attempt.checked_line(&book, block, &mut take, &samples, &[])?;
    let guard = || attempt.guard();
    let native = Native::decode(&file, &guard)?;
    let rate = native.audio.sample_rate;
    let natural = native.measure(&attempt, block, &take, &source, &permitted, context)?;
    let requested = source.frames(rate)?;
    let (at, added, samples) = native.extend(natural, requested)?;
    let mut final_core = natural;
    let mut result_hash = native.audio.hash.clone();
    if added > 0 {
        take.duration = samples.len() as f64 / rate as f64;
        (take.fit_lead, take.fit_over) = kept_fit(&book, block, take.duration);
        take.qc = None;
        file = attempt.checked_line(&book, block, &mut take, &samples, &[[at, at + added]])?;
        let result = Native::decode(&file, &guard)?;
        if result.audio.sample_rate != rate || result.pcm != samples { return Err(UNVERIFIED.into()); }
        final_core = result.measure(&attempt, block, &take, &source, &permitted, context)?;
        let tolerance = rate.div_ceil(100);
        if final_core[0] > at || final_core[1] < at + added
            || final_core[0].abs_diff(natural[0]) > tolerance
            || final_core[1].abs_diff(natural[1] + added) > tolerance
        {
            return Err(UNVERIFIED.into());
        }
        result_hash = result.audio.hash;
        take.key = hash(&(VERSION, &take.key, &attempt.keys.target_key, at, added, &result_hash))?;
    }
    let before = BTreeMap::from([
        ("source_rev".into(), context.sample_rev as f64),
        ("source_after".into(), source.after as f64), ("source_rate".into(), source.rate as f64),
        ("source_from".into(), source.core[0] as f64), ("source_to".into(), source.core[1] as f64),
        ("natural_from".into(), natural[0] as f64), ("natural_to".into(), natural[1] as f64),
    ]);
    let mut after = BTreeMap::from([
        ("target_after".into(), source.after as f64), ("sample_rate".into(), rate as f64),
        ("requested_frames".into(), requested as f64), ("added_frames".into(), added as f64),
        ("final_from".into(), final_core[0] as f64), ("final_to".into(), final_core[1] as f64),
    ]);
    if added > 0 { after.insert("insert_at".into(), at as f64); }
    let alignment = hash(&(VERSION, &attempt.keys.target_key, &native.audio.hash, &before, &after, &result_hash))?;
    attempt.current()?;
    Ok(Pending { attempt, take, file, before, after, alignment })
}

fn recipe(plan: &pt::PerformancePlan, take: &Take, entry: &pt::TakePerformance) -> Result<String, String> {
    hash(&(VERSION, plan, take.seed, &take.key, &entry.target_key, &entry.alignment_id,
        &entry.before, &entry.after, &take.file, &take.qc))
}

/// Only the half-open interval of added samples, never the natural part of the pause.
pub(in crate::speech) fn confirmed_insertion(
    plan: &pt::PerformancePlan, take: &Take, entry: &pt::TakePerformance, flac: blake3::Hash,
) -> Result<Option<[u32; 2]>, String> {
    if entry.evaluator_version != VERSION || !entry.reproducible { return Ok(None); }
    if plan.route != pt::Route::TtsLine || plan.id != entry.plan_id || plan.snapshot.block_id != entry.block_id
        || entry.take != take.n || entry.render_key != take.key || entry.alignment_id.is_none()
        || entry.qc != pt::Qc::Passed || !take.qc.as_ref().is_some_and(|qc| qc.ok() && !qc.timed.is_empty())
        || take.cut.is_some() || !take.file.ends_with(&format!("-{}.flac", flac.to_hex()))
        || recipe(plan, take, entry)? != entry.recipe_hash
    {
        return Err(UNVERIFIED.into());
    }
    let frame = |map: &BTreeMap<String, f64>, key: &str| {
        let value = *map.get(key).ok_or(UNVERIFIED)?;
        let count = value as u32;
        (value == f64::from(count)).then_some(count).ok_or(UNVERIFIED)
    };
    let natural = frame(&entry.before, "natural_to")?.checked_sub(frame(&entry.before, "natural_from")?)
        .ok_or(UNVERIFIED)?;
    let added = frame(&entry.after, "added_frames")?;
    if frame(&entry.after, "sample_rate")? != SR || natural == 0
        || frame(&entry.before, "source_after")? != frame(&entry.after, "target_after")?
        || frame(&entry.after, "requested_frames")?.saturating_sub(natural) != added
    {
        return Err(UNVERIFIED.into());
    }
    let from = frame(&entry.before, "natural_from")?;
    let final_from = frame(&entry.after, "final_from")?;
    let final_to = frame(&entry.after, "final_to")?;
    let expected_to = frame(&entry.before, "natural_to")?.checked_add(added).ok_or(UNVERIFIED)?;
    let frames = (take.duration * f64::from(SR)).round() as u32;
    if frames > 24 * SR || final_from >= final_to || final_to >= frames || expected_to >= frames
        || natural < 2 * SR.div_ceil(100) || final_from.abs_diff(from) > SR.div_ceil(100)
        || final_to.abs_diff(expected_to) > SR.div_ceil(100)
    {
        return Err(UNVERIFIED.into());
    }
    if added == 0 && !entry.after.contains_key("insert_at") { return Ok(None); }
    let at = frame(&entry.after, "insert_at")?;
    let end = at.checked_add(added).ok_or(UNVERIFIED)?;
    if added == 0 || at != from + natural / 2
        || at < frame(&entry.after, "final_from")? || end > frame(&entry.after, "final_to")?
    {
        return Err(UNVERIFIED.into());
    }
    Ok(Some([at, end]))
}

pub(in crate::speech) fn observation<'a>(
    book: &'a SpeechProject, block: &Block, take: &Take,
) -> Option<&'a pt::TakePerformance> {
    book.performance.as_ref()?.takes.as_ref()?.iter().find(|entry| {
        entry.block_id == block.id && entry.take == take.n && entry.evaluator_version == VERSION
    })
}

pub(in crate::speech) fn checked_file(
    book: &SpeechProject, block: &Block, take: &Take, file: &Path,
) -> Result<Option<[u32; 2]>, String> {
    let Some(entry) = observation(book, block, take) else { return Ok(None) };
    if take.cut.is_some() { return Ok(None); }
    let digest = codec::content_digest(file, || crate::jobs::check_cancelled().map_err(FlacError::Cancelled))
        .map_err(|e| e.to_string())?;
    let info = codec::streaminfo(file).map_err(|e| e.to_string())?;
    if info != (SR, 1, 24, (take.duration * f64::from(SR)).round() as u64)
        || !take.file.ends_with(&format!("-{}.flac", digest.to_hex())) || entry.render_key != take.key
    {
        return Err(UNVERIFIED.into());
    }
    let (_, plan) = book.acting_history(&block.id, take.n)?;
    confirmed_insertion(plan, take, entry, digest)
}

impl Pending {
    pub(in crate::speech) fn publish(self, book: &SpeechProject, disconnected: impl Fn() -> bool) -> Result<Value, String> {
        let Self { attempt, mut take, file, before, after, alignment } = self;
        let inputs = &attempt.inputs;
        let paths = &inputs.paths;
        let pid = &inputs.snapshot.project_id;
        let bid = &inputs.snapshot.block_id;
        let dir = takes_dir(paths, pid);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let parent = paths.workspace.join(pid).canonicalize().map_err(|e| e.to_string())?;
        if dir.canonicalize().map_err(|e| e.to_string())? != parent.join("takes") {
            return Err("invalid takes directory".into());
        }
        // The caller holds the project writer, live lease and job publication locks.
        let guard = || if disconnected() { Err(crate::jobs::CANCELLED.to_owned()) } else { Ok(()) };
        let (staged, digest) = attestation::stage(&file, &dir, &guard)?;
        inputs.verify_book(paths, book, &attempt.rows)?;
        attempt.recognition.verify(&paths.repo_root, &paths.models_root, true)?;
        take.bytes = staged.as_file().metadata().map_err(|e| e.to_string())?.len();
        take.file = format!("{}-{}.flac", sp::new_id(), digest.to_hex());
        let path = dir.join(&take.file);
        let number = take.n;
        let reply = json!({"take":number,"passed":true,"measurement":VERSION,"before":before,"after":after,
            "revision":inputs.snapshot.revision.checked_add(1).ok_or("request_conflict")?});
        let mut entry = pt::TakePerformance {
            block_id: bid.clone(), take: number, plan_id: attempt.plan.id.clone(),
            recipe_hash: String::new(),
            seed: Some(take.seed.to_string()), render_key: take.key.clone(), target_key: attempt.keys.target_key,
            alignment_id: Some(alignment), evaluator_version: VERSION.into(), before, after, fit: None,
            reasons: attempt.plan.losses.clone(), qc: pt::Qc::Passed, reproducible: true,
        };
        entry.recipe_hash = recipe(&attempt.plan, &take, &entry)?;
        let insertion = confirmed_insertion(&attempt.plan, &take, &entry, digest)?;
        if insertion.is_some() != entry.after.contains_key("insert_at") {
            return Err(UNVERIFIED.into());
        }
        let mut updated = book.clone();
        let block = updated.block_mut(bid).ok_or("request_conflict")?;
        if number != last_attempt(block, 1)? { return Err("request_conflict".into()); }
        block.takes.push(take);
        let doc = updated.performance.as_mut().ok_or("request_conflict")?;
        doc.plans.get_or_insert_with(Vec::new).push(attempt.plan);
        doc.takes.get_or_insert_with(Vec::new).push(entry);
        updated.validate_performance_pid(pid)?;
        attestation::commit(staged, &path, digest, &guard, || {
            crate::speech::storage::save_samples(&paths.workspace, pid, &updated, &[])
        })?;
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_pause_keeps_candidate_qc_and_only_final_recognition_supplies_timings() {
        let dir = tempfile::tempdir().unwrap();
        let paths = SpeechPaths {
            repo_root: dir.path().into(), workspace: dir.path().join("workspace"),
            voices_dir: dir.path().join("voices"), models_root: dir.path().join("models"),
        };
        let mut book = SpeechProject::default();
        book.settings.qc.heuristics = vec!["clipping".into(), "long_pause".into()];
        book.settings.qc.similarity = false;
        let block = Block { text: "дома дома".into(), ..Default::default() };
        let check = |pcm: &[f32], start: f64| {
            let take = Take {
                text: block.text.clone(), spoken_text: Some(block.text.clone()), spoken_lang: Some("ru".into()),
                duration: pcm.len() as f64 / SR as f64, ..Default::default()
            };
            qc_shared::check_candidate(&paths, &book, &block, &take, pcm, &|| Ok(()),
                |_, _| Ok(Some(crate::app::recognition::Heard {
                    text: block.text.clone(),
                    words: [(0.0, 0.4), (start, take.duration)].into_iter().map(|(start, end)| {
                        crate::voices::ref_pick::Word { word: "дома".into(), start, end }
                    }).collect(),
                })),
                |_, samples| Ok(vec![0.9; samples.len().div_ceil(crate::engines::vad::FRAME)]),
                |_, _| unreachable!(), |_, _| unreachable!(),
            ).unwrap()
        };
        let mut pcm: Vec<_> = (0..SR).map(|i| 0.25 * (std::f32::consts::TAU * i as f32 / 120.0).sin()).collect();
        pcm[9600..14400].fill(0.0);
        let (file, original) = check(&pcm, 0.6);
        assert!(original.ok() && original.lufs.is_some());
        let native = Native::decode(&file, &|| Ok(())).unwrap();
        let gap = native.gap([0, 9600], [14400, SR]).unwrap();
        let (_, added, unchanged) = native.extend(gap, 4800).unwrap();
        assert_eq!(added, 0);
        assert_eq!(check(&unchanged, 0.6).1, original);
        let (_, added, extended) = native.extend(gap, 7200).unwrap();
        assert_eq!(added, 2400);
        let (file, final_qc) = check(&extended, 0.7);
        assert!(final_qc.ok() && final_qc.lufs.is_some());
        assert_eq!(final_qc.timed, [("дома".to_owned(), 0.0, 0.4), ("дома".to_owned(), 0.7, 1.1)]);
        let result = Native::decode(&file, &|| Ok(())).unwrap();
        assert_eq!(result.gap([0, 9600], [16800, 26400]).unwrap(), [9600, 16800]);
        let digest = codec::content_digest(file.path(), || Ok(())).unwrap();
        let example: Value = serde_json::from_str(include_str!("../../../../../../contracts/performance-v1/example.json")).unwrap();
        let mut plan: pt::PerformancePlan = serde_json::from_value(example["plans"][0].clone()).unwrap();
        plan.route = pt::Route::TtsLine;
        let take = Take {
            n: 1, file: format!("test-{}.flac", digest.to_hex()), qc: Some(final_qc),
            key: pt::digest("render"), duration: 1.1, ..Default::default()
        };
        let mut entry = pt::TakePerformance {
            block_id: plan.snapshot.block_id.clone(), take: 1, plan_id: plan.id.clone(),
            recipe_hash: String::new(), seed: Some(take.seed.to_string()), render_key: take.key.clone(),
            target_key: pt::digest("target"), alignment_id: Some(pt::digest("alignment")),
            evaluator_version: VERSION.into(), fit: None, reasons: vec![], qc: pt::Qc::Passed, reproducible: true,
            before: BTreeMap::from([("source_after".into(), 4.0), ("natural_from".into(), 9600.0),
                ("natural_to".into(), 14400.0)]),
            after: BTreeMap::from([("target_after".into(), 4.0), ("sample_rate".into(), 24000.0),
                ("requested_frames".into(), 7200.0), ("added_frames".into(), 2400.0), ("insert_at".into(), 12000.0),
                ("final_from".into(), 9600.0), ("final_to".into(), 16800.0)]),
        };
        entry.recipe_hash = recipe(&plan, &take, &entry).unwrap();
        assert_eq!(confirmed_insertion(&plan, &take, &entry, digest).unwrap(), Some([12000, 14400]));
        assert!(confirmed_insertion(&plan, &take, &entry, blake3::hash(b"other")).is_err());
        entry.after.insert("insert_at".into(), 100.0);
        assert!(confirmed_insertion(&plan, &take, &entry, digest).is_err());
        entry.evaluator_version = "candidate-qc-v1".into();
        assert_eq!(confirmed_insertion(&plan, &take, &entry, digest).unwrap(), None);
    }

    #[test]
    fn final_clock_excludes_only_verified_frames_and_survives_transfer() {
        use crate::speech::{package, storage};
        use crate::app::recognition::Heard;
        use crate::voices::ref_pick::Word;
        let dir = tempfile::tempdir().unwrap();
        let paths = SpeechPaths {
            repo_root: dir.path().into(), workspace: dir.path().join("workspace"),
            voices_dir: dir.path().join("voices"), models_root: dir.path().join("models"),
        };
        let ws = &paths.workspace;
        let (mut book, wav, _) = storage::performance_tests::recording(ws, "book");
        book.settings.qc.heuristics = vec!["long_pause".into()];
        book.settings.qc.similarity = false;
        book.settings.tidy_pauses = true;
        book.settings.level_pieces = false;
        book.settings.room_tone = false;
        book.settings.loudness = "off".into();
        let block = &book.chapters[0].blocks[0];
        let judge = |second: u32, spans: &[[u32; 2]]| {
            let last = 52800 + second;
            let mut pcm = vec![0.0; (last + 9600) as usize];
            for start in [0, 43200, last] {
                for i in 0..9600 {
                    pcm[(start + i) as usize] = 0.25 * (std::f32::consts::TAU * i as f32 / 120.0).sin();
                }
            }
            let mut take = Take {
                n: 2, source: "managed".into(), text: block.text.clone(),
                spoken_text: Some(block.text.clone()), spoken_lang: Some("en".into()),
                duration: pcm.len() as f64 / f64::from(SR), key: pt::digest("target"), ..Default::default()
            };
            let heard = || Heard {
                text: block.text.clone(),
                words: block.text.split_whitespace().zip([0, 43200, last]).map(|(word, start)| Word {
                    word: word.into(), start: f64::from(start) / f64::from(SR),
                    end: f64::from(start + 9600) / f64::from(SR),
                }).collect(),
            };
            let (file, qc) = qc_shared::check_candidate_at(&paths, &book, block, &take, &pcm, spans, &|| Ok(()),
                |_, _| Ok(Some(heard())),
                |_, samples| Ok(vec![0.9; samples.len().div_ceil(crate::engines::vad::FRAME)]),
                |_, _| Ok(Some(heard())), |_, _| unreachable!(),
            ).unwrap();
            take.qc = Some(qc);
            (file, take)
        };
        let first = [12000, 40800];
        let second = [55200, 84000];
        let flagged = |take: &Take| take.qc.as_ref().unwrap().notes.iter().any(|n| n == "long_pause");
        assert!(flagged(&judge(33600, &[first]).1));
        assert!(flagged(&judge(33600, &[second]).1));
        assert!(!flagged(&judge(33600, &[first, second]).1));
        assert!(flagged(&judge(28800, &[first]).1));
        assert!(!flagged(&judge(28560, &[first]).1));
        let (file, mut take) = judge(4800, &[first]);
        let digest = codec::content_digest(file.path(), || Ok(())).unwrap();
        take.file = format!("target-{}.flac", digest.to_hex());
        let takes = takes_dir(&paths, "book");
        std::fs::create_dir_all(&takes).unwrap();
        crate::audio::wavio::write_mono_f32(&takes.join(&block.takes[0].file), &vec![0.125; SR as usize], SR).unwrap();
        take.bytes = std::fs::copy(file.path(), takes.join(&take.file)).unwrap();
        let check = take.qc.as_ref().unwrap();
        assert_eq!(check.inserted_inner_s, Some(1.2));
        assert_eq!(check.timed[1], ("line".into(), 1.8, 2.2));
        let doc = book.performance.as_mut().unwrap();
        let sample = &mut doc.samples.as_mut().unwrap()[0];
        sample.transcript.as_mut().unwrap().text = "private-source".into();
        let plan = &doc.plans.as_ref().unwrap()[0];
        let entry = &mut doc.takes.as_mut().unwrap()[0];
        entry.take = take.n;
        entry.evaluator_version = VERSION.into();
        entry.render_key = take.key.clone();
        entry.alignment_id = Some(pt::digest("verified"));
        entry.qc = pt::Qc::Passed;
        entry.before = BTreeMap::from([("source_after".into(), 4.0), ("natural_from".into(), 9600.0),
            ("natural_to".into(), 14400.0)]);
        entry.after = BTreeMap::from([("target_after".into(), 4.0), ("sample_rate".into(), 24000.0),
            ("requested_frames".into(), 33600.0), ("added_frames".into(), 28800.0), ("insert_at".into(), 12000.0),
            ("final_from".into(), 9600.0), ("final_to".into(), 43200.0)]);
        entry.recipe_hash = recipe(plan, &take, entry).unwrap();
        let block = &mut book.chapters[0].blocks[0];
        block.takes.push(take.clone());
        block.active = Some(take.n);
        block.pinned = Some(take.n);
        block.approved_take = Some(take.n);
        let sample = &book.performance.as_ref().unwrap().samples.as_ref().unwrap()[0];
        storage::with_writer(ws, "book", 1, |_| storage::save_samples(ws, "book", &book, &[(sample, &wav)])).unwrap();
        let mut pid = "book".to_owned();
        for _ in 0..2 {
            let result = export_with(&paths, &pid, &export::options(), &|_| {},
                &ExportCodec { decode: decode_export, ..export::PCM }).unwrap();
            let path = Path::new(result["path"].as_str().unwrap());
            let (audio, rate) = crate::audio::wavio::read_mono_f32(path).unwrap();
            assert_eq!((audio.len(), rate), (67200, SR));
            assert!(audio[9600..43200].iter().all(|x| *x == 0.0));
            assert!(audio[9599].abs() > 0.001 && audio[43201].abs() > 0.001);
            let loudness = crate::audio::loudness::integrated_lufs(&audio, rate).unwrap();
            assert!((loudness - check.lufs.unwrap()).abs() < 0.1);
            let srt = std::fs::read_to_string(path.with_extension("srt")).unwrap();
            let lrc = std::fs::read_to_string(path.with_extension("lrc")).unwrap();
            assert!(srt.contains("00:00:01,800 --> 00:00:02,200\nline"));
            assert!(lrc.contains("<00:01.80>line"));
            let (name, _) = package::pack(&paths, &pid, true).unwrap();
            let archive = std::fs::read(ws.join(&pid).join("exports").join(name)).unwrap();
            pid = package::unpack(&paths, &archive).unwrap().0;
            let reopened = crate::speech::load(ws, &pid).unwrap();
            assert!(!serde_json::to_string(&reopened).unwrap().contains("private-source"));
            let block = &reopened.chapters[0].blocks[0];
            assert_eq!(block.takes.len(), 2);
            assert!(observation(&reopened, block, &block.takes[0]).is_none());
            let selected = selected_take(block).unwrap();
            assert_eq!(selected.n, take.n);
            assert_eq!(selected.qc.as_ref().unwrap().timed, check.timed);
            let history = reopened.acting_history("b17", take.n).unwrap().0;
            assert!(!history.reproducible && history.before.is_empty());
            assert_eq!(history.after["added_frames"], 28800.0);
        }
    }

    #[test]
    fn native_flac_preserves_neighbors_and_adds_only_the_deficit() {
        let mut pcm = vec![0.125; 24000];
        pcm[120] += 1.0 / 8388608.0;
        pcm[4800..9600].fill(0.0);
        let roundtrip = |samples: &[f32]| {
            let file = codec::temporary_flac(samples, 24000, &|| Ok(())).unwrap();
            Native::decode(&file, &|| Ok(())).unwrap()
        };
        let native = roundtrip(&pcm);
        assert_eq!(native.pcm, pcm);
        let core = native.gap([0, 4560], [10080, 18000]).unwrap();
        assert_eq!(core, [4800, 9600]);
        let (_, added, unchanged) = native.extend(core, 4000).unwrap();
        assert_eq!(added, 0);
        assert_eq!(unchanged, pcm);
        let (at, added, extended) = native.extend(core, 7200).unwrap();
        assert_eq!((at, added), (7200, 2400));
        let final_audio = roundtrip(&extended);
        assert_eq!(final_audio.gap([0, 4560], [12480, 20400]).unwrap(), [4800, 12000]);
        assert_eq!(&final_audio.pcm[..7200], &pcm[..7200]);
        assert_eq!(&final_audio.pcm[9600..], &pcm[7200..]);
        assert!(final_audio.pcm[7200..9600].iter().all(|s| *s == 0.0));
        assert_ne!(native.audio.hash, final_audio.audio.hash);
        assert!(native.gap([0, 9599], [9600, 18000]).is_err());
        pcm[7200..7440].fill(0.1);
        assert!(roundtrip(&pcm).gap([0, 4560], [10080, 18000]).is_err());
    }
}
