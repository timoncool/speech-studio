
// QC can change while the recording it describes stays the same.
pub(super) fn same_recording(block: &Block, expected: &Take) -> bool {
    block.takes.iter().any(|take| {
        take.n == expected.n && take.file == expected.file && take.key == expected.key
            && take.source == expected.source && take.created == expected.created
            && take.bytes == expected.bytes && take.cut == expected.cut && take.text == expected.text
            && take.spoken_text == expected.spoken_text && take.spoken_lang == expected.spoken_lang
            && take.duration == expected.duration && take.flawed == expected.flawed && take.origin == expected.origin
    })
}

pub(super) fn same_selection(block: &Block, before: &Block) -> bool {
    block.id == before.id && block.text == before.text && block.own_ref == before.own_ref
        && block.seed_override == before.seed_override
        && block.active == before.active && block.pinned == before.pinned
        && block.review == before.review && block.approved_take == before.approved_take
        && block.approved_take_inferred == before.approved_take_inferred
        && [before.active, before.pinned, sp::approved_number(before)].into_iter().flatten().all(|n| {
            before.takes.iter().find(|t| t.n == n).is_some_and(|take| same_recording(block, take))
        })
}

pub(super) fn clear_review(block: &mut Block) {
    block.review.clear();
    block.approved_take = None;
    block.approved_take_inferred = false;
}

pub(super) fn restore_review(block: &mut Block, before: &Block) {
    block.review.clone_from(&before.review);
    block.approved_take = before.approved_take;
    block.approved_take_inferred = before.approved_take_inferred;
}

fn repair_plan(p: &SpeechPaths, project: &SpeechProject, b: &Block, old: &Take, qc: &crate::audio::qc::Check) -> Result<(crate::speech::take_fix::Plan, Vec<String>), String> {
    let entries = checked_dictionary(p, project)?;
    let lang = recorded_language(project, b, old);
    let engine = take_engine(project, b, old);
    let voice = (!old.voice.is_empty()).then_some(old.voice.as_str());
    let opts = prep_opts(p, project, &lang, engine, voice, &entries, false);
    let whole = take_transcript(p, project, b, old, &entries)?;
    // Each nonempty source sentence owns a slot even if the adapter removes every word.
    let projected: Vec<_> = stx::sentences(&old.text).into_iter()
        .map(str::trim)
        .filter(|sentence| !sentence.is_empty())
        .map(|sentence| prepared_words_for_check(sentence, &opts))
        .collect();
    let pauses = stx::written_pause(&old.text);
    let mut plan = crate::speech::take_fix::plan_projected(&old.text, &projected, &lang, qc, old.duration, pauses.max_s, pauses.trailing_s);
    if projection_mismatch_needs_whole(&projected, &whole, &plan.edits)
        || plan.edits.iter().any(|edit| matches!(edit, crate::speech::take_fix::Edit::Revoice { sentence, .. } if projected[*sentence].is_empty()))
    {
        plan.whole = true;
        plan.edits.clear();
    }
    Ok((plan, projected))
}

fn repair_synth(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, spoken: Option<&str>,
    higgs: Option<&tts_host::RenderSnapshot>,
) -> Result<(Vec<f32>, Value, Take), String> {
    let Some(selected) = higgs else {
        return synth_block_spoken(p, pid, project, b, n, spoken);
    };
    verify_higgs(higgs, project, b)?;
    let snapshot = JobSnapshot::Host(selected.clone());
    let result = synth_local(p, pid, project, b, n, &checked_dictionary(p, project)?, spoken, Some(&snapshot))?;
    selected.verify(project.engine_of(b), render_preset(project, b), &result.2.engine)?;
    Ok(result)
}

/// A failed take of block `id` mended (`take_fix`): the sentences gone wrong voiced again alone and put in their place,
/// a tail or a gap cut, or the block voiced again whole when nothing can be mended in place. The new take is checked by
/// recognition and becomes the active one when it does better than the old.
pub fn fix_take(p: &SpeechPaths, pid: &str, id: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let _references = take_origin::ReferenceJob::default();
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let mut source = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).cloned().ok_or_else(|| t!("speech-fix-no-take"))?;
    // A cut or a QC-only pass needs no model. Defer a capture error until we need speech.
    let plan_source = plan_higgs(p, &project, &b);
    let higgs = plan_source.as_ref().and_then(|plan| plan.as_ref().ok());
    if source.text != b.text || source.key != prepared_identity(p, &project, &b, higgs)?.into_selected() {
        return Err(t!("speech-fragment-stale"));
    }
    let context = RepairContext::capture(p, pid, &project, &b, &source)?;
    if !source.qc.as_ref().is_some_and(|c| c.text_checked) {
        check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![source.n])]), true, progress)?;
    }
    let project = crate::speech::load(&p.workspace, pid)?;
    let current = project.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let old = current.takes.iter().find(|t| t.n == source.n).cloned().ok_or_else(|| t!("speech-fix-no-take"))?;
    source.qc = old.qc.clone();
    if source != old || !same_selection(current, &b) || current.error != b.error
        || context != RepairContext::capture(p, pid, &project, current, &old)?
        || !fragment_on_same_take(current, prepared_identity(p, &project, current, higgs)?.selected(), &b.text, &old)
    {
        return Err(t!("speech-fragment-edited"));
    }
    let b = current;
    let qc = old.qc.clone().unwrap_or_default();
    if qc.ok() {
        mark_checked_for(p, pid, &[id.to_string()], &[], Some(&project))?;
        return Ok(json!({ "mode": "none", "take": old.n, "passed": true }));
    }
    let (plan, projected) = repair_plan(p, &project, b, &old, &qc)?;
    if plan.whole || plan.edits.is_empty() || plan.edits.iter().any(|e| matches!(e, crate::speech::take_fix::Edit::Revoice { .. })) {
        if let Some(Err(error)) = &plan_source {
            return Err(error.clone());
        }
    }
    let pauses = stx::written_pause(&old.text);
    let attempt = last_attempt(b, 1)?;
    let capture = crate::app::hub::device::Capture::begin(!crate::engines::is_cloud(project.engine_of(b)));
    let mut produced = BTreeMap::new();
    let (out, mut take) = if plan.whole || plan.edits.is_empty() {
        if speech_selection(p, &project, &[id.to_string()])?.render.is_empty() {
            return Err(t!("speech-block-silent"));
        }
        let (samples, _, take) = repair_synth(p, pid, &project, b, attempt, None, higgs)?;
        produced.insert(0, (take.duration, take.synth_secs));
        (samples, take)
    } else {
        let mut pieces = std::collections::BTreeMap::new();
        for e in &plan.edits {
            if let crate::speech::take_fix::Edit::Revoice { sentence, .. } = e {
                progress(json!({ "type": "progress", "stage": "speech_fix", "msg": t!("speech-fix-sentence", n = (*sentence + 1) as i64), "pct": 20 }));
                let mut one = b.clone();
                one.text = plan.sentences[*sentence].clone();
                one.lang = recorded_language(&project, b, &old);
                let (samples, _, voiced) = repair_synth(p, pid, &project, &one, old.n, None, higgs)?;
                if voiced.spoken_text.as_ref() != Some(&projected[*sentence]) {
                    return Err(t!("speech-fragment-context"));
                }
                let (mut piece, _) = crate::audio::trim::trim_edges(&samples, SR);
                // the written pause after the last words belongs to the take's text: replacing the last sentence through
                // the end of the take must keep it, or the recheck subtracts silence the spliced audio no longer carries
                if *sentence + 1 == plan.sentences.len() && pauses.trailing_s > 0.0 {
                    piece.extend(std::iter::repeat_n(0.0, (SR as f64 * pauses.trailing_s) as usize));
                }
                produced.insert(*sentence, (voiced.duration, voiced.synth_secs));
                pieces.insert(*sentence, piece);
            }
        }
        let tmp = tempfile::Builder::new().prefix("fix-").tempdir().map_err(|e| e.to_string())?;
        let wav = tmp.path().join("take.wav");
        crate::audio::media::extract_audio(&takes_dir(p, pid).join(&old.file), &wav, SR, 1)?;
        let (x, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
        let out = crate::speech::take_fix::splice(&x, sr, &plan.edits, &pieces);
        // the patch's sound carries the predecessor's inserted silence less what its cuts took away
        let mut take = old.clone();
        take.origin = Some(sp::TakeOrigin::Partial);
        take.duration = out.len() as f64 / sr as f64;
        take.qc = None;
        take.cut = None;
        take.inserted_silence = Some(surviving_inserted(&old, pauses, &plan.edits));
        take.tidy = None;
        take.tidy_pauses = None;
        (out, take)
    };
    let measured = capture.finish();
    take.comparison = sp::voted_comparison(&project, b).cloned();
    let pending = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
        let current = fresh.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        let key = prepared_identity(p, fresh, current, higgs)?.into_selected();
        if !fragment_on_same_take(current, &key, &b.text, &old) || !same_selection(current, b)
            || last_attempt(current, 1)? != attempt
            || current.error != b.error || context != RepairContext::capture(p, pid, fresh, current, &old)? {
            return Err(t!("speech-fragment-edited"));
        }
        // QC resolves the key through the selected take, including compatible v1 recordings.
        let key = if current.pinned.is_some() || sp::active_approved(current) {
            key
        } else {
            KeyBatch::prepared(p, fresh, higgs)?.key_with_active(current, None, None).0
        };
        verify_higgs(higgs, fresh, current)?;
        let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        let file = format!("{id}-{}.flac", sp::new_id());
        let path = takes_dir(p, pid).join(&file);
        write_flac(&out, &path)?;
        take.n = attempt;
        take.file = file;
        take.bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        take.key = key;
        take.source = "patch".into();
        take.created = sp::now();
        let audio = take_audio(&path)?;
        block.takes.push(take);
        Ok((block.clone(), audio))
    })?;
    let (pending, audio) = pending;
    let (n, kept, passed) = check_repair(p, pid, b, &old, &pending, &context, &audio, higgs, progress)?;
    if let Some(measured) = measured.filter(|_| passed && kept == Some(n)) {
        let (media, seconds) = produced.values().fold((0.0, 0.0), |(m, s), (duration, work)| (m + duration, s + work));
        measured.accept(media, seconds);
    }
    let mode = if plan.whole || plan.edits.is_empty() { "whole" } else { "patch" };
    let sentences: Vec<usize> = plan.edits.iter().filter_map(|e| if let crate::speech::take_fix::Edit::Revoice { sentence, .. } = e { Some(sentence + 1) } else { None }).collect();
    let cuts = plan.edits.iter().filter(|e| matches!(e, crate::speech::take_fix::Edit::Cut { .. })).count();
    Ok(json!({ "mode": mode, "take": n, "active": kept, "passed": passed, "sentences": sentences, "cuts": cuts }))
}

/// The block state the window measured the phrase range on: the chars name the selected words only while the block's
/// text and active take are still these. An agent that reads the block it passes the range for sends `None`.
#[derive(Clone)]
pub struct FragmentSource {
    pub text: String,
    /// The active take when the range was selected; `None` when the block had none.
    pub take: Option<u32>,
    pub(super) timing: Option<std::sync::Arc<OwnTiming>>,
}

pub(super) struct OwnTiming {
    pid: String,
    revision: u64,
    before: Block,
    original: Take,
    reference: CheckSource,
    recording: CheckSource,
    fragment: Option<CheckSource>,
    voice: Option<String>,
    render: RenderChoice,
    asr: crate::app::recognition::CheckModel,
    max_stretch: f64,
}

impl CheckSource {
    fn decode_private<T>(&self, decode: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
        let path = &self.audio.path;
        let work = tempfile::Builder::new().prefix(".fragment-")
            .tempdir_in(path.parent().ok_or_else(|| t!("speech-fragment-stale"))?).map_err(|e| e.to_string())?;
        let copy = work.path().join(path.file_name().ok_or_else(|| t!("speech-fragment-stale"))?);
        crate::voices::RenderInput::copy_audio(path, &copy)?;
        let guard = crate::voices::RenderInput::checked_audio(&copy, &self.digest)?;
        let result = decode(&copy).map_err(|error| source_diagnostic(error, &copy, path))?;
        guard.verify(&copy)?;
        if CheckSource::digest(path)? != self.digest {
            return Err(t!("speech-fragment-edited"));
        }
        Ok(result)
    }
}

// The recognition decoder produces a 16-bit WAV. A previous insertion in a
// 24-bit FLAC must survive another edit at its native precision and rate.
fn decode_timed(path: &Path) -> Result<Vec<f32>, String> {
    use crate::audio::wavio;
    let (samples, sr) = match wavio::take_audio(path)? {
        wavio::TakeAudio::Wav(1) => wavio::read_mono_f32(path)?,
        wavio::TakeAudio::Flac(1) => {
            let work = tempfile::tempdir().map_err(|e| e.to_string())?;
            decode_export(path, work.path(), None)?
        }
        _ => return Err(t!("speech-fragment-stale")),
    };
    if sr != SR || samples.is_empty() || samples.iter().any(|s| !s.is_finite()) {
        return Err(t!("speech-fragment-stale"));
    }
    Ok(samples)
}

impl FragmentSource {
    pub(super) fn timed(
        p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, text: &str, n: u32,
        file: &str, ref_file: &str, key: &str, cut: Option<[f64; 2]>,
    ) -> Result<Self, String> {
        use crate::audio::wavio;
        let stale = || t!("speech-fragment-stale");
        let active = b.takes.iter().find(|t| t.n == n).ok_or_else(stale)?;
        let reference = b.own_ref.as_ref().ok_or_else(stale)?;
        if !sp::is_pid(pid) || !sp::is_pid(&b.id) || b.active != Some(n) || b.text != text || active.text != text
            || active.file != file || reference.file != ref_file || active.key != key || active.cut != cut
            || [text, file, ref_file, key].iter().any(|s| s.trim().is_empty())
            || active.pending_recording.is_some() || active.text_inferred
            || !matches!(active.source.as_str(), "own" | "own-fragment")
            || key.starts_with('!') || sp::says_nothing(&reference.text)
        {
            return Err(stale());
        }
        let engine = project.engine_of(b);
        OwnTiming::check_voice(project, b)?;
        let original_key = key_for_text(p, project, b, &reference.text);
        let original = b.takes.iter().find(|t| {
            t.source == "own" && (active.source != "own" || t.n == n)
                && t.pending_recording.is_none() && !t.text_inferred && t.text == reference.text
                && t.engine == engine && t.direction == b.direction && t.key == original_key
        }).ok_or_else(stale)?;
        if engine == crate::engines::models::DRAMA_TTS && !reference.whole
            && original.duration > reference_limit_for(p, engine) + 0.5
        {
            return Err(t!("render-drama-no-ref-text"));
        }
        if active.source == "own-fragment" && (active.voice != format!("ref:{}", reference.file)
            || active.engine.split(':').next() != Some(engine) || active.direction != b.direction
            || active.file == original.file || active.origin != Some(sp::TakeOrigin::Partial)
            || active.spoken_text.as_deref().is_none_or(sp::says_nothing)) {
            return Err(stale());
        }
        let revision = crate::app::project_revision_at(&p.workspace.join(pid))?;
        let path = recording_path(&p.workspace.join(pid).join("refs"), &reference.file)?;
        let wav = CheckSource::capture(take_audio(&path)?)?;
        if reference.file != format!("{}.wav", wav.digest) || wavio::take_audio(&path)? != wavio::TakeAudio::Wav(1) {
            return Err(stale());
        }
        let capture = |take: &Take| {
            let path = recording_path(&takes_dir(p, pid), &take.file)?;
            CheckSource::for_take(take, take_audio(&path)?).map_err(CheckFailure::message)
        };
        let timing = OwnTiming {
            pid: pid.into(), revision, before: b.clone(), original: original.clone(),
            reference: wav, recording: capture(original)?, fragment: (original.n != n).then(|| capture(active)).transpose()?,
            voice: project.voice_of(b),
            render: RenderChoice::read(p, engine, RenderChoice::base_talker(project, b))?,
            asr: crate::app::recognition::CheckModel::selected(&p.repo_root, &p.models_root)?,
            max_stretch: project.settings.max_stretch,
        };
        timing.asr.supports(&recorded_language(project, b, active), true)?;
        timing.verify(p, pid, project, b, active)?;
        // Only the WAV remains content-addressed after import QC clears pending_recording.
        // Bind the FLAC to that WAV once, then check the captured bytes across queue and QC.
        let (reference, rate) = timing.reference.decode_private(wavio::read_mono_f32)?;
        if rate != SR || !reference.iter().any(|s| *s != 0.0) || reference.iter().any(|s| !s.is_finite())
            || reference.len() != (original.duration * SR as f64).round() as usize
            || reference.len() != (active.duration * SR as f64).round() as usize
        {
            return Err(stale());
        }
        if timing.recording.decode_private(decode_timed)? != reference {
            return Err(stale());
        }
        if let Some(fragment) = &timing.fragment {
            if !active.file.ends_with(&format!("-{}.flac", fragment.digest))
                || fragment.decode_private(decode_timed)?.len() != reference.len()
            {
                return Err(stale());
            }
        }
        timing.verify_current(p, pid, &b.id, active)?;
        Ok(Self { text: text.into(), take: Some(n), timing: Some(std::sync::Arc::new(timing)) })
    }
}

impl OwnTiming {
    fn inputs(&self) -> impl Iterator<Item = &CheckSource> {
        [&self.reference, &self.recording].into_iter().chain(self.fragment.as_ref())
    }

    fn check_voice(project: &SpeechProject, b: &Block) -> Result<(), String> {
        let engine = project.engine_of(b);
        if crate::engines::is_cloud(engine) || crate::engines::get(engine).is_none_or(|m| m.clone == "none") {
            return Err(format!("keep_timing requires local voice cloning; selected engine: {engine}"));
        }
        if let Some(preset) = render_preset(project, b) {
            return Err(format!("keep_timing requires the recording as reference, not the {engine} preset {preset}"));
        }
        if sp::comparison_replaces_reference(project, b) || b.own_ref.as_ref().is_none_or(|r| r.file.trim().is_empty()) {
            return Err(t!("voice-source-changed"));
        }
        if project.voice_of(b).is_none() {
            if engine == crate::engines::models::DRAMA_TTS {
                return Err(t!("drama-needs-voice"));
            }
            if engine == crate::engines::qwen_tts::ENGINE_STRESS {
                return Err(t!("render-qwen-stress-needs-voice"));
            }
        }
        Ok(())
    }

    fn verify(&self, p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, expected: &Take) -> Result<(), String> {
        let edited = || t!("speech-fragment-edited");
        let before = &self.before;
        let active = b.takes.iter().find(|t| Some(t.n) == b.active).ok_or_else(edited)?;
        Self::check_voice(project, b)?;
        if pid != self.pid || !same_selection(b, before) || b.speaker != before.speaker
            || b.start != before.start || b.end != before.end || b.error != before.error
            || project.settings.max_stretch != self.max_stretch || project.voice_of(b) != self.voice
            || project.engine_of(b) != self.render.engine || active != expected
            || (active.n != self.original.n && !b.takes.contains(&self.original))
            || key_for_text(p, project, b, &self.original.text) != self.original.key
            || (active.n != self.original.n && key_for_text(p, project, b, &b.text) != active.key)
            || block_key(p, project, b)? != active.key
            || RenderChoice::read(p, &self.render.engine, RenderChoice::base_talker(project, b))? != self.render
        {
            return Err(edited());
        }
        for file in self.inputs() {
            if take_audio(&file.audio.path)? != file.audio {
                return Err(edited());
            }
        }
        crate::jobs::check_cancelled()
    }

    // Hashing and ASR selection run outside the project writer.
    fn verify_inputs(&self, p: &SpeechPaths) -> Result<(), String> {
        self.asr.verify(&p.repo_root, &p.models_root, false)?;
        for file in self.inputs() {
            if CheckSource::digest(&file.audio.path)? != file.digest {
                return Err(t!("speech-fragment-edited"));
            }
        }
        Ok(())
    }

    fn verify_current(&self, p: &SpeechPaths, pid: &str, id: &str, old: &Take) -> Result<(), String> {
        self.verify_inputs(p)?;
        let project = crate::speech::load(&p.workspace, pid)?;
        let b = project.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-fragment-edited"))?;
        self.verify(p, pid, &project, b, old)
    }
}

/// The voice a block's text is prepared for: a cloud engine's resolved provider voice (the one `synth_block_cloud` passes
/// to the preparation), not the library or cast name the block keeps.
pub(super) fn effective_voice(p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<Option<String>, String> {
    let engine = project.engine_of(b);
    if crate::engines::is_cloud(engine) {
        Ok(CloudVoice::resolve(p, project, engine)?.voice)
    } else {
        Ok(project.voice_of(b))
    }
}

/// The markup state in force after the char `at`: the tempo and the delivery (Drama scopes, Higgs sentence tags) of the
/// words that follow. A replacement must leave it as it found it, or the audio kept after the range would sound other than
/// its text asks.
fn outgoing(text: &str, at: usize) -> (f64, String, Vec<String>) {
    (crate::text::markup::rate_at(text, at), crate::text::adapter::in_scopes("x", text, at), crate::text::adapter::sentence_tags_at(text, at))
}

/// Whether the replacement leaves the delivery of the words after the range as it found it: the state is compared at the
/// first retained spoken word, so a control the suffix itself sets before that word bounds a local change. With no word
/// after the range there is nothing whose sound the state could change.
fn outgoing_kept(text: &str, from: usize, to: usize, new_text: &str, phrase: &str) -> bool {
    let suffix: String = text.chars().skip(to).collect();
    let Some(rel) = crate::text::markup::visible_chars(&suffix).into_iter()
        .find_map(|(c, at)| c.is_alphanumeric().then_some(at)) else { return true };
    let after_new = from + phrase.chars().count();
    outgoing(text, to + rel) == outgoing(new_text, after_new + rel)
}

/// What a fragment takes from the block's preparation: the phrase to voice as the corrected block reads it, the prepared
/// words of the original block (what the check compared the take with, each with the source chars it stands for), and
/// where the phrase begins in the prepared original, whose delivery it inherits.
#[derive(Debug)]
struct PreparedFragment {
    spoken: String,
    recorded: String,
    range: (usize, usize),
    words: Vec<crate::speech::take_fix::PreparedWord>,
    original: String,
    at: usize,
}

fn prepared_in_context(p: &SpeechPaths, project: &SpeechProject, b: &Block, old: &Take, from: usize, to: usize, new_text: &str) -> Result<PreparedFragment, String> {
    let entries = checked_dictionary(p, project)?;
    let voice = effective_voice(p, project, b)?;
    let prepare = |text: &str| {
        let stress = sp::stress_applies(project, b, text);
        preparation::prepare(text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), voice.as_deref(), &entries, stress))
            .map(|d| d.text)
            .map_err(|e| t!("stress-failed", detail = e))
    };
    let before: String = b.text.chars().take(from).collect();
    let after: String = b.text.chars().skip(to).collect();
    let full = prepare(new_text)?;
    let head = prepare(&before)?;
    let tail = prepare(&after)?;
    // the splice keeps the take's audio outside the range: if the block's own preparation of that part changed, the
    // retained sound no longer says what the corrected text asks
    let old_full = if new_text == b.text { full.clone() } else { prepare(&b.text)? };
    if !old_full.starts_with(&head) || !old_full.ends_with(&tail) || old_full.len() < head.len() + tail.len() {
        return Err(t!("speech-fragment-context"));
    }
    if !full.starts_with(&head) || !full.ends_with(&tail) || full.len() < head.len() + tail.len() {
        return Err(t!("speech-fragment-context"));
    }
    // the retained words after the range must keep the delivery the prepared block gives them: a rule may bring a control
    // only the prepared text has
    if let Some(rel) = crate::text::markup::visible_chars(&tail).into_iter()
        .find_map(|(c, at)| c.is_alphanumeric().then_some(at)) {
        let tail_chars = tail.chars().count();
        let old_at = old_full.chars().count() - tail_chars + rel;
        let new_at = full.chars().count() - tail_chars + rel;
        if outgoing(&old_full, old_at) != outgoing(&full, new_at) {
            return Err(t!("speech-fragment-context"));
        }
    }
    // the prepared projection of the block: the words the check compares the take with, each keeping the source chars it
    // stands for, so an expansion stays with the word it expands
    let lang = recorded_language(project, b, old);
    let projected = projected_words(&old_full, &lang, take_engine(project, b, old));
    use crate::speech::take_fix::prepared_words;
    let recorded = take_transcript(p, project, b, old, &entries)?;
    let words = prepared_words(&recorded, &old.text);
    let positions = prepared_words(&recorded, &recorded);
    let expected = prepared_words(&projected, &old.text);
    if words.len() != positions.len() || words.len() != expected.len()
        || words.iter().zip(&expected).any(|(a, b)| (a.start, a.end) != (b.start, b.end))
    {
        return Err(t!("speech-fragment-context"));
    }
    let mut selected = words.iter().enumerate().filter(|(_, w)| w.end > from && w.start < to);
    let (first, _) = selected.next().ok_or_else(|| t!("speech-fragment-no-words"))?;
    let last = selected.next_back().map_or(first, |(i, _)| i);
    if words[first].start < from || words[last].end > to {
        return Err(t!("speech-fragment-context"));
    }
    if old.spoken_text.is_none() {
        let qc = old.qc.as_ref().ok_or_else(|| t!("speech-fragment-no-words"))?;
        let heard = qc.timed.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join(" ");
        if prepared_words(&heard, &heard).iter().map(|w| &w.word).ne(words.iter().map(|w| &w.word)) {
            return Err(t!("speech-fragment-context"));
        }
    }
    let range = (positions[first].start, positions[last].end);
    let spoken = full[head.len()..full.len() - tail.len()].trim().to_string();
    if projected_words(&spoken, &lang, project.engine_of(b)).trim().is_empty() {
        return Err(t!("speech-fragment-empty"));
    }
    Ok(PreparedFragment { spoken, recorded, range, words, original: old_full, at: head.chars().count() })
}

#[derive(PartialEq)]
struct RepairContext {
    audio: TakeAudio,
    voice: Option<String>,
    engine: String,
    dictionary: Value,
    cue: Option<(Option<f64>, Option<f64>, Option<f64>, Option<f64>, f64, bool)>,
    hidden: bool,
    qc: sp::QcSettings,
}

impl RepairContext {
    fn capture(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, old: &Take) -> Result<Self, String> {
        let audio = take_audio(&takes_dir(p, pid).join(&old.file))?;
        if audio.len == 0 || (old.bytes != 0 && old.bytes != audio.len) {
            return Err(t!("speech-fragment-stale"));
        }
        let settings = &project.settings;
        let cue = settings.timeline.then(|| {
            let timed: Vec<_> = project.blocks().filter(|x| !x.hidden && x.start.is_some()).collect();
            let at = timed.iter().position(|x| x.id == b.id);
            let previous = at.and_then(|i| i.checked_sub(1)).and_then(|i| timed[i].end);
            let next = at.and_then(|i| timed.get(i + 1)).and_then(|x| x.start);
            (b.start, b.end, previous, next, settings.max_stretch, settings.lead_into_silence)
        });
        Ok(Self {
            audio, cue, hidden: b.hidden, qc: settings.qc.clone(),
            voice: effective_voice(p, project, b)?, engine: project.engine_of(b).into(),
            dictionary: serde_json::to_value(checked_dictionary(p, project)?).map_err(|e| e.to_string())?,
        })
    }
}

/// Re-voices only the words of the char range `from..to` (Unicode scalar indices into the block's text) of block `id`:
/// `phrase` replaces those words of the text and is voiced in the block's voice and direction, then put in place of the
/// words it replaced in the active take, by the word times recognition heard. A range that cuts a word takes the whole
/// word. A take without those times is checked first; a take voiced for another text is refused; a better take becomes
/// the active one, otherwise the take in place keeps its text as well. A text or take changed meanwhile (another window,
/// an agent) is refused whole instead of overwritten.
pub fn revoice_range(p: &SpeechPaths, pid: &str, id: &str, from: usize, to: usize, phrase: &str, source: Option<&FragmentSource>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let decode = if source.is_some_and(|s| s.timing.is_some()) { decode_timed } else { decode_for_check };
    revoice_with(p, pid, id, from, to, phrase, source, progress,
        |project, b, n, higgs| repair_synth(p, pid, project, b, n, Some(&b.text), higgs),
        decode, write_flac,
        |n| check_takes(p, pid, &BTreeMap::from([(id.into(), vec![n])]), true, progress))
}

impl KeyBatch<'_> {
    fn fragment_key(&mut self, probe: &Block, comparison: Option<&mut sp::Comparison>) -> Result<String, String> {
        let key = if probe.pinned.is_none() {
            self.key_with_active(probe, None, None).0
        } else {
            self.key(probe, None)
        };
        if let Some(choice) = comparison {
            choice.corrected_inputs(self.comparison_voice(probe)?)?;
        }
        Ok(key)
    }
}

fn revoice_with(
    p: &SpeechPaths, pid: &str, id: &str, from: usize, to: usize, phrase: &str,
    source: Option<&FragmentSource>, progress: &dyn Fn(Value),
    synth: impl FnOnce(&SpeechProject, &Block, u32, Option<&tts_host::RenderSnapshot>) -> Result<(Vec<f32>, Value, Take), String>,
    decode: impl FnOnce(&Path) -> Result<Vec<f32>, String>,
    write: impl FnOnce(&[f32], &Path) -> Result<(), String>,
    mut check: impl FnMut(u32) -> Result<Vec<String>, String>,
) -> Result<Value, String> {
    let (project, initial_revision) = crate::speech::storage::recording_snapshot(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    // the job may have waited in the queue: a text or take changed since its window measured the range moves the chars
    if source.is_some_and(|s| s.text != b.text || s.take != b.active) {
        return Err(t!("speech-fragment-edited"));
    }
    if from >= to || to > b.text.chars().count() {
        return Err(t!("speech-fragment-bad-range"));
    }
    if phrase.trim().is_empty() {
        return Err(t!("speech-fragment-empty"));
    }
    let timing = source.and_then(|s| s.timing.as_deref());
    if let Some(timing) = timing {
        if timing.revision != initial_revision {
            return Err(t!("speech-fragment-edited"));
        }
        let selected = timing.before.takes.iter().find(|t| Some(t.n) == timing.before.active)
            .ok_or_else(|| t!("speech-fragment-edited"))?;
        timing.verify(p, pid, &project, &b, selected)?;
        timing.verify_inputs(p)?;
    }
    // the take's audio goes word by word: a phrase that cuts through a word replaces the whole word
    let (from, to, phrase) = crate::speech::take_fix::whole_selection(&b.text, from, to, phrase);
    // the chars the offsets were measured on and the take they are put into: both must still be these at the commit
    let origin_text = b.text.clone();
    let mut source_take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).cloned().ok_or_else(|| t!("speech-fragment-no-take"))?;
    let selected = plan_higgs(p, &project, &b).transpose()?;
    let higgs = selected.as_ref();
    if source_take.text != b.text || source_take.key != prepared_identity(p, &project, &b, higgs)?.into_selected() {
        return Err(t!("speech-fragment-stale"));
    }
    let context = RepairContext::capture(p, pid, &project, &b, &source_take)?;
    let source_audio = CheckSource::capture(context.audio.clone())?;
    let needs_times = !source_take.qc.as_ref().is_some_and(|c| c.text_checked && !c.timed.is_empty());
    if needs_times {
        progress(json!({ "type": "progress", "stage": "speech_fragment", "msg": t!("speech-fragment-checking"), "pct": 10 }));
        if let Some(timing) = timing {
            timing.verify_current(p, pid, id, &source_take)?;
        }
        check(source_take.n)?;
    }
    let initial = b;
    let (project, revision) = crate::speech::storage::recording_snapshot(&p.workspace, pid)?;
    if initial_revision.checked_add(u64::from(needs_times)) != Some(revision) {
        return Err(t!("speech-fragment-edited"));
    }
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let old = b.takes.iter().find(|t| t.n == source_take.n).cloned().ok_or_else(|| t!("speech-fragment-no-take"))?;
    if needs_times || timing.is_none() {
        source_take.qc = old.qc.clone();
    }
    if let Some(timing) = timing {
        timing.verify(p, pid, &project, &b, &source_take)?;
        timing.verify_inputs(p)?;
    }
    // the re-check may have taken a moment: a text or take changed meanwhile would move the chars the phrase replaces
    if !same_selection(&b, &initial) || b.error != initial.error
        || context != RepairContext::capture(p, pid, &project, &b, &old)?
        || !fragment_on_same_take(&b, prepared_identity(p, &project, &b, higgs)?.selected(), &origin_text, &source_take) {
        return Err(t!("speech-fragment-edited"));
    }
    let qc = old.qc.as_ref().filter(|c| c.text_checked).ok_or_else(|| t!("speech-fragment-no-words"))?;
    let new_text = crate::speech::take_fix::replace_chars(&b.text, from, to, &phrase).ok_or_else(|| t!("speech-fragment-bad-range"))?;
    // what the block's own preparation makes of these words: the prepared original is what the check compared the take
    // with, and the delivery in force there is what the phrase inherits
    let prepared = prepared_in_context(p, &project, &b, &old, from, to, &new_text)?;
    let (a, z) = match crate::speech::take_fix::span(&b.text, &prepared.words, qc, old.duration, from, to) {
        crate::speech::take_fix::Span::Time(a, z) => (a, z),
        crate::speech::take_fix::Span::NoWords => return Err(t!("speech-fragment-no-words")),
        crate::speech::take_fix::Span::Shared => return Err(t!("speech-fragment-shared-word")),
    };
    // a selection of the whole take leaves none of its audio: the old guard flaws describe sound that is gone
    let [start, end] = old.cut.unwrap_or([0.0, old.duration]);
    let (a, z) = (a.max(start), z.min(end));
    if a >= z || qc.timed.iter().any(|(_, left, right)| *left < start || *right > end) {
        return Err(t!("speech-fragment-no-words"));
    }
    // A sample boundary expressed as seconds can round just below the
    // original frame, especially after adding the recognition margin.
    let window = sample_at(a, SR)..sample_at(z, SR);
    let (a, z) = if timing.is_some() {
        if window.len() < SR as usize / 20 {
            return Err(t!("speech-fragment-no-words"));
        }
        (window.start as f64 / SR as f64, window.end as f64 / SR as f64)
    } else {
        (a, z)
    };
    let replaced_all = a == 0.0 && z == old.duration;
    if replaced_all && prepared.words.iter().any(|w| w.end <= from || w.start >= to) {
        return Err(t!("speech-fragment-context"));
    }
    progress(json!({ "type": "progress", "stage": "speech_fragment", "msg": t!("speech-fragment-voicing"), "pct": 35 }));
    let mut one = b.clone();
    one.start = None;
    one.end = None;
    one.lang = recorded_language(&project, &b, &old);
    // the fragment must sound as the block reads it: the tempo in force at its place and the delivery scopes
    // (`<whisper>…</whisper>`) around the words is the same: the phrase alone would lose the delivery the block asks for
    let rate = crate::text::markup::rate_at(&prepared.original, prepared.at);
    let engine = project.engine_of(&b);
    let drama = engine == crate::engines::models::DRAMA_TTS;
    let higgs_tags = if engine == "higgs" { crate::text::adapter::sentence_tags_at(&prepared.original, prepared.at) } else { Vec::new() };
    let scene = |text: &str| {
        if drama {
            crate::text::adapter::in_scopes(text, &prepared.original, prepared.at)
        } else if higgs_tags.is_empty() {
            text.to_string()
        } else {
            format!("{}{text}", higgs_tags.concat())
        }
    };
    let spoken = scene(prepared.spoken.trim());
    one.text = if (rate - 1.0).abs() > 1e-3 { format!("[rate:{rate}]{spoken}") } else { spoken };
    // the replacement must leave the markup in force after it as it found it, where words follow it: a rate or delivery
    // tag it brings would make the retained suffix sound other than its text asks
    if !outgoing_kept(&b.text, from, to, &new_text, &phrase) {
        return Err(t!("speech-fragment-context"));
    }
    let voiced_text = one.text.clone();
    // a pause the phrase asks for at its edge is no padding of the model: it must survive the edge trim below
    let (edge_lead, edge_tail) = edge_pauses(&voiced_text);
    // an engine caches its speech by the text and take number: a fresh number keeps a retry from replaying the rejected
    // attempt (the take itself gets its number under the commit lock)
    let attempt = last_attempt(&b, 1)?;
    verify_higgs(higgs, &project, &one)?;
    let inputs = timing.into_iter().flat_map(OwnTiming::inputs).map(|file| {
        crate::voices::RenderInput::checked_audio(&file.audio.path, &file.digest).map(|guard| (file, guard))
    }).collect::<Result<Vec<_>, _>>()?;
    let capture = crate::app::hub::device::Capture::begin(!crate::engines::is_cloud(engine));
    let (samples, _, mut voiced) = if let Some(timing) = timing {
        OwnTiming::check_voice(&project, &one)?;
        if project.engine_of(&one) != timing.render.engine || project.voice_of(&one) != timing.voice {
            return Err(t!("speech-fragment-edited"));
        }
        timing.verify_current(p, pid, id, &old)?;
        timing.render.with_fixed_backend(p, || synth(&project, &one, attempt, higgs))?
    } else {
        synth(&project, &one, attempt, higgs)?
    };
    let measured = capture.finish();
    if let Some(timing) = timing {
        let reference = b.own_ref.as_ref().ok_or_else(|| t!("speech-fragment-stale"))?;
        if voiced.voice != format!("ref:{}", reference.file) || (higgs.is_none() && voiced.engine != engine_tag(p, &project, engine)) {
            return Err(t!("speech-fragment-edited"));
        }
        timing.verify_current(p, pid, id, &old)?;
    }
    if let Some(selected) = higgs {
        selected.verify(engine, render_preset(&project, &one), &voiced.engine)?;
    }
    voiced.comparison = sp::voted_comparison(&project, &b).cloned();
    let said = voiced.spoken_text.as_deref().filter(|s| s.chars().any(char::is_alphanumeric))
        .ok_or_else(|| t!("speech-fragment-context"))?;
    if samples.is_empty() || !samples.iter().all(|s| s.is_finite()) {
        return Err(if timing.is_some() { t!("speech-repair-time") } else { t!("speech-fragment-empty") });
    }
    let (left, right) = prepared.range;
    let transcript = crate::speech::take_fix::replace_chars(&prepared.recorded, left, right, said)
        .ok_or_else(|| t!("speech-fragment-context"))?;
    let x = source_audio.decode_private(decode)?;
    let sr = SR;
    if (x.len() as f64 - old.duration * sr as f64).abs() > 1.0
        || (timing.is_some() && (x.len() != (old.duration * sr as f64).round() as usize || x.iter().any(|s| !s.is_finite())))
    {
        return Err(t!("speech-fragment-stale"));
    }
    let piece = keep_edge_pauses(crate::audio::trim::trim_edges(&samples, SR).0, edge_lead, edge_tail, SR);
    let (out, cut, stretch, lead, over) = if let Some(timing) = timing {
        let mut out = x;
        let mut cap = timing.max_stretch.min(SPEED_MAX);
        if let Some((slot, _, _)) = cue_slot(&project, &b) {
            cap = cap.min(slot.cap);
        }
        crate::speech::take_fix::replace_timed(&mut out, sr, window, piece, cap, at_rate)?;
        (out, old.cut, old.fit_stretch, old.fit_lead, old.fit_over)
    } else {
        // A variable-length fragment inherits the retained speech's pace and remaining fit budget.
        let already = if replaced_all { 1.0 } else { old.fit_stretch.max(1.0) };
        let source_pace = if replaced_all { 1.0 } else { (old.native_speed.max(1.0) * already).max(1.0) };
        let piece = if source_pace > 1.0 + 1e-6 { at_rate(&piece, source_pace)? } else { piece };
        let edits = [crate::speech::take_fix::Edit::Revoice { sentence: 0, from: a, to: z }];
        let out = crate::speech::take_fix::splice(&x, sr, &edits, &BTreeMap::from([(0usize, piece)]));
        let out_secs = out.len() as f64 / sr as f64;
        let delta = out_secs - x.len() as f64 / sr as f64;
        let fit_cut = crate::speech::take_fix::cut_after_splice(old.cut, a, z, z - a + delta, delta);
        let clip = fit_cut.map_or(out_secs, |[a, z]| (z.min(out_secs) - a.max(0.0)).max(0.05));
        let fitted = fit_to_cue_clip(&project, &b, out, clip, already)?;
        let duration = fitted.samples.len() as f64 / sr as f64;
        let cut = fit_cut.map(|[a, z]| [a / fitted.stretch, (z / fitted.stretch).min(duration)]);
        (fitted.samples, cut, already * fitted.stretch, fitted.lead, fitted.over)
    };
    let dir = takes_dir(p, pid);
    let attempt_id = sp::new_id();
    verify_higgs(higgs, &project, &b)?;
    let work = tempfile::tempdir_in(&dir).map_err(|e| e.to_string())?;
    let staged = work.path().join("candidate.flac");
    write(&out, &staged)?;
    let digest = CheckSource::digest(&staged)?;
    let file = if let Some(timing) = timing {
        timing.verify_current(p, pid, id, &old)?;
        format!("{id}-{attempt_id}-{digest}.flac")
    } else {
        format!("{id}-{attempt_id}.flac")
    };
    let path = dir.join(&file);
    let source_guard = crate::voices::RenderInput::checked_audio(&context.audio.path, &source_audio.digest)?;
    let mut created = None;
    let mut guard = None;
    let pending = crate::speech::storage::edit_recording(&p.workspace, pid, revision, |fresh| {
        // the key names the text, voice, direction, engine and params the take was voiced with: any of them changed
        // meanwhile and this fragment is not the block's to overwrite
        let block = fresh.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        if let Some(timing) = timing {
            timing.verify(p, pid, fresh, block, &old)?;
        }
        let current_key = prepared_identity(p, fresh, block, higgs)?.into_selected();
        if !fragment_on_same_take(block, &current_key, &origin_text, &old) || !same_selection(block, &b)
            || last_attempt(block, 1)? != attempt
            || block.error != b.error || context != RepairContext::capture(p, pid, fresh, block, &old)?
            || fresh.blocks().any(|b| b.takes.iter().any(|t| t.file.eq_ignore_ascii_case(&file))) {
            return Err(t!("speech-fragment-edited"));
        }
        // the key names the text: it is taken for the corrected phrase before the block holds it, so a take write that
        // fails leaves the block with the text and take it had
        let mut probe = block.clone();
        probe.text = new_text.clone();
        let key = KeyBatch::prepared(p, fresh, higgs)?.fragment_key(&probe, voiced.comparison.as_mut())?;
        verify_higgs(higgs, fresh, block)?;
        // the trim the block has now: another window may have moved the take's edges while the phrase was voiced. The fit
        // above was measured over the trim the take had then, so a trim changed meanwhile is refused rather than saved
        // unfitted for the part the project now keeps
        if !trim_unchanged(block, &old) {
            return Err(t!("speech-fragment-edited"));
        }
        let duration = out.len() as f64 / sr as f64;
        if cut.is_some_and(|[a, z]| a >= z) {
            return Err(t!("speech-fragment-no-words"));
        }
        crate::jobs::check_cancelled()?;
        for (input, held) in &inputs {
            held.verify(&input.audio.path)?;
        }
        source_guard.verify(&context.audio.path)?;
        guard = Some(crate::speech::storage::publish_recording(&staged, &path, &digest, &mut created)?);
        let audio = take_audio(&path)?;
        let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        block.text = new_text.clone();
        let take = add_take(block, &old, file, audio.len, duration, key, transcript, &voiced, replaced_all)?;
        take.cut = cut;
        if timing.is_some() {
            take.source = "own-fragment".into();
            take.voice.clone_from(&voiced.voice);
            take.origin = Some(sp::TakeOrigin::Partial);
        }
        take.fit_stretch = stretch;
        if let Some(sp::TakeOrigin::Rendered { fit_stretch, .. }) = &mut take.origin {
            *fit_stretch = take.fit_stretch;
        }
        take.fit_lead = lead;
        take.fit_over = over;
        let previous = stx::written_pause(&old.text).inserted_s;
        let retained = (old.inserted_silence.unwrap_or(previous) - previous + stx::written_pause(&new_text).inserted_s).max(0.0);
        take.inserted_silence = Some(if replaced_all { stx::written_pause(&voiced_text).inserted_s } else { retained });
        take.spoken_lang.get_or_insert(one.lang);
        Ok((block.clone(), audio))
    });
    drop(guard);
    let (pending, audio) = match pending {
        Ok(block) => block,
        Err(error) => {
            if let Some(path) = created {
                crate::speech::storage::remove_unused_recording(&p.workspace, pid, &path, &digest)
                    .map_err(|e| format!("{error}; {e}"))?;
            }
            return Err(error);
        }
    };
    let (n, kept, passed) = check_repair_with(p, pid, &b, &old, &pending, &context, &audio, higgs, timing,
        Some((revision + 1, &digest, &source_audio)), check)?;
    if let Some(measured) = measured.filter(|_| passed && kept == Some(n)) {
        measured.accept(voiced.duration, voiced.synth_secs);
    }
    let mut result = json!({
        "mode": "fragment", "take": n, "active": kept, "adopted": kept == Some(n),
        "passed": passed, "from": a, "to": z,
    });
    if timing.is_some() {
        result["kept_timing"] = json!(true);
        result["range_seconds"] = json!([a, z]);
    }
    Ok(result)
}

fn append_repair(block: &mut Block, take: Take) {
    // A requested phrase replaces the script; automatic repair only offers an alternative to approved audio.
    if block.pinned.is_none() && (is_fragment(&take) || !sp::active_approved(block)) {
        block.active = Some(take.n);
        clear_review(block);
    }
    block.takes.push(take);
}

fn is_fragment(take: &Take) -> bool {
    matches!(take.source.as_str(), "fragment" | "own-fragment")
}

fn pending_repair(p: &SpeechPaths, project: &SpeechProject, before: &Block, old: &Take, pending: &Block) -> Result<(), String> {
    let block = project.blocks().find(|b| b.id == before.id).ok_or_else(|| t!("speech-no-block", id = before.id.clone()))?;
    let candidate = pending.takes.last().expect("appended repair");
    if !same_selection(block, pending) || !same_recording(block, candidate) || block.error != pending.error
        || !block.takes.contains(old) || block_key(p, project, block)? != candidate.key
    {
        return Err(t!("speech-fragment-edited"));
    }
    let mut original = block.clone();
    original.text.clone_from(&before.text);
    original.active = before.active;
    restore_review(&mut original, before);
    if !same_selection(&original, before) || block_key(p, project, &original)? != old.key {
        return Err(t!("speech-fragment-edited"));
    }
    Ok(())
}

fn finish_repair(p: &SpeechPaths, fresh: &mut SpeechProject, before: &Block, old: &Take, pending: &Block, checked: bool) -> Result<(Option<u32>, bool), String> {
    pending_repair(p, fresh, before, old, pending)?;
    let candidate = pending.takes.last().expect("appended repair");
    let block = fresh.block_mut(&before.id).ok_or_else(|| t!("speech-no-block", id = before.id.clone()))?;
    if checked && block.active == Some(old.n) && block.pinned.is_none()
        && (is_fragment(candidate) || !sp::active_approved(block)) {
        block.active = Some(candidate.n);
        clear_review(block);
    }
    if block.active == Some(old.n) {
        block.text.clone_from(&before.text);
    } else if checked {
        let rank = |c: &crate::audio::qc::Check| (!c.ok(), c.wer, c.issues.len());
        let new = block.takes.iter().find(|t| t.n == candidate.n).and_then(|t| t.qc.as_ref()).ok_or_else(|| t!("speech-fragment-edited"))?;
        if rank(new) > rank(&old.qc.clone().unwrap_or_default()) {
            block.active = Some(old.n);
            block.text.clone_from(&before.text);
            restore_review(block, before);
        }
    }
    let passed = stayed_passed(block);
    if checked {
        let key = if block.active == Some(old.n) { &old.key } else { &candidate.key };
        mark_block_checked(block, key, !passed);
    }
    Ok((block.active, passed))
}

fn discard_audio(audio: &TakeAudio) -> Result<(), String> {
    if !audio.path.try_exists().map_err(|e| e.to_string())? {
        return Ok(());
    }
    if take_audio(&audio.path)? != *audio {
        return Err(t!("speech-fragment-edited"));
    }
    std::fs::remove_file(&audio.path).map_err(|e| e.to_string())
}

fn check_repair(
    p: &SpeechPaths, pid: &str, before: &Block, old: &Take, pending: &Block,
    context: &RepairContext, audio: &TakeAudio, higgs: Option<&tts_host::RenderSnapshot>, progress: &dyn Fn(Value),
) -> Result<(u32, Option<u32>, bool), String> {
    check_repair_with(p, pid, before, old, pending, context, audio, higgs, None, None, |n| {
        check_takes(p, pid, &BTreeMap::from([(before.id.clone(), vec![n])]), true, progress)
    })
}

fn check_repair_with(
    p: &SpeechPaths, pid: &str, before: &Block, old: &Take, pending: &Block,
    context: &RepairContext, audio: &TakeAudio, higgs: Option<&tts_host::RenderSnapshot>,
    timing: Option<&OwnTiming>, fragment: Option<(u64, &str, &CheckSource)>,
    check: impl FnOnce(u32) -> Result<Vec<String>, String>,
) -> Result<(u32, Option<u32>, bool), String> {
    let candidate = pending.takes.last().expect("appended repair");
    let verify = |project: &SpeechProject| {
        let block = project.blocks().find(|b| b.id == before.id).ok_or_else(|| t!("speech-fragment-edited"))?;
        if let Some(timing) = timing {
            let mut original = block.clone();
            original.text.clone_from(&before.text);
            timing.verify(p, pid, project, &original, old)?;
            let current = block.takes.iter().find(|t| t.n == candidate.n).ok_or_else(|| t!("speech-fragment-edited"))?;
            if current.voice != candidate.voice || current.pending_recording.is_some() {
                return Err(t!("speech-fragment-edited"));
            }
        }
        verify_higgs(higgs, project, before)?;
        pending_repair(p, project, before, old, pending)?;
        if RepairContext::capture(p, pid, project, block, old)? != *context || take_audio(&audio.path)? != *audio {
            return Err(t!("speech-fragment-edited"));
        }
        Ok(())
    };
    let result = (|| {
        let candidate_guard = if let Some((revision, digest, _)) = fragment {
            crate::speech::storage::require_revision(&p.workspace, pid, revision)?;
            Some(crate::voices::RenderInput::checked_audio(&audio.path, digest)?)
        } else {
            None
        };
        if let Some(timing) = timing {
            timing.verify_inputs(p)?;
        }
        verify(&crate::speech::load(&p.workspace, pid)?)?;
        let failed = if let Some((revision, _, _)) = fragment {
            crate::app::RequestContext::with_exact_revision(revision, || check(candidate.n))?
        } else {
            check(candidate.n)?
        };
        if let Some(timing) = timing {
            timing.verify_inputs(p)?;
            if !candidate.file.ends_with(&format!("-{}.flac", CheckSource::digest(&audio.path)?)) {
                return Err(t!("speech-fragment-edited"));
            }
        }
        let finish = |fresh: &mut SpeechProject| {
            if let Some((_, digest, source)) = fragment {
                candidate_guard.as_ref().ok_or_else(|| t!("speech-fragment-edited"))?.verify(&audio.path)?;
                if CheckSource::digest(&audio.path)? != digest || CheckSource::digest(&source.audio.path)? != source.digest {
                    return Err(t!("speech-fragment-edited"));
                }
                crate::jobs::check_cancelled()?;
            }
            verify(fresh)?;
            let checked = fresh.blocks().find(|b| b.id == before.id)
                .and_then(|b| b.takes.iter().find(|t| t.n == candidate.n));
            if !checked.is_some_and(|take| take.qc.as_ref().is_some_and(|qc| qc.text_checked)) {
                return Err(t!("speech-fragment-edited"));
            }
            let (active, passed) = finish_repair(p, fresh, before, old, pending, true)?;
            verify_higgs(higgs, fresh, before)?;
            if timing.is_some() {
                crate::jobs::check_cancelled()?;
            }
            let passed = if is_fragment(candidate) { passed } else { failed.is_empty() };
            Ok((candidate.n, active, passed))
        };
        if let Some((revision, _, _)) = fragment {
            crate::speech::storage::edit_recording(&p.workspace, pid, revision + 1, finish)
        } else {
            crate::speech::storage::try_edit(&p.workspace, pid, finish)
        }
    })();
    let Err(error) = result else { return result };
    let undo = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
        if let Some(block) = fresh.block_mut(&before.id) {
            if !same_recording(block, candidate) {
                return Ok(false);
            }
            // A trim or a switch to another recording of the same script belongs to the
            // editor. Undo only the provisional script, not that selection or its edges.
            let selected_original = timing.is_some() && before.takes.iter().any(|t| {
                Some(t.n) == block.active && t.text == before.text && block.takes.iter().any(|current| {
                    current.n == t.n && current.file == t.file && current.created == t.created && current.text == t.text
                })
            });
            if block.text == pending.text && (selected_original || (block.active == before.active && same_recording(block, old))) {
                block.text.clone_from(&before.text);
            }
            if same_recording(block, candidate) && block.active != Some(candidate.n)
                && block.pinned != Some(candidate.n) && sp::approved_number(block) != Some(candidate.n)
            {
                block.takes.retain(|t| t.n != candidate.n);
            }
        }
        Ok(!fresh.blocks().any(|b| b.takes.iter().any(|t| t.file == candidate.file)))
    });
    match undo.and_then(|unused| {
        if !unused {
            return Ok(());
        }
        if let Some((_, digest, _)) = fragment {
            crate::speech::storage::remove_unused_recording(&p.workspace, pid, &audio.path, digest)
        } else {
            discard_audio(audio)
        }
    }) {
        Ok(()) => Err(error),
        Err(undo) => Err(format!("{error}; {undo}")),
    }
}

/// Whether the block under the final edit lock is still the one the phrase was cut from: the same text, the same active
/// take, and a key computed from the voice, direction, engine and params now in the project that names that take.
fn fragment_on_same_take(block: &Block, current_key: &str, origin_text: &str, old: &Take) -> bool {
    block.text == origin_text && block.active == Some(old.n) && old.key == current_key
        && block.takes.iter().any(|take| take == old)
}

/// Whether the take's trim is still the one the fragment was cut from: another window may move the waveform edges while
/// the phrase is voiced, and the fit was measured over the earlier trim, so a changed trim is refused rather than saved
/// unfitted for the part the project now keeps.
fn trim_unchanged(block: &Block, old: &Take) -> bool {
    block.takes.iter().any(|t| t.n == old.n && t.cut == old.cut)
}

/// Whether the take the block sounds with passed its saved check — the guard-marked one `check_takes` writes, so a
/// defect the voicing guard reported keeps the take from counting as clean.
fn stayed_passed(block: &Block) -> bool {
    block.active.and_then(|k| block.takes.iter().find(|t| t.n == k)).and_then(|t| t.qc.clone()).unwrap_or_default().ok()
}

fn add_take<'a>(
    block: &'a mut Block, old: &Take, file: String, bytes: u64, duration: f64, key: String,
    transcript: String, voiced: &Take, replaced_all: bool,
) -> Result<&'a mut Take, String> {
    let mut take = old.clone();
    take.comparison.clone_from(&voiced.comparison);
    take.n = last_attempt(block, 1)?;
    take.file = file;
    take.bytes = bytes;
    take.duration = duration;
    take.key = key;
    take.source = "fragment".into();
    take.created = sp::now();
    take.qc = None;
    take.tidy = None;
    take.tidy_pauses = None;
    take.native_speed = take.native_speed.max(1.0);
    if replaced_all {
        take.flawed.clear();
    }
    for defect in &voiced.flawed {
        if !take.flawed.contains(defect) {
            take.flawed.push(defect.clone());
        }
    }
    take.text.clone_from(&block.text);
    fresh_synthesis(&mut take, voiced, replaced_all);
    if !replaced_all {
        take.spoken_text = Some(transcript);
    }
    // Keep the selection on the source until QC has actually published this attempt.
    block.takes.push(take);
    Ok(block.takes.last_mut().expect("appended fragment"))
}

/// Write the synthesis the replacement phrase was made with onto the take that replaced the whole source: history and
/// repeat read the seed and the sampling here, and the old take's (or an imported recording's empty) values would lie.
fn fresh_synthesis(take: &mut Take, voiced: &Take, replaced_all: bool) {
    if !replaced_all {
        take.origin = Some(sp::TakeOrigin::Partial);
        take.spoken_text = None;
        return;
    }
    take.origin.clone_from(&voiced.origin);
    take.spoken_text = voiced.spoken_text.clone();
    take.spoken_lang = voiced.spoken_lang.clone();
    take.voice = voiced.voice.clone();
    take.engine = voiced.engine.clone();
    take.seed = voiced.seed;
    take.temperature = voiced.temperature;
    take.top_k = voiced.top_k;
    take.top_p = voiced.top_p;
    take.max_tokens = voiced.max_tokens;
    take.synth_secs = voiced.synth_secs;
    take.retried = voiced.retried.clone();
    take.first_ms = voiced.first_ms;
    take.heard_ms = voiced.heard_ms;
    take.native_speed = voiced.native_speed.max(1.0);
}

#[cfg(test)]
mod repair {
    use super::*;
    use crate::audio::{qc::Check, wavio};

    impl SpeechPaths {
        pub(crate) fn timed_recordings(&self, pid: &str) -> SpeechProject {
            self.timed_recordings_with(pid, |_| {})
        }

        fn timed_recordings_with(&self, pid: &str, prepare: impl FnOnce(&mut Block)) -> SpeechProject {
            use std::fs;
            let mut project = sp::from_lines("Libro", "Uno uno. Café azul. Adiós.\nDespués.", "N");
            project.settings.engine = crate::engines::models::DRAMA_TTS.into();
            project.settings.voice = Some("Reader".into());
            project.settings.lang = "es".into();
            project.settings.auto_stress = false;
            project.settings.timeline = true;
            project.settings.continuation = true;
            let refs = self.workspace.join(pid).join("refs");
            let dir = takes_dir(self, pid);
            for path in [&refs, &dir, &self.models_root] {
                fs::create_dir_all(path).unwrap();
            }
            fs::write(self.models_root.join("active.json"), r#"{"asr_engine":"whisper","asr_backend":"cpu"}"#).unwrap();
            let blocks = &mut project.chapters[0].blocks;
            blocks[0].start = Some(1.0);
            blocks[0].end = Some(4.0);
            blocks[1].start = Some(4.1);
            blocks[1].end = Some(6.0);
            for n in [1, 2] {
                let samples: Vec<_> = (0..SR * 8).map(|i| {
                    let phase = if i < SR * 4 { 0.1 } else { 0.23 };
                    (i as f32 * phase * n as f32).sin() * 0.2
                }).collect();
                let file = format!("recording-{n}.flac");
                let path = dir.join(&file);
                wavio::write_mono_f32(&path, &samples, SR).unwrap();
                let name = format!("{}.wav", CheckSource::digest(&path).unwrap());
                fs::copy(&path, refs.join(&name)).unwrap();
                let b = &mut project.chapters[0].blocks[0];
                b.own_ref = Some(sp::OwnRef { file: name, text: b.text.clone(), whole: true });
                let b = &project.chapters[0].blocks[0];
                let key = key_for_text(self, &project, b, &b.text);
                let b = &mut project.chapters[0].blocks[0];
                b.takes.push(Take {
                    n, file, key, source: "own".into(), duration: 8.0, cut: Some([0.5, 7.5]),
                    bytes: fs::metadata(path).unwrap().len(), text: b.text.clone(), voice: "Reader".into(),
                    engine: project.settings.engine.clone(), spoken_lang: Some("es".into()), native_speed: 1.0,
                    qc: Some(timed_check(&b.text)), fit_over: true, ..Default::default()
                });
                b.active = Some(n);
            }
            // A saved import's verdict can only change through verification, not a later snapshot.
            prepare(&mut project.chapters[0].blocks[0]);
            crate::speech::save(&self.workspace, pid, &project).unwrap();
            crate::speech::load(&self.workspace, pid).unwrap()
        }

        pub(crate) fn assert_higgs_repair_conflict() {
            exercise("replace");
        }
    }

    fn timed_check(text: &str) -> Check {
        let words = crate::audio::qc::normalize_in(text, "es");
        assert_eq!(words.len(), 5, "{text}");
        let times = [(0.6, 1.2), (2.08, 2.92), (4.08, 4.92), (5.2, 5.9), (6.8, 7.4)];
        Check {
            text_checked: true, passed: true, heard: text.into(),
            timed: words.into_iter().zip(times).map(|(word, (a, z))| (word, a, z)).collect(),
            ..Default::default()
        }
    }

    fn timed_source(p: &SpeechPaths, project: &SpeechProject) -> Result<FragmentSource, String> {
        let b = &project.chapters[0].blocks[0];
        let active = b.takes.iter().find(|t| Some(t.n) == b.active).unwrap();
        let reference = b.own_ref.as_ref().unwrap();
        FragmentSource::timed(p, "book", project, b, &b.text, active.n, &active.file, &reference.file, &active.key, active.cut)
    }

    fn timed_paths(root: &Path) -> SpeechPaths {
        SpeechPaths {
            repo_root: root.into(), workspace: root.join("workspace"),
            models_root: root.join("models"), voices_dir: root.join("voices"),
        }
    }

    fn change_source(b: &mut Block, change: &str) {
        match change {
            "file" => b.own_ref.as_mut().unwrap().file = "other.wav".into(),
            "text" => b.own_ref.as_mut().unwrap().text.push('!'),
            "whole" => b.own_ref.as_mut().unwrap().whole = false,
            "select" => b.active = Some(1),
            "trim" => b.takes[1].cut = Some([1.0, 6.5]),
            "recording" => b.takes[1].file = "different.flac".into(),
            "voice" => b.voice = Some("Another".into()),
            "cloud" => b.engine = Some("google".into()),
            "tts" => b.takes[1].source = "synth".into(),
            "pending" => b.takes[1].pending_recording = Some("pending".into()),
            "overlap" => b.takes[1].qc.as_mut().unwrap().timed[0].2 = 2.2,
            "outside" => b.takes[1].qc.as_mut().unwrap().timed[0].1 = 0.0,
            _ => panic!("{change}"),
        }
    }

    #[test]
    fn timed_source_rejects_unrelated_voices_and_incompatible_recordings_before_dispatch() {
        let root = tempfile::tempdir().unwrap();
        let p = timed_paths(root.path());
        let project = p.timed_recordings("book");
        timed_source(&p, &project).unwrap();
        for change in ["file", "text", "whole", "select", "recording", "voice", "cloud", "tts", "pending"] {
            let mut other = project.clone();
            change_source(&mut other.chapters[0].blocks[0], change);
            assert!(timed_source(&p, &other).is_err(), "{change}");
        }
        let qwen = crate::engines::qwen_tts::ENGINE;
        let preset = crate::engines::get(qwen).unwrap().presets[0].id;
        for mode in ["project", "cast", "block", "automatic", "noncloning", "cloud"] {
            let mut other = project.clone();
            other.settings.engine = qwen.into();
            let b = &mut other.chapters[0].blocks[0];
            match mode {
                "project" => other.settings.voice = Some(preset.into()),
                "cast" => { other.cast.insert(b.speaker.clone(), preset.into()); }
                "block" => b.voice = Some(preset.into()),
                "automatic" => other.settings.voice = None,
                "noncloning" => other.settings.engine = crate::engines::supertonic::ENGINE.into(),
                "cloud" => other.settings.engine = "google".into(),
                _ => unreachable!(),
            }
            assert!(OwnTiming::check_voice(&other, &other.chapters[0].blocks[0]).is_err(), "{mode}");
            assert!(timed_source(&p, &other).is_err(), "{mode}");
        }
    }

    #[test]
    fn same_size_audio_substitutions_do_not_reuse_the_recordings_word_times() {
        let root = tempfile::tempdir().unwrap();
        let p = timed_paths(root.path());
        let project = p.timed_recordings("book");
        let b = &project.chapters[0].blocks[0];
        let source = timed_source(&p, &project).unwrap();
        let dir = takes_dir(&p, "book");
        let first = std::fs::read(dir.join(&b.takes[0].file)).unwrap();
        let second = std::fs::read(dir.join(&b.takes[1].file)).unwrap();
        assert_eq!(first.len(), second.len());
        assert_ne!(first, second);
        for file in [dir.join(&b.takes[1].file), p.workspace.join("book/refs").join(&b.own_ref.as_ref().unwrap().file)] {
            std::fs::write(&file, &first).unwrap();
            let attempt = |snapshot| revoice_with(&p, "book", &b.id, 4, 7, "dos", Some(snapshot), &|_| {},
                |_, _, _, _| panic!("substituted source"), |path| wavio::read_mono_f32(path).map(|r| r.0),
                |_, _| panic!("write"), |_| panic!("check"));
            assert!(attempt(&source).is_err());
            assert!(timed_source(&p, &project).is_err());
            std::fs::write(file, &second).unwrap();
        }
        assert_eq!(crate::speech::load(&p.workspace, "book").unwrap().chapters[0].blocks[0], *b);
    }

    #[test]
    fn a_changed_source_in_the_queue_or_during_alignment_never_reaches_synthesis() {
        for stage in ["queue", "recognition", "voicing"] {
            for change in ["file", "text", "whole", "select", "trim", "recording", "voice"] {
                let root = tempfile::tempdir().unwrap();
                let p = timed_paths(root.path());
                let initial = p.timed_recordings_with("book", |b| {
                    if stage == "recognition" {
                        b.takes[1].qc = None;
                    }
                });
                let id = &initial.chapters[0].blocks[0].id;
                let source = timed_source(&p, &initial).unwrap();
                let modify = || crate::speech::edit(&p.workspace, "book", |fresh| {
                    change_source(fresh.block_mut(id).unwrap(), change);
                }).unwrap();
                if stage == "queue" {
                    modify();
                }
                let result = revoice_with(&p, "book", id, 4, 7, "dos", Some(&source), &|event| {
                    if stage == "voicing" && event["pct"] == 35 {
                        modify();
                    }
                }, |_, _, _, _| panic!("synth: {stage} {change}"),
                |path| wavio::read_mono_f32(path).map(|r| r.0), |_, _| panic!("write"), |n| {
                    assert_eq!((stage, n), ("recognition", 2));
                    crate::speech::edit(&p.workspace, "book", |fresh| {
                        let b = fresh.block_mut(id).unwrap();
                        b.takes[1].qc = Some(timed_check(&b.text));
                    })?;
                    modify();
                    Ok(Vec::new())
                });
                assert!(result.is_err(), "{stage} {change}");
                let saved = crate::speech::load(&p.workspace, "book").unwrap();
                let mut expected = initial.chapters[0].blocks[0].clone();
                if stage == "recognition" {
                    expected.takes[1].qc = Some(timed_check(&expected.text));
                }
                change_source(&mut expected, change);
                assert_eq!(saved.chapters[0].blocks[0], expected, "{stage} {change}");
            }
        }
    }

    fn run_timed(p: &SpeechPaths, source: &FragmentSource, action: &str) -> Result<Value, String> {
        let before = &source.timing.as_ref().unwrap().before;
        let reference = before.own_ref.as_ref().unwrap();
        let (from, to, phrase) = if action == "again" { (11, 13, "sa") } else { (4, 7, "dos") };
        let pid = "book";
        let id = &before.id;
        revoice_with(p, pid, id, from, to, phrase, Some(source), &|_| {},
            |project, one, n, _| {
                assert!(!matches!(action, "overlap" | "outside"));
                assert_eq!((one.start, one.end), (None, None));
                assert_eq!(one.own_ref.as_ref(), Some(reference));
                let (samples, ignored, mut voiced, _) = synth_local_using(
                    p, pid, project, one, n, &[], Some(&one.text), None,
                    |preset| { assert_eq!(preset, None); Ok(()) },
                    |_, _| panic!("unexpected conversion"),
                    |_, req, _| {
                        assert_eq!(req.preset, None);
                        assert_eq!(req.ref_text, Some(reference.text.as_str()));
                        assert_eq!(format!("{}.wav", CheckSource::digest(req.ref_wav.unwrap())?), reference.file);
                        assert_eq!(crate::audio::qc::normalize_in(req.text, "es"), [if action == "again" { "casa" } else { "dos" }]);
                        if matches!(action, "select" | "trim" | "whole" | "recording") {
                            crate::speech::edit(&p.workspace, pid, |fresh| change_source(fresh.block_mut(id).unwrap(), action))?;
                        }
                        let len = match action { "long" => SR * 2, "short" => SR / 3, _ => SR };
                        Ok(tts_host::Synth {
                            samples: (0..len).map(|i| (i as f32 * 0.47).sin() * 0.25).collect(),
                            sr: SR as i32, seed: 2, temperature: 1.0, seconds: 0.1, defects: Vec::new(),
                            flawed: None, reference_digest: None,
                        })
                    },
                    |_, _| panic!("unbound engine"), |samples| fit_to_cue(project, one, samples),
                )?;
                if action == "wrong voice" {
                    voiced.voice = "Reader".into();
                }
                Ok((samples, ignored, voiced))
            },
            |path| wavio::read_mono_f32(path).map(|r| r.0),
            |samples, path| {
                wavio::write_mono_f32(path, samples, SR)?;
                if action == "encode" { return Err("encode".into()) }
                Ok(())
            },
            |n| {
                if action == "fail" { return Err("QC failed".into()) }
                if action == "cancel" { return Err(crate::jobs::CANCELLED.into()) }
                crate::speech::edit(&p.workspace, pid, |fresh| {
                    let b = fresh.block_mut(id).unwrap();
                    assert_eq!(b.active, before.active);
                    let candidate = b.takes.last_mut().unwrap();
                    assert_eq!(candidate.n, n);
                    let mut qc = timed_check(&candidate.text);
                    qc.passed = action != "worse";
                    candidate.qc = Some(qc);
                    if action == "qc ref" { change_source(b, "whole"); }
                    if action == "qc select" { change_source(b, "select"); }
                    if action == "qc trim" { change_source(b, "trim"); }
                })?;
                Ok(Vec::new())
            })
    }

    #[test]
    fn a_timed_candidate_never_inherits_the_source_approval_or_pin() {
        for pinned in [None, Some(2)] {
            let root = tempfile::tempdir().unwrap();
            let p = timed_paths(root.path());
            p.timed_recordings("book");
            crate::speech::edit(&p.workspace, "book", |project| {
                let b = &mut project.chapters[0].blocks[0];
                b.pinned = pinned;
                b.review = "approved".into();
                b.approved_take = Some(2);
            }).unwrap();
            let book = crate::speech::load(&p.workspace, "book").unwrap();
            let result = run_timed(&p, &timed_source(&p, &book).unwrap(), "first").unwrap();
            let saved = crate::speech::load(&p.workspace, "book").unwrap();
            let b = &saved.chapters[0].blocks[0];
            assert_eq!(result["adopted"], pinned.is_none());
            assert_eq!(result["kept_timing"], true);
            assert_eq!(b.active, Some(if pinned.is_some() { 2 } else { 3 }));
            assert_eq!((b.approved_take, b.pinned), (pinned, pinned));
            assert_eq!(b.review, if pinned.is_some() { "approved" } else { "" });
            assert!(b.takes[2].qc.as_ref().unwrap().text_checked);
        }
    }

    #[test]
    fn repeated_timed_repair_uses_only_the_second_recording_and_preserves_the_timeline() {
        let root = tempfile::tempdir().unwrap();
        let p = timed_paths(root.path());
        let mut project = p.timed_recordings("book");
        let dir = takes_dir(&p, "book");
        let read = |take: &Take| wavio::read_mono_f32(&dir.join(&take.file)).unwrap().0;
        let second = read(&project.chapters[0].blocks[0].takes[1]);
        for (action, start, text) in [
            ("first", 2, "Uno dos. Café azul. Adiós."), ("again", 4, "Uno dos. Casa azul. Adiós."),
        ] {
            let source = timed_source(&p, &project).unwrap();
            let result = run_timed(&p, &source, action).unwrap();
            let before = &project.chapters[0].blocks[0];
            let saved = crate::speech::load(&p.workspace, "book").unwrap();
            let b = &saved.chapters[0].blocks[0];
            let candidate = b.takes.last().unwrap();
            let a = start as f64;
            assert_eq!(result, json!({
                "mode":"fragment", "kept_timing":true, "adopted":true, "passed":true,
                "from":a, "to":a + 1.0, "range_seconds":[a, a + 1.0], "active":candidate.n, "take":candidate.n,
            }));
            assert_eq!(candidate.source, "own-fragment");
            assert_eq!(b.text, text);
            assert_eq!(candidate.cut, Some([0.5, 7.5]));
            assert_eq!(candidate.duration, 8.0);
            assert_eq!(crate::audio::qc::normalize_in(candidate.spoken_text.as_ref().unwrap(), "es"),
                crate::audio::qc::normalize_in(text, "es"));
            assert_eq!((b.start, b.end, &b.own_ref), (before.start, before.end, &before.own_ref));
            assert_eq!(saved.chapters[0].blocks[1], project.chapters[0].blocks[1]);
            assert_eq!(b.takes[..before.takes.len()], before.takes);
            let old = read(before.takes.last().unwrap());
            let new = read(candidate);
            let left = (start * SR) as usize;
            let right = left + SR as usize;
            assert_eq!(new.len(), second.len());
            assert_eq!(new[..left], old[..left]);
            assert_ne!(new[left..right], old[left..right]);
            assert_eq!(new[right..], old[right..]);
            assert_eq!(new[5 * SR as usize..], second[5 * SR as usize..]);
            assert_eq!(read(&b.takes[1]), second);
            project = saved;
        }
        let mut missing = project.clone();
        missing.chapters[0].blocks[0].takes.remove(1);
        assert!(timed_source(&p, &missing).is_err());
        std::fs::remove_file(dir.join("recording-2.flac")).unwrap();
        assert!(timed_source(&p, &project).is_err());
    }

    #[test]
    fn fractional_word_times_use_the_same_sample_edges_for_audio_and_result() {
        let root = tempfile::tempdir().unwrap();
        let p = timed_paths(root.path());
        let book = p.timed_recordings_with("book", |b| {
            let word = &mut b.takes[1].qc.as_mut().unwrap().timed[1];
            word.1 = 2.08003;
            word.2 = 2.92003;
        });
        let result = run_timed(&p, &timed_source(&p, &book).unwrap(), "first").unwrap();
        let saved = crate::speech::load(&p.workspace, "book").unwrap();
        let takes = &saved.chapters[0].blocks[0].takes;
        let dir = takes_dir(&p, "book");
        let old = decode_timed(&dir.join(&takes[1].file)).unwrap();
        let new = decode_timed(&dir.join(&takes[2].file)).unwrap();
        let start = 2 * SR as usize + 1;
        let end = start + SR as usize;
        assert_eq!(result["range_seconds"], json!([start as f64 / SR as f64, end as f64 / SR as f64]));
        assert_eq!(new[..start], old[..start]);
        assert_ne!(new[start..end], old[start..end]);
        assert_eq!(new[end..], old[end..]);
    }

    #[test]
    fn timed_repair_cannot_adopt_another_checks_times_while_queued() {
        let root = tempfile::tempdir().unwrap();
        let p = timed_paths(root.path());
        let initial = p.timed_recordings_with("book", |b| b.takes[1].qc = None);
        let source = timed_source(&p, &initial).unwrap();
        let b = &initial.chapters[0].blocks[0];
        let mut changed = timed_check(&b.text);
        changed.timed[1].1 += 0.02;
        crate::speech::edit(&p.workspace, "book", |fresh| {
            fresh.block_mut(&b.id).unwrap().takes[1].qc = Some(changed.clone());
        }).unwrap();
        let result = revoice_with(&p, "book", &b.id, 4, 7, "dos", Some(&source), &|_| {},
            |_, _, _, _| panic!("changed timings reached synthesis"), decode_timed,
            |_, _| panic!("write"), |_| panic!("check"));
        assert_eq!(result.unwrap_err(), t!("speech-fragment-edited"));
        let saved = crate::speech::load(&p.workspace, "book").unwrap();
        assert_eq!(saved.chapters[0].blocks[0].takes[1].qc.as_ref(), Some(&changed));
    }

    #[test]
    fn a_repeated_edit_rejects_same_size_substitution_of_the_corrected_audio() {
        let root = tempfile::tempdir().unwrap();
        let p = timed_paths(root.path());
        let initial = p.timed_recordings("book");
        run_timed(&p, &timed_source(&p, &initial).unwrap(), "first").unwrap();
        let book = crate::speech::load(&p.workspace, "book").unwrap();
        let b = &book.chapters[0].blocks[0];
        let candidate = &b.takes[2];
        let path = takes_dir(&p, "book").join(&candidate.file);
        let mut samples = decode_timed(&path).unwrap();
        let index = 5 * SR as usize;
        samples[index] = 1.0 / 8_388_608.0;
        wavio::write_mono_f32(&path, &samples, SR).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), candidate.bytes);
        assert_eq!(decode_timed(&path).unwrap()[index], samples[index]);
        assert!(timed_source(&p, &book).is_err());
        assert_eq!(crate::speech::load(&p.workspace, "book").unwrap().chapters[0].blocks[0], *b);
    }

    #[test]
    fn timed_failures_leave_no_attempt_or_staging_and_preserve_concurrent_changes() {
        for action in ["long", "short", "wrong voice", "select", "trim", "whole", "recording", "overlap", "outside",
            "encode", "fail", "cancel", "qc ref", "qc select", "qc trim", "worse"] {
            let root = tempfile::tempdir().unwrap();
            let p = timed_paths(root.path());
            let mut expected = p.timed_recordings_with("book", |b| {
                if matches!(action, "overlap" | "outside") {
                    change_source(b, action);
                }
            });
            let result = run_timed(&p, &timed_source(&p, &expected).unwrap(), action);
            let saved = crate::speech::load(&p.workspace, "book").unwrap();
            let b = &saved.chapters[0].blocks[0];
            if action == "worse" {
                let result = result.unwrap();
                assert_eq!(result["kept_timing"], true);
                assert_eq!(result["range_seconds"], json!([2.0, 3.0]));
                assert_eq!(result["adopted"], false);
                assert_eq!(b.active, Some(2));
                assert_eq!(b.text, expected.chapters[0].blocks[0].text);
                assert_eq!(b.takes[2].source, "own-fragment");
                continue;
            }
            let error = result.unwrap_err();
            let target = &mut expected.chapters[0].blocks[0];
            match action {
                "long" | "short" => assert_eq!(error, t!("speech-repair-time")),
                "fail" => assert_eq!(error, "QC failed"),
                "encode" => assert_eq!(error, "encode"),
                "cancel" => assert_eq!(error, crate::jobs::CANCELLED),
                "qc ref" => change_source(target, "whole"),
                "qc select" => change_source(target, "select"),
                "qc trim" => change_source(target, "trim"),
                "select" | "trim" | "whole" | "recording" => change_source(target, action),
                _ => {}
            }
            assert_eq!(b, &*target, "{action}");
            assert_eq!(std::fs::read_dir(takes_dir(&p, "book")).unwrap().count(), 2, "{action}");
        }
    }

    fn exercise(change: &str) {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("workspace"),
            models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
        };
        let pid = "book";
        let mut project = sp::from_text("Book", "One cat sleeps.", "N");
        std::fs::create_dir_all(&p.models_root).unwrap();
        let directory = crate::engines::acpp::tests::higgs_fixture(&p.models_root);
        project.settings.engine = "higgs".into();
        project.settings.lang = "en".into();
        project.settings.auto_stress = false;
        project.settings.timeline = true;
        let dir = takes_dir(&p, pid);
        std::fs::create_dir_all(&dir).unwrap();
        let samples: Vec<_> = (0..SR * 3).map(|i| (i as f32 * 0.12).sin() * 0.2).collect();
        let path = dir.join("source.wav");
        wavio::write_mono_f32(&path, &samples, SR).unwrap();
        let blocks = &mut project.chapters[0].blocks;
        blocks[0].start = Some(1.0);
        blocks[0].end = Some(8.0);
        blocks.push(Block { id: "next".into(), start: Some(9.0), end: Some(10.0), text: "Next.".into(), ..Default::default() });
        if change == "append" {
            blocks[0].params = Some(tts_host::Params { seed_mode: "inc".into(), ..Default::default() });
            blocks[0].seed_override = Some(Some(8));
        }
        let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        let b = &mut project.chapters[0].blocks[0];
        let id = b.id.clone();
        b.active = Some(1);
        b.review = "approved".into();
        b.approved_take = Some(1);
        b.approved_take_inferred = true;
        if change == "pin" {
            b.pinned = Some(1);
        }
        let old = Take {
            n: 1, file: "source.wav".into(), text: b.text.clone(), key, duration: 3.0,
            cut: Some([0.2, 2.8]), spoken_text: Some("ONE cat sleeps.".into()), spoken_lang: Some("en".into()),
            flawed: vec!["click".into()],
            qc: Some(Check {
                text_checked: true, passed: true, issues: vec!["click".into()],
                timed: vec![("one".into(), 0.3, 0.7), ("cat".into(), 1.08, 1.92), ("sleeps".into(), 2.2, 2.7)],
                ..Default::default()
            }), ..Default::default()
        };
        b.takes.push(old.clone());
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let load = || crate::speech::load(&p.workspace, pid).unwrap();
        let run = |action: &str| revoice_with(&p, pid, &id, 4, 7, "dog [pause 1s]", None, &|_| {},
            |_, one, _, higgs| {
                assert_eq!(one.text.trim(), "dog [pause 1s]");
                assert_eq!(one.start, None);
                let engine = higgs.unwrap().tag();
                if action == "replace" {
                    let template = directory.join("chat_template.jinja");
                    std::fs::write(&template, "b").unwrap();
                    std::fs::write(&template, "a").unwrap();
                }
                if action == "neighbor" {
                    crate::speech::edit(&p.workspace, pid, |project| project.chapters[0].blocks[1].start = Some(9.5))?;
                }
                if action == "append" {
                    std::fs::copy(&path, dir.join("concurrent.wav")).unwrap();
                    crate::speech::edit(&p.workspace, pid, |project| {
                        let b = project.block_mut(&id).unwrap();
                        b.takes.push(Take { n: 2, seed: 9, file: "concurrent.wav".into(), ..old.clone() });
                    })?;
                }
                let mut piece = samples[..SR as usize / 2].to_vec();
                piece.extend(std::iter::repeat_n(0.0, SR as usize));
                Ok((piece, Value::Null, Take { engine, spoken_text: Some("DOG".into()), ..Default::default() }))
            },
            |path| wavio::read_mono_f32(path).map(|r| r.0),
            |data, path| {
                assert_ne!(action, "replace", "a stale fragment reached publication");
                wavio::write_mono_f32(path, data, SR)
            },
            |n| {
                let saved = load();
                let block = &saved.chapters[0].blocks[0];
                assert_eq!(block.active, Some(1));
                let take = block.takes.last().unwrap();
                assert_eq!(take.n, n);
                let words = take_transcript(&p, &saved, block, take, &[])?;
                assert_eq!(words, "ONE DOG sleeps.");
                let (out, _) = wavio::read_mono_f32(&dir.join(&take.file))?;
                let margin = (0.97 * SR as f64) as usize;
                assert_eq!(out[..margin], samples[..margin]);
                assert_eq!(out[out.len()-margin..], samples[samples.len()-margin..]);
                assert!((take.duration - 3.44).abs() < 0.001);
                let [a, z] = take.cut.unwrap();
                assert_eq!(a, 0.2);
                assert!((z - 3.24).abs() < 0.001);
                assert_eq!(checked_pauses(take, &take.text).inserted_inner_s, 1.0);
                assert!(out[38000..57000].iter().all(|s| *s == 0.0));
                if action == "fail" {
                    return Err("QC failed".into());
                }
                crate::speech::edit(&p.workspace, pid, |fresh| {
                    if action == "delete" {
                        fresh.chapters[0].blocks.remove(0);
                        return;
                    }
                    let b = fresh.block_mut(&id).unwrap();
                    let take = b.takes.last_mut().unwrap();
                    let qc = Check { passed: true, text_checked: true, heard: words, ..Default::default() };
                    take.qc = marked(Some(qc), &take.flawed);
                    match action {
                        "edit" => b.text = "User edit.".into(),
                        "approve" => b.approved_take_inferred = false,
                        "select" => {
                            b.active = Some(n);
                            b.pinned = Some(n);
                            b.takes.last_mut().unwrap().cut = Some([0.4, 2.4]);
                        }
                        "cue" => fresh.chapters[0].blocks[1].start = Some(9.2),
                        _ => {}
                    }
                })?;
                Ok(Vec::new())
            });
        if change == "retry" {
            assert_eq!(run("fail").unwrap_err(), "QC failed");
            let saved = load();
            let b = &saved.chapters[0].blocks[0];
            assert!(same_selection(b, &project.chapters[0].blocks[0]));
            assert_eq!(b.takes, [old.clone()]);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        }
        let result = run(change);
        if change == "replace" {
            assert_eq!(result.as_ref().unwrap_err(), &t!("render-model-changed"));
        }
        let saved = load();
        if change == "delete" {
            assert!(result.is_err());
            assert!(!saved.blocks().any(|b| b.id == id));
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            return;
        }
        let b = &saved.chapters[0].blocks[0];
        assert_eq!(b.takes[0], old);
        if matches!(change, "retry" | "pin") {
            let result = result.unwrap();
            assert_eq!(result["adopted"], change == "retry");
            assert_eq!(result["passed"], false);
            assert_eq!(b.takes[1].spoken_text.as_ref().unwrap(), &b.takes[1].qc.as_ref().unwrap().heard);
            assert_eq!(b.takes[1].flawed, old.flawed);
            assert_eq!(b.active, Some(if change == "retry" { 2 } else { 1 }));
            assert_eq!(b.approved_take_inferred, change == "pin");
        } else {
            assert!(result.is_err(), "{change}");
            if change == "append" {
                assert_eq!(b.active, Some(1));
                assert_eq!(b.takes.len(), 2);
                assert_eq!(b.takes[1].file, "concurrent.wav");
                assert_eq!(b.takes[1].seed, 9);
                assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
            } else if change == "select" {
                assert_eq!((b.active, b.pinned), (Some(2), Some(2)));
                assert_eq!(b.takes[1].cut, Some([0.4, 2.4]));
            } else {
                assert_eq!(b.takes.len(), 1);
                assert_eq!(b.active, Some(1));
                assert_eq!(b.text, if change == "edit" { "User edit." } else { &old.text }, "{change}: {:?}", result.as_ref().err());
                assert_eq!(b.approved_take_inferred, change != "approve");
                assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            }
        }
    }

    #[test]
    fn retry_keeps_recorded_words_trim_pause_and_unmodified_samples() {
        exercise("retry");
    }

    #[test]
    fn pin_keeps_approved_source() {
        exercise("pin");
    }

    #[test]
    fn cue_changes_during_synthesis_or_check_invalidate_the_fit() {
        exercise("neighbor");
        exercise("cue");
    }

    #[test]
    fn concurrent_changes_do_not_get_rolled_back() {
        for change in ["delete", "edit", "approve", "select", "append"] {
            exercise(change);
        }
    }
}

#[cfg(test)]
mod repair_approval_tests {
    use super::*;

    fn approved(root: &Path) -> (SpeechPaths, SpeechProject) {
        let p = SpeechPaths {
            repo_root: root.into(), workspace: root.join("ws"),
            voices_dir: root.join("voices"), models_root: root.join("models"),
        };
        let mut project = sp::from_text("Book", "Original.", "N");
        let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        let b = &mut project.chapters[0].blocks[0];
        b.takes.push(Take {
            n: 1, file: "first.flac".into(), key, text: b.text.clone(), duration: 1.0,
            qc: Some(crate::audio::qc::Check { passed: true, text_checked: true, ..Default::default() }),
            ..Default::default()
        });
        b.active = Some(1);
        b.review = "approved".into();
        b.approved_take = Some(1);
        b.approved_take_inferred = true;
        (p, project)
    }

    #[test]
    fn automatic_fix_respects_only_the_approved_attempt() {
        let root = tempfile::tempdir().unwrap();
        let (_, mut project) = approved(root.path());
        let b = &mut project.chapters[0].blocks[0];
        let patch = |n| Take { n, file: format!("{n}.flac"), source: "patch".into(), ..b.takes[0].clone() };
        let (second, third) = (patch(2), patch(3));
        append_repair(b, second);
        assert_eq!((b.active, sp::approved_number(b), b.approved_take_inferred), (Some(1), Some(1), true));
        b.active = Some(2);
        append_repair(b, third);
        assert_eq!((b.active, b.review.as_str(), b.approved_take, b.approved_take_inferred), (Some(3), "", None, false));
    }

    #[test]
    fn fragment_rank_and_failure_respect_pin_and_exact_approval() {
        let root = tempfile::tempdir().unwrap();
        let (p, mut project) = approved(root.path());
        for pinned in [None, Some(1)] {
            let mut before = project.chapters[0].blocks[0].clone();
            before.pinned = pinned;
            let old = &before.takes[0];
            let mut pending = before.clone();
            pending.text = "New.".into();
            let key = block_key(&p, &project, &pending).unwrap();
            let fragment = Take {
                n: 2, source: "fragment".into(), file: "second.flac".into(),
                text: pending.text.clone(), key, qc: None, ..old.clone()
            };
            append_repair(&mut pending, fragment);
            for checked in [false, true] {
                let mut fresh = project.clone();
                let block = &mut fresh.chapters[0].blocks[0];
                *block = pending.clone();
                if checked {
                    block.takes[1].qc = Some(crate::audio::qc::Check { passed: false, wer: 1.0, ..Default::default() });
                }
                finish_repair(&p, &mut fresh, &before, old, &pending, checked).unwrap();
                let block = &fresh.chapters[0].blocks[0];
                if checked || pinned.is_some() {
                    assert!(same_selection(block, &before));
                    assert_eq!(sp::status_for(&fresh, block, "changed"), "ready");
                } else {
                    assert_eq!((block.active, block.text.as_str(), block.review.as_str()), (Some(2), "New.", ""));
                    assert_eq!((block.approved_take, block.approved_take_inferred), (None, false));
                    assert_eq!(sp::status_for(&fresh, block, "changed"), "stale");
                }
            }
            for change in ["active", "pin", "reapprove", "trim", "source", "candidate"] {
                let block = &mut project.chapters[0].blocks[0];
                *block = pending.clone();
                match change {
                    "active" => block.active = Some(if pinned.is_some() { 2 } else { 1 }),
                    "pin" => block.pinned = Some(2),
                    "reapprove" => {
                        block.review = "approved".into();
                        block.approved_take = block.active;
                        block.approved_take_inferred = false;
                    }
                    "trim" => block.takes[0].cut = Some([0.1, 0.8]),
                    "source" => block.takes[0].file = "other.flac".into(),
                    "candidate" => block.takes[1].file = "other.flac".into(),
                    _ => unreachable!(),
                }
                block.takes[1].qc = Some(crate::audio::qc::Check { passed: false, wer: 1.0, ..Default::default() });
                let edited = block.clone();
                assert!(finish_repair(&p, &mut project, &before, old, &pending, true).is_err(), "{change}");
                assert_eq!(project.chapters[0].blocks[0], edited);
            }
            project.chapters[0].blocks[0] = before;
        }
    }
}
