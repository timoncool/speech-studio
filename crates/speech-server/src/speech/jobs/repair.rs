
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
    let (out, mut take) = if plan.whole || plan.edits.is_empty() {
        if speech_selection(p, &project, &[id.to_string()])?.render.is_empty() {
            return Err(t!("speech-block-silent"));
        }
        let attempt = last_attempt(b, 1)?;
        let (samples, _, take) = repair_synth(p, pid, &project, b, attempt, None, higgs)?;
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
    take.comparison = sp::voted_comparison(&project, b).cloned();
    let pending = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
        let current = fresh.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        let key = prepared_identity(p, fresh, current, higgs)?.into_selected();
        if !fragment_on_same_take(current, &key, &b.text, &old) || !same_selection(current, b)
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
        let n = last_attempt(block, 1)?;
        let file = format!("{id}-{}.flac", sp::new_id());
        let path = takes_dir(p, pid).join(&file);
        write_flac(&out, &path)?;
        take.n = n;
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
    let mode = if plan.whole || plan.edits.is_empty() { "whole" } else { "patch" };
    let sentences: Vec<usize> = plan.edits.iter().filter_map(|e| if let crate::speech::take_fix::Edit::Revoice { sentence, .. } = e { Some(sentence + 1) } else { None }).collect();
    let cuts = plan.edits.iter().filter(|e| matches!(e, crate::speech::take_fix::Edit::Cut { .. })).count();
    Ok(json!({ "mode": mode, "take": n, "active": kept, "passed": passed, "sentences": sentences, "cuts": cuts }))
}

/// The block state the window measured the phrase range on: the chars name the selected words only while the block's
/// text and active take are still these. An agent that reads the block it passes the range for sends `None`.
#[derive(Clone, Debug)]
pub struct FragmentSource {
    pub text: String,
    /// The active take when the range was selected; `None` when the block had none.
    pub take: Option<u32>,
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
    let stress = sp::stress_applies(project, b, &b.text);
    let entries = checked_dictionary(p, project)?;
    let voice = effective_voice(p, project, b)?;
    let prepare = |text: &str| {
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
    let old_full = prepare(&b.text)?;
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
    revoice_with(p, pid, id, from, to, phrase, source, progress,
        |project, b, n, higgs| repair_synth(p, pid, project, b, n, Some(&b.text), higgs),
        decode_for_check, write_flac,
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
    check: impl FnOnce(u32) -> Result<Vec<String>, String>,
) -> Result<Value, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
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
    if !source_take.qc.as_ref().is_some_and(|c| c.text_checked && !c.timed.is_empty()) {
        progress(json!({ "type": "progress", "stage": "speech_fragment", "msg": t!("speech-fragment-checking"), "pct": 10 }));
        check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![source_take.n])]), true, progress)?;
    }
    let initial = b;
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let old = b.takes.iter().find(|t| t.n == source_take.n).cloned().ok_or_else(|| t!("speech-fragment-no-take"))?;
    source_take.qc = old.qc.clone();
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
    let (samples, _, mut voiced) = synth(&project, &one, attempt, higgs)?;
    if let Some(selected) = higgs {
        selected.verify(engine, render_preset(&project, &one), &voiced.engine)?;
    }
    voiced.comparison = sp::voted_comparison(&project, &b).cloned();
    let said = voiced.spoken_text.as_deref().filter(|s| s.chars().any(char::is_alphanumeric))
        .ok_or_else(|| t!("speech-fragment-context"))?;
    if samples.is_empty() || !samples.iter().all(|s| s.is_finite()) {
        return Err(t!("speech-fragment-empty"));
    }
    let (left, right) = prepared.range;
    let transcript = crate::speech::take_fix::replace_chars(&prepared.recorded, left, right, said)
        .ok_or_else(|| t!("speech-fragment-context"))?;
    // the source take's audio may already be accelerated: the fresh phrase must sound at the same pace beside it, and only
    // the rest of the configured cap is left to the fit below — a replacement of the whole take brings no history
    let already = if replaced_all { 1.0 } else { old.fit_stretch.max(1.0) };
    let x = decode(&context.audio.path)?;
    let sr = SR;
    if (x.len() as f64 - old.duration * sr as f64).abs() > 1.0 {
        return Err(t!("speech-fragment-stale"));
    }
    let piece = keep_edge_pauses(crate::audio::trim::trim_edges(&samples, SR).0, edge_lead, edge_tail, SR);
    // the source take was written at its engine tempo and then stretched: a phrase put beside the retained audio must get
    // both; a replacement of the whole take has no retained audio and starts from the normal tempo with a fresh fit
    let source_pace = if replaced_all { 1.0 } else { (old.native_speed.max(1.0) * already).max(1.0) };
    let piece = if source_pace > 1.0 + 1e-6 { at_rate(&piece, source_pace)? } else { piece };
    let edits = [crate::speech::take_fix::Edit::Revoice { sentence: 0, from: a, to: z }];
    let out = crate::speech::take_fix::splice(&x, sr, &edits, &BTreeMap::from([(0usize, piece)]));
    // a take trimmed at its edges keeps that trim: its ends move with the splice's length change; the trim the block has
    // now is taken under the commit lock, since another window may have moved the edges while the phrase was voiced
    let delta = out.len() as f64 / sr as f64 - x.len() as f64 / sr as f64;
    let fit_cut = crate::speech::take_fix::cut_after_splice(old.cut, a, z, z - a + delta, delta);
    // a longer phrase can take the block out of its cue: fit the take that comes out, measured over the part the trim
    // keeps rather than over the audio it hides
    let out_secs = out.len() as f64 / sr as f64;
    let clip = fit_cut.map_or(out_secs, |[a, z]| (z.min(out_secs) - a.max(0.0)).max(0.05));
    let fitted = fit_to_cue_clip(&project, &b, out, clip, already)?;
    let stretch = fitted.stretch;
    let out = fitted.samples;
    let file = format!("{id}-{}.flac", sp::new_id());
    let path = takes_dir(p, pid).join(&file);
    verify_higgs(higgs, &project, &b)?;
    write(&out, &path)?;
    let audio = take_audio(&path)?;
    let pending = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
        // the key names the text, voice, direction, engine and params the take was voiced with: any of them changed
        // meanwhile and this fragment is not the block's to overwrite
        let block = fresh.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        let current_key = prepared_identity(p, fresh, block, higgs)?.into_selected();
        if !fragment_on_same_take(block, &current_key, &origin_text, &old) || !same_selection(block, &b)
            || block.error != b.error || context != RepairContext::capture(p, pid, fresh, block, &old)?
            || take_audio(&path)? != audio {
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
        let cut = fit_cut.map(|[a, z]| [a / stretch, (z / stretch).min(duration)]);
        if cut.is_some_and(|[a, z]| a >= z) {
            return Err(t!("speech-fragment-no-words"));
        }
        let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        block.text = new_text.clone();
        let take = add_take(block, &old, file, audio.len, duration, key, transcript, &voiced, replaced_all)?;
        take.cut = cut;
        take.fit_stretch = already * fitted.stretch;
        if let Some(sp::TakeOrigin::Rendered { fit_stretch, .. }) = &mut take.origin {
            *fit_stretch = take.fit_stretch;
        }
        take.fit_lead = fitted.lead;
        take.fit_over = fitted.over;
        let previous = stx::written_pause(&old.text).inserted_s;
        let retained = (old.inserted_silence.unwrap_or(previous) - previous + stx::written_pause(&new_text).inserted_s).max(0.0);
        take.inserted_silence = Some(if replaced_all { stx::written_pause(&voiced_text).inserted_s } else { retained });
        take.spoken_lang.get_or_insert(one.lang);
        Ok(block.clone())
    });
    let pending = match pending {
        Ok(block) => block,
        Err(error) => {
            discard_audio(&audio).map_err(|e| format!("{error}; {e}"))?;
            return Err(error);
        }
    };
    let (n, kept, passed) = check_repair_with(p, pid, &b, &old, &pending, &context, &audio, higgs, check)?;
    Ok(json!({
        "mode": "fragment", "take": n, "active": kept, "adopted": kept == Some(n),
        "passed": passed, "from": a, "to": z,
    }))
}

fn append_repair(block: &mut Block, take: Take) {
    // A requested phrase replaces the script; automatic repair only offers an alternative to approved audio.
    if block.pinned.is_none() && (take.source == "fragment" || !sp::active_approved(block)) {
        block.active = Some(take.n);
        clear_review(block);
    }
    block.takes.push(take);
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
        && (candidate.source == "fragment" || !sp::active_approved(block)) {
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
    check_repair_with(p, pid, before, old, pending, context, audio, higgs, |n| {
        check_takes(p, pid, &BTreeMap::from([(before.id.clone(), vec![n])]), true, progress)
    })
}

fn check_repair_with(
    p: &SpeechPaths, pid: &str, before: &Block, old: &Take, pending: &Block,
    context: &RepairContext, audio: &TakeAudio, higgs: Option<&tts_host::RenderSnapshot>, check: impl FnOnce(u32) -> Result<Vec<String>, String>,
) -> Result<(u32, Option<u32>, bool), String> {
    let candidate = pending.takes.last().expect("appended repair");
    let verify = |project: &SpeechProject| {
        verify_higgs(higgs, project, before)?;
        pending_repair(p, project, before, old, pending)?;
        let block = project.blocks().find(|b| b.id == before.id).ok_or_else(|| t!("speech-fragment-edited"))?;
        if RepairContext::capture(p, pid, project, block, old)? != *context || take_audio(&audio.path)? != *audio {
            return Err(t!("speech-fragment-edited"));
        }
        Ok(())
    };
    let result = (|| {
        verify(&crate::speech::load(&p.workspace, pid)?)?;
        let failed = check(candidate.n)?;
        crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
            verify(fresh)?;
            let checked = fresh.blocks().find(|b| b.id == before.id)
                .and_then(|b| b.takes.iter().find(|t| t.n == candidate.n));
            if !checked.is_some_and(|take| take.qc.as_ref().is_some_and(|qc| qc.text_checked)) {
                return Err(t!("speech-fragment-edited"));
            }
            let (active, passed) = finish_repair(p, fresh, before, old, pending, true)?;
            verify_higgs(higgs, fresh, before)?;
            let passed = if candidate.source == "fragment" { passed } else { failed.is_empty() };
            Ok((candidate.n, active, passed))
        })
    })();
    let Err(error) = result else { return result };
    let undo = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
        if let Some(block) = fresh.block_mut(&before.id) {
            if block.text == pending.text && block.active == before.active && same_recording(block, old) {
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
    match undo.and_then(|unused| if unused { discard_audio(audio) } else { Ok(()) }) {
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
        pub(crate) fn assert_higgs_repair_conflict() {
            exercise("replace");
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
            if change == "select" {
                assert_eq!((b.active, b.pinned), (Some(2), Some(2)));
                assert_eq!(b.takes[1].cut, Some([0.4, 2.4]));
            } else {
                assert_eq!(b.takes.len(), 1);
                assert_eq!(b.active, Some(1));
                assert_eq!(b.text, if change == "edit" { "User edit." } else { &old.text });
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
        for change in ["delete", "edit", "approve", "select"] {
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
