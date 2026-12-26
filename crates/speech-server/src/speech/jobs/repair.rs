
fn repair_plan(p: &SpeechPaths, project: &SpeechProject, b: &Block, old: &Take, qc: &crate::audio::qc::Check) -> Result<(crate::speech::take_fix::Plan, Vec<String>), String> {
    let entries = dictionary(p, project);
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

/// A failed take of block `id` mended (`take_fix`): the sentences gone wrong voiced again alone and put in their place,
/// a tail or a gap cut, or the block voiced again whole when nothing can be mended in place. The new take is checked by
/// recognition and becomes the active one when it does better than the old.
pub fn fix_take(p: &SpeechPaths, pid: &str, id: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let mut source = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).cloned().ok_or_else(|| t!("speech-fix-no-take"))?;
    if source.text != b.text || source.key != block_key(p, &project, &b)? {
        return Err(t!("speech-fragment-stale"));
    }
    if !source.qc.as_ref().is_some_and(|c| c.text_checked) {
        check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![source.n])]), true, progress)?;
    }
    let project = crate::speech::load(&p.workspace, pid)?;
    let current = project.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let old = current.takes.iter().find(|t| t.n == source.n).cloned().ok_or_else(|| t!("speech-fix-no-take"))?;
    source.qc = old.qc.clone();
    if source != old || b.review != current.review || b.pinned != current.pinned
        || !fragment_on_same_take(current, &block_key(p, &project, current)?, &b.text, &old)
    {
        return Err(t!("speech-fragment-edited"));
    }
    let b = current;
    let qc = old.qc.clone().unwrap_or_default();
    if qc.ok() {
        mark_checked(p, pid, &[id.to_string()], &[])?;
        return Ok(json!({ "mode": "none", "take": old.n, "passed": true }));
    }
    let (plan, projected) = repair_plan(p, &project, b, &old, &qc)?;
    let pauses = stx::written_pause(&old.text);
    let (out, mut take) = if plan.whole || plan.edits.is_empty() {
        if speech_selection(p, &project, &[id.to_string()])?.render.is_empty() {
            return Err(t!("speech-block-silent"));
        }
        let attempt = b.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        let (samples, _, take) = synth_block(p, pid, &project, b, attempt)?;
        (samples, take)
    } else {
        let mut pieces = std::collections::BTreeMap::new();
        for e in &plan.edits {
            if let crate::speech::take_fix::Edit::Revoice { sentence, .. } = e {
                progress(json!({ "type": "progress", "stage": "speech_fix", "msg": t!("speech-fix-sentence", n = (*sentence + 1) as i64), "pct": 20 }));
                let mut one = b.clone();
                one.text = plan.sentences[*sentence].clone();
                one.lang = recorded_language(&project, b, &old);
                let (samples, _, voiced) = synth_block(p, pid, &project, &one, old.n)?;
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
        take.duration = out.len() as f64 / sr as f64;
        take.qc = None;
        take.cut = None;
        take.inserted_silence = Some(surviving_inserted(&old, pauses, &plan.edits));
        take.tidy = None;
        take.tidy_pauses = None;
        (out, take)
    };
    let n = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
        let current = fresh.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        let key = block_key(p, fresh, current)?;
        if !fragment_on_same_take(current, &key, &b.text, &old) || current.review != b.review || current.pinned != b.pinned {
            return Err(t!("speech-fragment-edited"));
        }
        let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        let n = block.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        let file = format!("{id}-{n}.flac");
        let path = takes_dir(p, pid).join(&file);
        write_flac(&out, &path)?;
        take.n = n;
        take.file = file;
        take.bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        take.key = key;
        take.source = "patch".into();
        take.created = sp::now();
        block.takes.push(take);
        if block.pinned.is_none() && !approved_take(block) {
            block.active = Some(n);
        }
        Ok(n)
    })?;
    let failed = check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![n])]), true, progress)?;
    let rank = |c: &crate::audio::qc::Check| (!c.ok(), c.wer, c.issues.len());
    let kept = crate::speech::edit(&p.workspace, pid, |fresh| {
        let block = fresh.block_mut(id)?;
        let new = block.takes.iter().find(|t| t.n == n).and_then(|t| t.qc.clone()).unwrap_or_default();
        if block.active == Some(n) && block.pinned.is_none() && !approved_take(block) && rank(&new) > rank(&qc) {
            block.active = Some(old.n);
        }
        Some(block.active)
    })?;
    if let Some(kept) = kept {
        let still = if kept == Some(n) { failed.clone() } else { vec![id.to_string()] };
        mark_checked(p, pid, &[id.to_string()], &still)?;
        let mode = if plan.whole || plan.edits.is_empty() { "whole" } else { "patch" };
        let sentences: Vec<usize> = plan.edits.iter().filter_map(|e| if let crate::speech::take_fix::Edit::Revoice { sentence, .. } = e { Some(sentence + 1) } else { None }).collect();
        let cuts = plan.edits.iter().filter(|e| matches!(e, crate::speech::take_fix::Edit::Cut { .. })).count();
        return Ok(json!({ "mode": mode, "take": n, "active": kept, "passed": failed.is_empty(), "sentences": sentences, "cuts": cuts }));
    }
    Err(t!("speech-no-block", id = id.to_string()))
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
fn effective_voice(p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<Option<String>, String> {
    let own = project.engine_of(b);
    if own == "google" {
        Ok(Some(crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?.voice))
    } else if own == "openrouter" {
        Ok(Some(crate::app::voice_synthesis::model_and_voice(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?.1))
    } else if crate::engines::is_cloud(own) {
        Ok(project.settings.cloud_values.iter().find(|(k, _)| k.to_lowercase().contains("voice")).and_then(|(_, v)| v.as_str()).map(str::to_string))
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
    let Some(rel) = suffix.chars().position(|c| c.is_alphanumeric()) else { return true };
    let after_new = from + phrase.chars().count();
    outgoing(text, to + rel) == outgoing(new_text, after_new + rel)
}

/// What a fragment takes from the block's preparation: the phrase to voice as the corrected block reads it, the prepared
/// words of the original block (what the check compared the take with, each with the source chars it stands for), and
/// where the phrase begins in the prepared original, whose delivery it inherits.
#[derive(Debug)]
struct PreparedFragment {
    spoken: String,
    words: Vec<crate::speech::take_fix::PreparedWord>,
    original: String,
    at: usize,
}

fn prepared_in_context(p: &SpeechPaths, project: &SpeechProject, b: &Block, old: &Take, from: usize, to: usize, new_text: &str) -> Result<PreparedFragment, String> {
    let stress = sp::stress_applies(project, b, &b.text);
    let entries = dictionary(p, project);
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
    if !old_full.starts_with(&head) || !old_full.ends_with(&tail) {
        return Err(t!("speech-fragment-context"));
    }
    if !full.starts_with(&head) || !full.ends_with(&tail) || full.len() < head.len() + tail.len() {
        return Err(t!("speech-fragment-context"));
    }
    // the retained words after the range must keep the delivery the prepared block gives them: a rule may bring a control
    // only the prepared text has
    if let Some(rel) = tail.chars().position(|c| c.is_alphanumeric()) {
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
    if old.spoken_text.as_ref().is_some_and(|words| *words != projected) {
        return Err(t!("speech-fragment-context"));
    }
    let words = crate::speech::take_fix::prepared_words(&projected, &old.text);
    // Delivery controls use offsets in the prepared script, not in the words left after removing remarks.
    let script = crate::speech::take_fix::prepared_words(&old_full, &b.text);
    let at = script
        .iter()
        .find(|w| w.end > from && w.start < to)
        .or_else(|| script.iter().find(|w| w.start >= to))
        .map(|w| w.at)
        .unwrap_or(0);
    Ok(PreparedFragment { spoken: full[head.len()..full.len() - tail.len()].to_string(), words, original: old_full, at })
}

/// Re-voices only the words of the char range `from..to` (Unicode scalar indices into the block's text) of block `id`:
/// `phrase` replaces those words of the text and is voiced in the block's voice and direction, then put in place of the
/// words it replaced in the active take, by the word times recognition heard. A range that cuts a word takes the whole
/// word. A take without those times is checked first; a take voiced for another text is refused; a better take becomes
/// the active one, otherwise the take in place keeps its text as well. A text or take changed meanwhile (another window,
/// an agent) is refused whole instead of overwritten.
pub fn revoice_range(p: &SpeechPaths, pid: &str, id: &str, from: usize, to: usize, phrase: &str, source: Option<&FragmentSource>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    // the job may have waited in the queue: a text or take changed since its window measured the range moves the chars
    if source.is_some_and(|s| s.text != b.text || s.take != b.active) {
        return Err(t!("speech-fragment-edited"));
    }
    if crate::speech::take_fix::replace_chars(&b.text, from, to, phrase).is_none() {
        return Err(t!("speech-fragment-bad-range"));
    }
    if phrase.trim().is_empty() {
        return Err(t!("speech-fragment-empty"));
    }
    // the take's audio goes word by word: a phrase that cuts through a word replaces the whole word
    let (from, to, phrase) = crate::speech::take_fix::whole_selection(&b.text, from, to, phrase);
    // the chars the offsets were measured on and the take they are put into: both must still be these at the commit
    let origin_text = b.text.clone();
    let was_review = b.review.clone();
    let old = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).cloned().ok_or_else(|| t!("speech-fragment-no-take"))?;
    let old_key = old.key.clone();
    if old.text != b.text || old_key != block_key(p, &project, &b)? {
        return Err(t!("speech-fragment-stale"));
    }
    if !old.qc.as_ref().is_some_and(|c| c.text_checked) || old.qc.as_ref().is_none_or(|c| c.timed.is_empty()) {
        progress(json!({ "type": "progress", "stage": "speech_fragment", "msg": t!("speech-fragment-checking"), "pct": 10 }));
        check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![old.n])]), true, progress)?;
    }
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let old = b.takes.iter().find(|t| t.n == old.n).cloned().ok_or_else(|| t!("speech-fragment-no-take"))?;
    // the re-check may have taken a moment: a text or take changed meanwhile would move the chars the phrase replaces
    if b.text != origin_text || b.active != Some(old.n) || old.key != old_key || old.text != origin_text || b.review != was_review {
        return Err(t!("speech-fragment-edited"));
    }
    let qc = old.qc.clone().unwrap_or_default();
    let new_text = crate::speech::take_fix::replace_chars(&b.text, from, to, &phrase).ok_or_else(|| t!("speech-fragment-bad-range"))?;
    // what the block's own preparation makes of these words: the prepared original is what the check compared the take
    // with, and the delivery in force there is what the phrase inherits
    let prepared = prepared_in_context(p, &project, &b, &old, from, to, &new_text)?;
    let (a, z) = match crate::speech::take_fix::span(&b.text, &prepared.words, &qc, old.duration, from, to) {
        crate::speech::take_fix::Span::Time(a, z) => (a, z),
        crate::speech::take_fix::Span::NoWords => return Err(t!("speech-fragment-no-words")),
        crate::speech::take_fix::Span::Shared => return Err(t!("speech-fragment-shared-word")),
    };
    // a selection of the whole take leaves none of its audio: the old guard flaws describe sound that is gone
    let replaced_all = a <= 0.01 && z >= old.duration - 0.01;
    progress(json!({ "type": "progress", "stage": "speech_fragment", "msg": t!("speech-fragment-voicing"), "pct": 35 }));
    let mut one = b.clone();
    one.text = new_text.clone();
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
    let attempt = b.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
    let (samples, _, voiced) = synth_block_spoken(p, pid, &project, &one, attempt, Some(&voiced_text))?;
    // the source take's audio may already be accelerated: the fresh phrase must sound at the same pace beside it, and only
    // the rest of the configured cap is left to the fit below — a replacement of the whole take brings no history
    let already = if replaced_all { 1.0 } else { old.fit_stretch.max(1.0) };
    let tmp = tempfile::Builder::new().prefix("fragment-").tempdir().map_err(|e| e.to_string())?;
    let wav = tmp.path().join("take.wav");
    crate::audio::media::extract_audio(&takes_dir(p, pid).join(&old.file), &wav, SR, 1)?;
    let (x, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    let piece = keep_edge_pauses(crate::audio::trim::trim_edges(&samples, SR).0, edge_lead, edge_tail, SR);
    // the source take was written at its engine tempo and then stretched: a phrase put beside the retained audio must get
    // both; a replacement of the whole take has no retained audio and starts from the normal tempo with a fresh fit
    let source_pace = if replaced_all { 1.0 } else { (old.native_speed.max(1.0) * already).max(1.0) };
    let piece = if source_pace > 1.0 + 1e-6 { at_rate(&piece, source_pace)? } else { piece };
    let piece_secs = piece.len() as f64 / sr as f64;
    let edits = [crate::speech::take_fix::Edit::Revoice { sentence: 0, from: a, to: z }];
    let out = crate::speech::take_fix::splice(&x, sr, &edits, &BTreeMap::from([(0usize, piece)]));
    // a take trimmed at its edges keeps that trim: its ends move with the splice's length change; the trim the block has
    // now is taken under the commit lock, since another window may have moved the edges while the phrase was voiced
    let delta = out.len() as f64 / sr as f64 - x.len() as f64 / sr as f64;
    let fit_cut = crate::speech::take_fix::cut_after_splice(old.cut, a, z, piece_secs, delta);
    // a longer phrase can take the block out of its cue: fit the take that comes out, measured over the part the trim
    // keeps rather than over the audio it hides
    let out_secs = out.len() as f64 / sr as f64;
    let clip = fit_cut.map_or(out_secs, |[a, z]| (z.min(out_secs) - a.max(0.0)).max(0.05));
    let fitted = fit_to_cue_clip(&project, &b, out, clip, already)?;
    let stretch = fitted.stretch;
    let out = fitted.samples;
    let n = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
        // the key names the text, voice, direction, engine and params the take was voiced with: any of them changed
        // meanwhile and this fragment is not the block's to overwrite
        let block = fresh.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        let current_key = block_key(p, fresh, block)?;
        if !fragment_on_same_take(block, &current_key, &origin_text, &old) || block.review != was_review || block.pinned != b.pinned {
            return Err(t!("speech-fragment-edited"));
        }
        // the key names the text: it is taken for the corrected phrase before the block holds it, so a take write that
        // fails leaves the block with the text and take it had
        let mut probe = block.clone();
        probe.text = new_text.clone();
        let key = block_key(p, fresh, &probe)?;
        // the trim the block has now: another window may have moved the take's edges while the phrase was voiced. The fit
        // above was measured over the trim the take had then, so a trim changed meanwhile is refused rather than saved
        // unfitted for the part the project now keeps
        if !trim_unchanged(block, &old) {
            return Err(t!("speech-fragment-edited"));
        }
        let cut = fit_cut.map(|[a, z]| [a / stretch, z / stretch]);
        let n = add_take(fresh, p, pid, id, &old, &out, sr, key, "fragment", new_text.clone(), Some(&voiced.flawed), !replaced_all)?;
        let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        block.text = new_text.clone();
        if let Some(take) = block.takes.iter_mut().find(|t| t.n == n) {
            take.cut = cut;
            take.fit_stretch = already * fitted.stretch;
            take.fit_lead = fitted.lead;
            take.fit_over = fitted.over;
            fresh_synthesis(take, &voiced, replaced_all);
        }
        // the candidate is active from this transaction: an approval of the old audio does not cover it, even when the
        // check that follows fails and the job ends in an error
        if block.active == Some(n) {
            block.review.clear();
        }
        Ok(n)
    })?;
    // a check that fails outright (a model cannot load, recognition errors) must not leave a pinned block with the corrected
    // script beside the original pinned take and its key: the source text comes back when the candidate never became active
    let failed = match check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![n])]), true, progress) {
        Ok(failed) => failed,
        Err(e) => {
            let _ = crate::speech::edit(&p.workspace, pid, |fresh| {
                if let Some(block) = fresh.block_mut(id) {
                    if block.active != Some(n) && block.text == new_text {
                        block.text = origin_text.clone();
                    }
                }
            });
            return Err(e);
        }
    };
    let rank = |c: &crate::audio::qc::Check| (!c.ok(), c.wer, c.issues.len());
    // the take the block sounds with after this job: what its saved (guard-marked) check says, not the raw check
    // `check_takes` names a failed block by, so a guard flaw keeps the fragment from passing
    let kept = crate::speech::edit(&p.workspace, pid, |fresh| {
        let block = fresh.block_mut(id)?;
        // the block was edited after this fragment was committed (another window, an agent): its text and active take
        // are not this job's to restore
        if block.text != new_text || !block.takes.iter().any(|t| t.n == n) {
            return Some((block.active, stayed_passed(block)));
        }
        let new = block.takes.iter().find(|t| t.n == n).and_then(|t| t.qc.clone()).unwrap_or_default();
        if block.active == Some(n) {
            if block.pinned.is_none() && rank(&new) > rank(&qc) {
                block.active = Some(old.n);
            }
            // the take in place keeps the text it was voiced for: a phrase whose take lost leaves no stale key behind
            if block.active != Some(n) {
                block.text = origin_text.clone();
            }
        } else if block.active == Some(old.n) {
            // a pinned take kept the block: the corrected phrase has no take of its own to carry its text
            block.text = origin_text.clone();
        }
        // anything else is another window's choice of a take made while the check ran: it is left as it is
        // a take just made has not been approved; the take retained keeps the approval it had
        if block.active == Some(n) {
            block.review.clear();
        } else if block.active == Some(old.n) {
            block.review = was_review.clone();
        }
        Some((block.active, stayed_passed(block)))
    })?;
    if let Some((kept, passed)) = kept {
        let still: Vec<String> = if passed { Vec::new() } else { vec![id.to_string()] };
        let _ = failed;
        mark_checked(p, pid, &[id.to_string()], &still)?;
        return Ok(json!({
            "mode": "fragment", "take": n, "active": kept, "adopted": kept == Some(n),
            "passed": passed, "from": a, "to": z,
        }));
    }
    Err(t!("speech-no-block", id = id.to_string()))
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
    block.takes.iter().find(|t| t.n == old.n).and_then(|t| t.cut) == old.cut
}

/// Whether the take the block sounds with passed its saved check — the guard-marked one `check_takes` writes, so a
/// defect the voicing guard reported keeps the take from counting as clean.
fn stayed_passed(block: &Block) -> bool {
    block.active.and_then(|k| block.takes.iter().find(|t| t.n == k)).and_then(|t| t.qc.clone()).unwrap_or_default().ok()
}

/// The take of the active one's sound with `out` written beside it: numbered, keyed for the text it was voiced for, made
/// active unless the block is pinned. `flawed` is the phrase's own defect list when the sound is a new one (the fragment's
/// phrase); its defects are added to the old take's, whose audio the take still carries — unless `inherit_flaws` is false
/// because the whole old take was replaced and none of its sound stays.
fn add_take(fresh: &mut SpeechProject, p: &SpeechPaths, pid: &str, id: &str, old: &Take, out: &[f32], sr: u32, key: String, source: &str, text: String, flawed: Option<&[String]>, inherit_flaws: bool) -> Result<u32, String> {
    let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let n = block.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
    let file = format!("{id}-{n}.flac");
    let path = takes_dir(p, pid).join(&file);
    write_flac(out, &path)?;
    let mut take = old.clone();
    take.n = n;
    take.file = file;
    take.duration = out.len() as f64 / sr as f64;
    take.bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    take.key = key;
    take.source = source.into();
    take.created = sp::now();
    take.qc = None;
    take.cut = None;
    take.tidy = None;
    take.native_speed = take.native_speed.max(1.0);
    // the take keeps the flaws of the audio it carries: the old take's samples stay beside the new phrase, whose own guard
    // defects are added to them; a replacement of the whole take carries none of the old sound
    if !inherit_flaws {
        take.flawed.clear();
    }
    if let Some(flawed) = flawed {
        for d in flawed {
            if !take.flawed.contains(d) {
                take.flawed.push(d.clone());
            }
        }
    }
    take.text = text;
    take.spoken_text = None;
    block.takes.push(take);
    if block.pinned.is_none() {
        block.active = Some(n);
    }
    Ok(n)
}

/// Write the synthesis the replacement phrase was made with onto the take that replaced the whole source: history and
/// repeat read the seed and the sampling here, and the old take's (or an imported recording's empty) values would lie.
fn fresh_synthesis(take: &mut Take, voiced: &Take, replaced_all: bool) {
    if !replaced_all {
        take.spoken_text = None;
        return;
    }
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
