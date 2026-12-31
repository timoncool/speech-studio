
/// Задача озвучки проекта: свой запрос, затем всё, что встало в очередь, пока она шла.
pub(super) fn synth(
    p: &SpeechPaths, pid: &str, mut scope: Scope, mut targets: SynthesisTargets, progress: &dyn Fn(Value),
) -> Result<Value, String> {
    if let Ok(mut q) = QUEUE.lock() {
        q.insert(pid.to_string(), Some(Vec::new()));
    }
    let mut conflict = false;
    let mut errors = Vec::new();
    let mut total = json!({ "done": 0, "failed": [], "skipped": 0, "qc_failed": [] });
    let result = loop {
        scope.submitted = targets;
        let result = synth_scope(p, pid, &scope, progress).map_err(|error| scope.diagnostic(p, error));
        match result {
            Ok(v) => {
                if v["done"] == 0 && v["failed"].as_array().is_some_and(|failures| !failures.is_empty()) {
                    errors.push(t!("speech-synth-all-failed", error = v["failed"][0]["error"].as_str().unwrap_or("").to_string()));
                }
                total["done"] = json!(total["done"].as_u64().unwrap_or(0) + v["done"].as_u64().unwrap_or(0));
                total["skipped"] = json!(total["skipped"].as_u64().unwrap_or(0) + v["skipped"].as_u64().unwrap_or(0));
                for k in ["failed", "qc_failed"] {
                    if let (Some(all), Some(more)) = (total[k].as_array().cloned(), v[k].as_array()) {
                        total[k] = json!(all.into_iter().chain(more.iter().cloned()).collect::<Vec<_>>());
                    }
                }
            }
            Err(e) if e == QUEUED_MODEL_CHANGED => conflict = true,
            Err(e) if e.starts_with(QUEUED_UNAVAILABLE) => errors.push(e[QUEUED_UNAVAILABLE.len()..].to_string()),
            Err(e) if e == crate::jobs::CANCELLED => break Err(e),
            // Independently checked orders share a job ID, not their preparation or QC failures.
            Err(e) if scope.selection.is_some() && !e.starts_with(crate::jobs::ENGINE_STUCK) => errors.push(e),
            Err(e) => {
                errors.insert(0, e);
                if conflict {
                    errors.push(t!("render-model-changed"));
                }
                break Err(errors.join("\n"));
            }
        }
        let next = QUEUE.lock().ok().and_then(|mut q| {
            let slot = q.get_mut(pid)?;
            let list = slot.as_mut()?;
            if list.is_empty() {
                *slot = None;
                None
            } else {
                Some(list.remove(0))
            }
        });
        match next {
            Some(item) => {
                #[cfg(test)]
                if let Some(change) = queued_selection_tests::BEFORE_NEXT.take() {
                    change();
                }
                (scope, targets) = (item.scope, item.targets);
            }
            None if !errors.is_empty() => {
                if conflict {
                    errors.push(t!("render-model-changed"));
                }
                break Err(errors.join("\n"));
            }
            None if conflict => break Err(t!("render-model-changed")),
            None => break Ok(total),
        }
    };
    if let Ok(mut q) = QUEUE.lock() {
        q.remove(pid);
    }
    result
}

/// The blocks `scope` voices, in order.
pub(crate) fn wanted(project: &SpeechProject, scope: &Scope) -> Vec<String> {
    let start = match &scope.from {
        Some(from) => match project.blocks().position(|b| &b.id == from) {
            Some(index) => index,
            None => return Vec::new(),
        },
        None => 0,
    };
    let selected = scope.ids.as_ref().map(|ids| ids.iter().collect::<std::collections::HashSet<_>>());
    project.blocks().skip(start)
        .filter(|b| scope.execution_text.as_ref().is_none_or(|plan| plan.contains_key(&b.id)))
        .filter(|b| selected.as_ref().is_none_or(|ids| ids.contains(&b.id)))
        .map(|b| b.id.clone())
        .collect()
}

struct SpeechSelection<'a> {
    render: Vec<(usize, &'a Block)>,
    silent: std::collections::HashSet<String>,
}

#[derive(PartialEq, Eq)]
enum SpeechTarget {
    Silent,
    Recording,
    Render,
}

fn silent_drama_target(b: &Block, active: Option<&Take>) -> SpeechTarget {
    // An existing recording can be exported even when there is nothing to render.
    if active.is_some_and(|take| take.source == "own") || sp::active_approved(b) {
        SpeechTarget::Recording
    } else {
        SpeechTarget::Silent
    }
}

fn speech_target(p: &SpeechPaths, project: &SpeechProject, b: &Block, compiled: &crate::text::pron_dict::Compiled) -> SpeechTarget {
    if b.hidden || sp::silent_for(project, b) {
        return SpeechTarget::Silent;
    }
    let engine = project.engine_of(b);
    if engine == crate::engines::models::DRAMA_TTS {
        let voice = project.voice_of(b);
        let opts = prep_opts(p, project, project.lang_of(b), engine, voice.as_deref(), &[], false);
        let draft = drama_draft(&b.text, &opts.rules(), compiled);
        let spoken = stx::projected_speech(&draft.prepared.text, &draft.lang, engine, false);
        if sp::says_nothing(&spoken) {
            let active = b.active.and_then(|n| b.takes.iter().find(|take| take.n == n));
            return silent_drama_target(b, active);
        }
    }
    SpeechTarget::Render
}

fn speech_selection<'a>(p: &SpeechPaths, project: &'a SpeechProject, ids: &[String]) -> Result<SpeechSelection<'a>, String> {
    let compiled = crate::text::pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    let selected: std::collections::HashSet<_> = ids.iter().collect();
    let mut render = Vec::new();
    let mut silent = std::collections::HashSet::new();
    for (index, b) in project.blocks().enumerate().filter(|(_, b)| selected.contains(&b.id)) {
        match speech_target(p, project, b, &compiled) {
            SpeechTarget::Silent => { silent.insert(b.id.clone()); }
            SpeechTarget::Recording => {}
            SpeechTarget::Render => render.push((index, b)),
        }
    }
    Ok(SpeechSelection { render, silent })
}

pub(crate) fn silent_ids(p: &SpeechPaths, project: &SpeechProject, ids: &[String]) -> Result<std::collections::HashSet<String>, String> {
    Ok(speech_selection(p, project, ids)?.silent)
}

fn auto_select(b: &Block) -> bool {
    b.pinned.is_none() && !sp::active_approved(b)
}

fn keep_approval(project: &SpeechProject, b: &Block, scope: &Scope) -> bool {
    scope.protects_approval(b, project.engine_of(b))
}

fn synthesis_candidates<'a>(p: &SpeechPaths, project: &'a SpeechProject, ids: &[String], scope: &Scope) -> Result<Vec<(usize, &'a Block)>, String> {
    let wanted = wanted(project, scope).into_iter().collect::<std::collections::HashSet<_>>();
    // A replacement engine can make an addressed block silent or approval-protected.
    if let Some(selection) = &scope.selection {
        for b in project.blocks().filter(|b| wanted.contains(&b.id)) {
            if selection.blocks.contains_key(&b.id) {
                selection.check_engine(project, b, scope)?;
            }
        }
    }
    let mut blocks = speech_selection(p, project, ids).or_else(|error| {
        if let Some(queued) = &scope.selection {
            crate::jobs::check_cancelled()?;
            let mut active = queued.execution_blocks(project, scope)?;
            active.retain(|(_, b)| queued.blocks.contains_key(&b.id));
            queued.verify(p, project, &active)?;
        }
        Err(error)
    })?.render;
    blocks.retain(|(_, b)| wanted.contains(&b.id) && !keep_approval(project, b, scope));
    if blocks.iter().any(|(_, b)| crate::engines::is_cloud(project.engine_of(b))) {
        // New cloud paragraphs need a voice for projection, but only spoken
        // paragraphs require a captured provider.
        let local: Vec<_> = blocks.iter().copied().filter(|(_, b)| !crate::engines::is_cloud(project.engine_of(b))).collect();
        if let Some(selection) = &scope.selection {
            selection.verify(p, project, &local)?;
        }
        let compiled = crate::text::pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
        let mut voices = BTreeMap::new();
        for &(_, b) in &blocks {
            let id = project.engine_of(b);
            if crate::engines::is_cloud(id) && !voices.contains_key(id) {
                let voice = effective_voice(p, project, b).or_else(|error| {
                    if let Some(selection) = &scope.selection {
                        selection.verify(p, project, &local)?;
                    }
                    Err(error)
                })?;
                voices.insert(id, voice);
            }
        }
        blocks.retain(|(_, b)| {
            let id = project.engine_of(b);
            let Some(voice) = voices.get(id) else { return true };
            let opts = prep_opts(p, project, project.lang_of(b), id, voice.as_deref(), &[], false);
            let draft = crate::text::prep::prepare_compiled(&b.text, &opts.rules(), &compiled);
            !sp::says_nothing(&stx::projected_speech(&draft.prepared.text, &draft.lang, id, false))
        });
    }
    if let Some(selection) = &scope.selection {
        if blocks.iter().any(|(_, b)| crate::engines::is_cloud(project.engine_of(b))) {
            selection.verify(p, project, &blocks)?;
        }
    }
    Ok(blocks)
}

fn needs_synthesis(project: &SpeechProject, b: &Block, key: &str, scope: &Scope) -> bool {
    match sp::status_for(project, b, key) {
        "skipped" => false,
        "ready" => scope.force && !keep_approval(project, b, scope),
        _ => true,
    }
}

fn planned_blocks<'a>(p: &SpeechPaths, project: &'a SpeechProject, ids: &[String], scope: &Scope) -> Result<Vec<(usize, &'a Block)>, String> {
    let candidates = synthesis_candidates(p, project, ids, scope)?;
    plan_candidates(p, project, &candidates, scope)
}

#[cfg(test)]
fn scope_keys(
    p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)], scope: &Scope,
) -> Result<BTreeMap<String, String>, String> {
    scope_keys_with_readiness(p, project, blocks, scope, None, KeyIdentity::into_render, None)
}

fn scope_keys_with_readiness(
    p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)], scope: &Scope,
    readiness_tag: Option<&str>, select: fn(KeyIdentity) -> String,
    higgs: Option<&tts_host::RenderSnapshot>,
) -> Result<BTreeMap<String, String>, String> {
    let mut batch = KeyBatch::prepared(p, project, higgs)?;
    if let Some(tag) = readiness_tag {
        batch.engines.insert("higgs".into(), tag.into());
    }
    blocks.iter().map(|&(_, b)| {
        let identity = match &scope.selection {
            Some(_) if readiness_tag.is_some() && project.engine_of(b) == "higgs" => batch.identity(b, None),
            Some(selection) => selection.identity(&mut batch, b)?,
            None => batch.identity(b, None),
        };
        Ok((b.id.clone(), select(identity)))
    }).collect()
}

fn plan_candidates<'a>(
    p: &SpeechPaths, project: &'a SpeechProject, candidates: &[(usize, &'a Block)], scope: &Scope,
) -> Result<Vec<(usize, &'a Block)>, String> {
    retain_needed(p, project, candidates.to_vec(), scope, None)
}

fn retain_needed<'a>(
    p: &SpeechPaths, project: &'a SpeechProject, mut blocks: Vec<(usize, &'a Block)>,
    scope: &Scope, higgs: Option<&tts_host::RenderSnapshot>,
) -> Result<Vec<(usize, &'a Block)>, String> {
    if let Some(selection) = &scope.selection {
        selection.verify(p, project, &blocks)?;
    }
    let readiness_tag = scope.selection.as_ref().and_then(|selection| selection.higgs_readiness_tag(p));
    let defer_key = |b: &Block| b.match_previous.is_some() || project.settings.continuation
        && project.engine_of(b) != VOXCPM && !crate::engines::is_cloud(project.engine_of(b))
        && !(scope.selection.is_some() && crate::engines::qwen_tts::is_engine(project.engine_of(b)))
        && !(readiness_tag.is_some() && project.engine_of(b) == "higgs");
    // A preceding take can change the continuation key before this block's turn.
    if !scope.force && blocks.iter().any(|(_, b)| b.active.is_some() && !defer_key(b)) {
        let keys = scope_keys_with_readiness(p, project, &blocks, scope, readiness_tag, KeyIdentity::into_selected, higgs)?;
        blocks.retain(|(_, b)| defer_key(b) || needs_synthesis(project, b, &keys[&b.id], scope));
    }
    if let Some(selection) = &scope.selection {
        selection.verify(p, project, &blocks)?;
        if !selection.custom_sources_available(project, &blocks) {
            return Err(custom_higgs_missing());
        }
    }
    Ok(blocks)
}

fn validate_order(p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)], takes: u32) -> Result<(), String> {
    if blocks.is_empty() {
        return Ok(());
    }
    crate::speech::validate(project)?;
    if !(1..=20).contains(&takes) {
        return Err(format!("takes per block {takes} is outside 1..20"));
    }
    let mut providers = BTreeMap::new();
    for &(_, b) in blocks {
        project.params_of(b).checked()?;
        last_attempt(b, takes)?;
        let id = project.engine_of(b);
        let engine = crate::engines::get(id).ok_or_else(|| t!("speech-engine-unknown", engine = id.to_string()))?;
        if !crate::engines::supports(&engine, project.lang_of(b)) {
            return Err(t!("speech-lang-unsupported", lang = project.lang_of(b).to_uppercase(), engine = engine.name.to_string()));
        }
        if crate::engines::is_cloud(id) && !providers.contains_key(id) {
            providers.insert(id, CloudVoice::resolve(p, project, id)?);
        }
    }
    Ok(())
}

struct ScopedSeed {
    previous: Option<u64>,
    thread_bound: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl ScopedSeed {
    fn enter(scope: &Scope) -> Self {
        Self {
            previous: REPEAT_SEED.replace(scope.seed),
            thread_bound: std::marker::PhantomData,
        }
    }
}

impl Drop for ScopedSeed {
    fn drop(&mut self) {
        REPEAT_SEED.set(self.previous);
    }
}

#[cfg(test)]
pub(super) fn preflight(
    p: &SpeechPaths, project: &SpeechProject, ids: &[String], scope: &Scope,
) -> Result<SynthesisTargets, (&'static str, String)> {
    checked_order(p, project, ids, scope).map(|(_, targets)| targets)
}

pub(super) fn checked_order(
    p: &SpeechPaths, project: &SpeechProject, ids: &[String], scope: &Scope,
) -> Result<(std::sync::Arc<QueuedSelection>, SynthesisTargets), (&'static str, String)> {
    let _pass = crate::voices::voxcpm_profile::render_pass();
    let _seed = ScopedSeed::enter(scope);
    let candidates = synthesis_candidates(p, project, ids, scope).map_err(|e| ("dictionary_error", e))?;
    let selection = QueuedSelection::capture_scope(p, project, &candidates, ids).map_err(|error| {
        if let Some(why) = unknown_voices(project, &candidates, &crate::voices::list(&p.voices_dir).0) {
            ("no_voice", why)
        } else {
            ("model_missing", present_selection_error(error))
        }
    })?;
    if candidates.iter().any(|(_, b)| project.voxcpm_adapter(b).is_some()) {
        let mut inputs = VoxInputs { book: Some(project), ..Default::default() };
        for (_, b) in candidates.iter().filter(|(_, b)| project.engine_of(b) == VOXCPM) {
            inputs.route(p, project, b).map_err(|e| ("model_missing", e))?;
        }
        selection.check_vox(inputs.source(p).map_err(|e| ("model_missing", e))?)
            .map_err(|e| ("model_missing", e))?;
    }
    let selection = std::sync::Arc::new(selection);
    let checked = Scope { selection: Some(selection.clone()), ..scope.clone() };
    let blocks = plan_candidates(p, project, &candidates, &checked).map_err(|e| {
        if e == QUEUED_MODEL_CHANGED || e.starts_with(QUEUED_UNAVAILABLE) {
            ("model_missing", present_selection_error(e))
        } else {
            ("dictionary_error", e)
        }
    })?;
    validate_order(p, project, &blocks, project.settings.qc.takes).map_err(|e| ("invalid_order", e))?;
    let readiness = missing_voice(p, project, &blocks)
        .or_else(|| unknown_voices(project, &blocks, &crate::voices::list(&p.voices_dir).0))
        .map(|e| ("no_voice", e))
        .or_else(|| engines_not_ready(p, project, &blocks, Some(&selection)));
    let targets = match readiness {
        Some(error) => Err(error),
        None => {
            // A ready Qwen continuation can become stale after the preceding take.
            if project.settings.continuation {
                let planned: std::collections::HashSet<_> = blocks.iter().map(|(_, b)| &b.id).collect();
                let submitted: Vec<_> = candidates.iter().copied()
                    .filter(|(_, b)| planned.contains(&b.id) || checked.can_defer(project, b)).collect();
                synthesis_targets(p, project, &submitted)
            } else {
                synthesis_targets(p, project, &blocks)
            }
        }
    };
    #[cfg(test)]
    if let Some(change) = queued_selection_tests::AFTER_READINESS.take() {
        change();
    }
    selection.verify(p, project, &candidates).map_err(|e| ("model_missing", present_selection_error(e)))?;
    let targets = targets?;
    // Only modes covered by a repair plan may be missing at submission.
    let installed: Vec<_> = blocks.iter().copied()
        .filter(|(_, b)| submitted_mode(&targets, &b.id).is_none()).collect();
    selection.ready(p, project, &installed).map_err(|e| ("model_missing", present_selection_error(e)))?;
    Ok((selection, targets))
}

/// Why the `wanted` blocks cannot be voiced for want of a voice: those whose engine speaks only a library voice and
/// who have none, by number and text; and what to do when the library has no voice to give them. None when every one
/// has a voice.
pub(crate) fn no_voice(p: &SpeechPaths, project: &SpeechProject, wanted: &[String]) -> Option<String> {
    match speech_selection(p, project, wanted) {
        Ok(selection) => missing_voice(p, project, &selection.render),
        Err(e) => Some(e),
    }
}

// Explicit matching takes its voice from the verified preceding recording, not
// from the role's library entry. Never accept a dangling or ineligible link.
fn previous_reference(project: &SpeechProject, b: &Block) -> bool {
    b.match_previous.is_some() && alignment::match_previous(project, b).is_ok()
}

fn missing_voice(p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)]) -> Option<String> {
    for &(_, b) in blocks {
        if project.engine_of(b) == VOXCPM && b.own_ref.as_ref().is_none_or(|r| r.file.is_empty()) {
            if let Some(name) = project.voice_of(b) {
                match crate::voices::lookup_audio(&p.voices_dir, &name) {
                    Ok(Some(_)) => {}
                    Ok(None) => return Some(t!("voice-missing", name = name)),
                    Err(error) => return Some(error),
                }
            }
        }
    }
    let silent: Vec<String> = blocks.iter()
        .filter(|(_, b)| !previous_reference(project, b))
        .filter(|(_, b)| project.engine_of(b) != VOXCPM || b.own_ref.as_ref().is_none_or(|r| r.file.is_empty()))
        .filter(|(_, b)| project.voice_of(b).is_none())
        .filter(|(_, b)| crate::engines::get(project.engine_of(b)).is_some_and(|e| e.needs_voice))
        .map(|(n, b)| format!("{} «{}»", n + 1, sp::visible_snippet(&b.text)))
        .collect();
    if silent.is_empty() {
        return incompatible_preset(project, blocks);
    }
    let mut blocks = silent.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
    if silent.len() > 10 {
        blocks.push_str(", …");
    }
    let library = crate::voices::list(&p.voices_dir).0;
    Some(if library.iter().any(|v| v.card.kind != "preset") { t!("speech-no-voice-blocks", blocks = blocks) } else { t!("speech-no-voice-library-empty", blocks = blocks) })
}

/// Why the engines of the `wanted` blocks cannot voice them here, told before voicing starts: a cloud engine without
/// its key or model, a local engine not downloaded, or the card chosen for it that it cannot run on. The code says what
/// it is (`no_key`, `no_model`, `model_missing`, `no_device`), the window opening the settings where it is mended (the
/// project's own for its cloud model). None when they
/// all can.
pub(crate) fn not_ready(p: &SpeechPaths, project: &SpeechProject, wanted: &[String]) -> Option<(&'static str, String)> {
    match speech_selection(p, project, wanted) {
        Ok(selection) => engines_not_ready(p, project, &selection.render, None).or_else(|| {
            let keys = mode_keys(p, project, &selection.render);
            crate::app::check_requirements(&p.repo_root, &p.models_root, &keys, crate::app::Readiness::Ready).err()
        }),
        Err(e) => Some(("dictionary_error", e)),
    }
}

#[cfg(test)]
#[path = "requirement_tests.rs"]
mod requirement_tests;

fn incompatible_preset(project: &SpeechProject, blocks: &[(usize, &Block)]) -> Option<String> {
    blocks.iter().find_map(|(_, block)| {
        let id = project.engine_of(block);
        if id != crate::engines::supertonic::ENGINE {
            return None;
        }
        let voice = project.voice_of(block)?;
        let engine = crate::engines::get(id)?;
        (!engine.presets.iter().any(|preset| preset.id == voice))
            .then(|| t!("speech-voice-not-preset", voice = voice.to_string(), engine = engine.name.to_string()))
    })
}

fn visit_modes(p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)], mut visit: impl FnMut(&Block, String)) {
    use crate::engines::{qwen_tts, supertonic};
    let mut quant = None;
    for &(_, b) in blocks {
        let engine = project.engine_of(b);
        let key = if engine == supertonic::ENGINE {
            engine.to_owned()
        } else if qwen_tts::is_engine(engine) {
            let voice = project.voice_of(b);
            let mode = if engine == qwen_tts::ENGINE_STRESS {
                "qwen-base-ru"
            } else if voice.is_none() || preset_of(engine, voice.as_deref()).is_some() {
                "qwen-custom"
            } else {
                "qwen-base"
            };
            let quant = quant.get_or_insert_with(|| crate::engines::models::qwen_quant(&p.models_root));
            format!("{mode}:{quant}")
        } else {
            continue;
        };
        visit(b, key);
    }
}

fn mode_keys(p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)]) -> Vec<String> {
    let mut keys = Vec::new();
    visit_modes(p, project, blocks, |_, key| {
        if !keys.contains(&key) { keys.push(key); }
    });
    keys
}

fn block_modes(p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)]) -> BTreeMap<String, String> {
    let mut assignments = BTreeMap::new();
    visit_modes(p, project, blocks, |b, key| {
        assignments.insert(b.id.clone(), key);
    });
    assignments
}

fn submitted_mode<'a>(plans: &'a [crate::app::SynthesisPlan], id: &String) -> Option<&'a String> {
    plans.iter().find(|plan| plan.submitted_blocks.binary_search(id).is_ok()).map(|plan| &plan.key)
}

fn unknown_voices(project: &SpeechProject, blocks: &[(usize, &Block)], library: &[crate::voices::Voice]) -> Option<String> {
    let unknown: Vec<String> = blocks.iter()
        .filter_map(|&(n, b)| {
            if project.engine_of(b) == VOXCPM || previous_reference(project, b) { return None; }
            let engine = crate::engines::get(project.engine_of(b))?;
            let voice = project.voice_of(b)?;
            let missing = engine.clone != "none" && !engine.presets.iter().any(|x| x.id == voice) && !library.iter().any(|x| x.name == voice);
            missing.then(|| format!("{} «{}» ({voice})", n + 1, sp::visible_snippet(&b.text)))
        })
        .collect();
    if unknown.is_empty() { return None; }
    let mut blocks = unknown.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
    if unknown.len() > 10 {
        blocks.push_str(", …");
    }
    Some(t!("speech-unknown-voice-blocks", blocks = blocks))
}

fn synthesis_targets(
    p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)],
) -> Result<SynthesisTargets, (&'static str, String)> {
    let mut keys = Vec::new();
    let mut assignments = BTreeMap::<String, Vec<String>>::new();
    visit_modes(p, project, blocks, |block, key| {
        assignments.entry(key.clone()).or_insert_with(|| {
            keys.push(key);
            Vec::new()
        }).push(block.id.clone());
    });
    let mut plans = crate::app::check_requirements(&p.repo_root, &p.models_root, &keys, crate::app::Readiness::Repairable)?;
    for plan in &mut plans {
        plan.submitted_blocks = assignments.remove(&plan.key).ok_or_else(|| ("model_missing", t!("render-model-changed")))?;
        plan.submitted_blocks.sort_unstable();
    }
    Ok(plans.into())
}

fn prepare_modes(
    p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)],
    ensure: impl FnOnce(&[String]) -> Result<Vec<crate::app::SynthesisPlan>, String>,
) -> Result<Vec<crate::app::SynthesisPlan>, String> {
    if let Some(error) = incompatible_preset(project, blocks) {
        return Err(error);
    }
    let keys = mode_keys(p, project, blocks);
    if !keys.is_empty() {
        crate::jobs::check_cancelled()?;
        let prepared = ensure(&keys)?;
        crate::jobs::check_cancelled()?;
        if keys != mode_keys(p, project, blocks) {
            return Err(t!("render-qwen-missing"));
        }
        crate::app::check_requirements(&p.repo_root, &p.models_root, &keys, crate::app::Readiness::Prepared(&prepared))
            .map_err(|(_, e)| e)?;
        return Ok(prepared);
    }
    Ok(Vec::new())
}

fn check_profiles(p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)]) -> Result<(), String> {
    let mut checked = std::collections::HashSet::new();
    for &(_, b) in blocks {
        if let Some(profile) = &project.params_of(b).model_profile {
            let engine = project.engine_of(b);
            if checked.insert(profile.model_key(engine)?) {
                crate::engines::profiles::synthesis::Session::capture(&p.repo_root, &p.models_root, engine, profile)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
impl SpeechPaths {
    pub(crate) fn profile_readiness(&self, project: &SpeechProject) -> Option<(&'static str, String)> {
        let blocks = project.blocks().enumerate().collect::<Vec<_>>();
        engines_not_ready(self, project, &blocks, None)
    }
}

fn engines_not_ready(
    p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)], selection: Option<&QueuedSelection>,
) -> Option<(&'static str, String)> {
    if blocks.is_empty() {
        return None;
    }
    if let Err(error) = check_profiles(p, project, blocks) {
        return Some(("model_missing", error));
    }
    let mut engines: Vec<&str> = Vec::new();
    let mut inputs = VoxInputs::default();
    for &(_, b) in blocks {
        if project.voxcpm_adapter(b).is_some() {
            if selection.is_none() {
                if let Err(error) = inputs.route(p, project, b) {
                    return Some(("model_missing", error));
                }
            }
            continue;
        }
        if project.params_of(b).model_profile.is_some() { continue; }
        if !engines.contains(&project.engine_of(b)) {
            engines.push(project.engine_of(b));
        }
    }
    engines.retain(|id| !crate::engines::qwen_tts::is_engine(id) && *id != crate::engines::supertonic::ENGINE);
    if engines.is_empty() { return None; }
    let window = crate::engines::for_window_at(&p.repo_root, &p.models_root);
    for id in engines {
        match id {
            "google" if crate::platform::credentials::google_api_key().is_none() => return Some(("no_key", t!("cloud-no-key", provider = "Google"))),
            "openrouter" if crate::engines::models::openrouter_key().is_none() => return Some(("no_key", t!("cloud-tts-no-key"))),
            "fal" | "runware" => {
                let provider = if id == "fal" { vs_providers::Provider::Fal } else { vs_providers::Provider::Runware };
                if crate::platform::credentials::provider_key(provider).is_none() {
                    return Some(("no_key", t!("cloud-no-key", provider = provider.as_str())));
                }
                if project.settings.cloud_model.trim().is_empty() {
                    return Some(("no_model", t!("cloud-no-model", provider = provider.as_str())));
                }
            }
            _ => {}
        }
        if let Some(why) = window.iter().find(|e| e.id == id).and_then(|e| e.unavailable.clone()) {
            if id == "higgs" {
                return Some(("model_missing", t!("render-higgs-model-missing", path = "Higgs GGUF")));
            }
            return Some(("model_missing", checked_diagnostic(p, id, why)));
        }
        // Repeated cloud dispatch checks must not hash the entire local GGUF.
        if id == VOXCPM && selection.is_none_or(|s| s.vox_source.get().is_none()) {
            let mut inputs = VoxInputs { book: Some(project), ..Default::default() };
            if let Err(error) = inputs.base(p) {
                return Some(("model_missing", checked_diagnostic(p, id, error)));
            }
            if let Some(selection) = selection {
                if let Err(error) = inputs.source(p).and_then(|source| selection.check_vox(source)) {
                    return Some(("model_missing", error));
                }
            }
        }
        if ["higgs", crate::engines::audio8::ENGINE, VOXCPM, "index_tts2"].contains(&id) {
            if let Err(e) = crate::engines::acpp::build_for(crate::engines::models::server_choice(&p.models_root, "tts_backend")) {
                return Some(("no_device", e));
            }
        }
    }
    None
}

fn render_prepared<T>(
    p: &SpeechPaths, keys: &[String], prepared: &[crate::app::SynthesisPlan],
    render: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let Some(key) = keys.first() else { return render() };
    let plan = prepared.iter().find(|plan| plan.key == *key).ok_or_else(|| t!("render-model-changed"))?;
    crate::app::check_requirements(&p.repo_root, &p.models_root, keys, crate::app::Readiness::Prepared(prepared))
        .map_err(|(_, e)| e)?;
    // Keep render_series' count and eligibility checks intact. The binding
    // is checked again inside each snapshot, before the engine can be opened.
    crate::engines::with_prepared(&p.repo_root, &p.models_root, plan, render)
}

fn required_components(
    p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)], scope: &Scope,
) -> Result<std::collections::BTreeSet<&'static str>, String> {
    use crate::engines::{acpp, audio8, qwen_tts, supertonic};
    let mut components = std::collections::BTreeSet::new();
    let mut devices = std::collections::HashSet::new();
    if blocks.iter().any(|(_, b)| project.engine_of(b) != VOXCPM && sp::stress_applies(project, b, &b.text)) {
        components.insert("onnxruntime");
        // V2 loads its pinned generations, not the flat legacy installation.
        if crate::engines::stress::selection(&p.models_root)?.is_none() {
            components.insert(crate::engines::stress::COMPONENT);
        }
    }
    for &(_, b) in blocks {
        let id = project.engine_of(b);
        if project.voxcpm_adapter(b).is_some() { continue; }
        if !RenderChoice::uses_settings(id) || submitted_mode(&scope.submitted, &b.id).is_some() {
            continue;
        }
        let (base, backend) = match &scope.selection {
            Some(selection) => {
                let choice = selection.choice(project, b)?;
                (choice.base_talker, choice.backend.ok_or_else(|| QUEUED_MODEL_CHANGED.to_string())?)
            }
            None => (RenderChoice::base_talker(project, b), crate::engines::models::server_choice(&p.models_root, "tts_backend")),
        };
        if !devices.insert((id, base, backend)) {
            continue;
        }
        let installed = match id {
            "higgs" => acpp::higgs_gguf(&p.models_root).is_file(),
            supertonic::ENGINE => supertonic::installed(&p.models_root),
            audio8::ENGINE => audio8::resolved(&p.repo_root, &p.models_root)?.is_file(),
            VOXCPM => true,
            #[cfg(speech_profile = "index_tail")]
            crate::engines::profiles::INDEX_MODEL => acpp::audio_snapshot(&p.repo_root)?
                .acquire(crate::engines::profiles::INDEX_PACKAGE).is_ok(),
            _ => qwen_tts::dir(&p.models_root).join(qwen_tts::CODEC).is_file(),
        };
        if !installed {
            continue;
        }
        let build = acpp::build_for(backend)?;
        if qwen_tts::is_engine(id) && !base {
            components.insert("qwen3-tts-engine");
            components.extend(qwen_tts::module_component(build));
        } else {
            components.insert(acpp::component(build));
        }
        components.extend(acpp::runtime_component(build));
    }
    Ok(components)
}

impl Scope {
    fn ensure_missing(
        &self, p: &SpeechPaths, required: &std::collections::BTreeSet<&'static str>, progress: &dyn Fn(Value),
    ) -> Result<bool, String> {
        let missing: Vec<_> = required.difference(&self.prepared_components).copied()
            .filter(|id| self.late_stress.get().is_none()
                || ![crate::engines::stress::COMPONENT, "onnxruntime"].contains(id))
            .collect();
        if missing.is_empty() {
            return Ok(false);
        }
        let stress = missing.contains(&crate::engines::stress::COMPONENT);
        let install = || crate::app::ensure_components(&p.repo_root, &missing, progress);
        #[cfg(test)]
        let install = || match queued_selection_tests::INSTALL.take() {
            Some(mock) => mock(&missing),
            None => install(),
        };
        install()?;
        if stress {
            self.late_stress.get_or_init(|| ());
        }
        Ok(true)
    }
}

struct PreparedScope {
    ids: std::collections::HashSet<String>,
    components: std::collections::BTreeSet<&'static str>,
    modes: Vec<crate::app::SynthesisPlan>,
    bindings: BTreeMap<String, String>,
}

fn prepare_scope(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, blocks: &[(usize, &Block)], used: &[&str],
    scope: &Scope, progress: &dyn Fn(Value),
) -> Result<PreparedScope, String> {
    if let Some(selection) = &scope.selection {
        selection.verify(p, project, blocks)?;
    }
    validate_order(p, project, blocks, project.settings.qc.takes)?;
    let mut inputs = VoxInputs { book: Some(project), ..Default::default() };
    for (_, b) in blocks.iter().filter(|(_, b)| project.engine_of(b) == VOXCPM) {
        inputs.route(p, project, b)?;
        if let Some(selection) = &scope.selection {
            selection.check_vox(inputs.source(p)?)?;
        }
    }
    if used.iter().any(|id| crate::engines::is_cloud(id)) {
        if let Some(selection) = &scope.selection {
            let installed: Vec<_> = blocks.iter().copied()
                .filter(|(_, b)| submitted_mode(&scope.submitted, &b.id).is_none()).collect();
            selection.require_local_engines(p, project, &installed)?;
        }
        if let Some((_, error)) = engines_not_ready(p, project, blocks, scope.selection.as_deref()) {
            return Err(format!("{QUEUED_UNAVAILABLE}{error}"));
        }
    } else {
        check_profiles(p, project, blocks)?;
    }
    // one error naming every block that cannot be voiced, before any model loads
    if let Some(e) = missing_voice(p, project, blocks) {
        return Err(e);
    }
    let library = crate::voices::list(&p.voices_dir).0;
    if let Some(error) = unknown_voices(project, blocks, &library) {
        return Err(error);
    }
    let bindings = block_modes(p, project, blocks);
    for (_, block) in blocks {
        if submitted_mode(&scope.submitted, &block.id) != bindings.get(&block.id) {
            return Err(QUEUED_MODEL_CHANGED.into());
        }
    }
    let install_modes = || prepare_modes(p, project, blocks, |keys| {
        crate::app::SynthesisPlan::ensure_matching(&p.repo_root, &p.models_root, keys, &scope.submitted, &|ev| progress(ev))
    });
    #[cfg(test)]
    let simulated = queued_selection_tests::PREPARE.take();
    #[cfg(test)]
    let install_modes = || if simulated.is_some() { Ok(scope.submitted.to_vec()) } else { install_modes() };
    let modes = install_modes()?;
    if let Some(selection) = &scope.selection {
        selection.verify(p, project, blocks)?;
        if used.iter().any(|id| crate::engines::is_cloud(id)) {
            selection.require_local_engines(p, project, blocks)?;
        }
    }
    // a library voice without its reference text is heard once here, before the takes' keys are made of that text
    let mut heard: Vec<String> = Vec::new();
    for &(_, b) in blocks.iter().filter(|(_, b)| b.match_previous.is_none() && b.own_ref.as_ref().is_none_or(|r| r.file.is_empty())) {
        if project.engine_of(b) == VOXCPM { continue; }
        let Some(voice) = project.voice_of(b) else { continue };
        let clones = crate::engines::get(project.engine_of(b)).is_some_and(|e| e.clone != "none" && !e.presets.iter().any(|x| x.id == voice));
        let untold = crate::voices::read_transcript(&p.voices_dir, &voice).is_none_or(|t| t.trim().is_empty());
        if clones && untold && !heard.contains(&voice) && library.iter().any(|x| x.name == voice) {
            let vp = crate::voices::VoicePaths { repo_root: p.repo_root.clone(), models_root: p.models_root.clone(), voices_dir: p.voices_dir.clone() };
            crate::voices::transcribe_in(&vp, &voice, project.lang_of(b), progress)?;
            heard.push(voice);
        }
    }
    #[cfg(test)]
    let simulated = simulated.map(|prepare| prepare()).transpose()?;
    let fresh;
    let mut eligible;
    let (project, blocks) = if let Some(selection) = &scope.selection {
        fresh = crate::speech::load(&p.workspace, pid)?;
        eligible = selection.execution_blocks(&fresh, scope)?;
        selection.verify(p, &fresh, &eligible)?;
        let preparing: std::collections::HashSet<_> = blocks.iter().map(|(_, b)| b.id.as_str()).collect();
        eligible.retain(|(_, b)| preparing.contains(b.id.as_str()));
        (&fresh, eligible.as_slice())
    } else {
        (project, blocks)
    };
    let required = required_components(p, project, blocks, scope)?;
    if let Some(selection) = &scope.selection {
        let latest = crate::speech::load(&p.workspace, pid)?;
        selection.verify(p, &latest, &selection.execution_blocks(&latest, scope)?)?;
    }
    let ids = blocks.iter().map(|(_, b)| b.id.clone()).collect();
    #[cfg(test)]
    if simulated.is_some() {
        return Ok(PreparedScope { ids, components: required, modes, bindings });
    }
    scope.ensure_missing(p, &required, progress)?;
    Ok(PreparedScope { ids, components: required, modes, bindings })
}

fn send_checked_batch(
    p: &SpeechPaths, pid: &str, scope: &Scope, send: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    crate::jobs::check_cancelled()?;
    if let Some(selection) = &scope.selection {
        let fresh = crate::speech::load(&p.workspace, pid)?;
        selection.verify_dispatch(p, &fresh, scope)?;
    }
    crate::jobs::check_cancelled()?;
    with_dispatch(p, pid, Some(scope), send)
}

fn prefetch_checked(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, blocks: &[(usize, &Block)],
    keys: &BTreeMap<String, String>, scope: &Scope, progress: &dyn Fn(Value),
) -> Result<take_origin::SynthesisSession, String> {
    let result = prefetch_order(p, pid, project, blocks, keys, scope, progress);
    if result.as_ref().is_err_and(|e| e == crate::jobs::CANCELLED || e.starts_with(crate::jobs::ENGINE_STUCK) || e == QUEUED_MODEL_CHANGED) {
        return result;
    }
    crate::jobs::check_cancelled()?;
    if let Some(queued) = &scope.selection {
        let fresh = crate::speech::load(&p.workspace, pid)?;
        queued.verify_dispatch(p, &fresh, scope)?;
    }
    result
}

fn prefetch_order(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, blocks: &[(usize, &Block)],
    keys: &BTreeMap<String, String>, scope: &Scope, progress: &dyn Fn(Value),
) -> Result<take_origin::SynthesisSession, String> {
    crate::jobs::check_cancelled()?;
    let takes = project.settings.qc.takes;
    let planned: BTreeMap<_, _> = blocks.iter().filter(|(_, b)| project.engine_of(b) == "google")
        .map(|&(_, b)| (b.id.as_str(), b)).collect();
    let fresh = crate::speech::load(&p.workspace, pid)?;
    let project = &fresh;
    if let Some(selection) = &scope.selection {
        selection.verify_dispatch(p, project, scope)?;
    }
    // Filter before stress preparation: obsolete paragraphs may no longer
    // have their language components installed.
    let ids: Vec<_> = planned.values().map(|b| b.id.clone()).collect();
    let mut blocks = synthesis_candidates(p, project, &ids, scope)?;
    blocks.retain(|(_, b)| project.engine_of(b) == "google" && unchanged_series(b, planned[b.id.as_str()]));
    if blocks.is_empty() {
        return Ok(Default::default());
    }
    let selected = blocks.iter().map(|(_, b)| b.id.as_str()).collect();
    let identities = job_identities(p, project, &selected)?;
    blocks.retain(|(_, b)| {
        let identity = &identities[&b.id];
        keys[&b.id] == identity.render && needs_synthesis(project, b, identity.selected(), scope)
    });
    if blocks.is_empty() {
        return Ok(Default::default());
    }
    validate_order(p, project, &blocks, takes)?;
    scope.ensure_missing(p, &required_components(p, project, &blocks, scope)?, progress)?;
    let g = crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?;
    let entries = checked_dictionary(p, project)?;
    let mut phrases = Vec::new();
    for (_, b) in blocks {
        crate::jobs::check_cancelled()?;
        let stress = sp::stress_applies(project, b, &b.text);
        let opts = prep_opts(p, project, project.lang_of(b), "google", Some(g.voice.as_str()), &entries, stress);
        let prepared = preparation::prepare(&b.text, &opts).map_err(|e| t!("stress-failed", detail = e))?;
        let lang = crate::text::prep::block_lang(&b.text, project.lang_of(b));
        let first = last_attempt(b, 1)?;
        let last = last_attempt(b, takes)?;
        for piece in stx::pieces(&prepared.text) {
            let Piece::Say(text) = piece else { continue };
            let say = cloud_say(&text, &lang, "google");
            if !say.trim().is_empty() {
                for n in first..=last {
                    phrases.push((b, crate::app::google::Want { text: say.clone(), style: b.direction.trim().to_string(), n }));
                }
            }
        }
    }
    let dir = p.workspace.join(pid);
    loop {
        crate::jobs::check_cancelled()?;
        let revision = crate::app::project_revision_at(&dir)?;
        let order = phrases.iter().map(|(block, want)| (*block, crate::app::google::Want {
            text: want.text.clone(), style: want.style.clone(), n: want.n,
        })).collect();
        let mut obsolete = false;
        let mut series = take_origin::SynthesisSession::default();
        let dispatched = dispatch_prefetch(p, pid, scope, keys, order, |wants| {
            #[cfg(test)]
            if let Some(change) = queued_selection_tests::AFTER_ORDER.take() {
                change();
            }
            send_checked_batch(p, pid, scope, || {
                // Rebuild both the deduplicated wants and the dispatched IDs together.
                if crate::app::project_revision_at(&dir)? != revision {
                    obsolete = true;
                    return Ok(());
                }
                series.prefetch(&dir, &g.model, &g.voice, wants, |dir, _written| {
                    #[cfg(test)]
                    if let Some(send) = cloud_order_tests::PREFETCH.take() {
                        return send(dir, &g.voice, wants, _written);
                    }
                    crate::app::google::prefetch(&p.repo_root, &p.models_root, dir, pid, &g, wants, progress).map(|_| ())
                })
            })
        })?;
        if !obsolete {
            return Ok(series.dispatched(dispatched));
        }
    }
}

impl Scope {
    fn can_defer(&self, project: &SpeechProject, b: &Block) -> bool {
        project.settings.continuation && self.selection.is_some()
            && (project.engine_of(b) == "higgs" || crate::engines::qwen_tts::is_engine(project.engine_of(b)))
            && b.own_ref.as_ref().is_none_or(|r| r.file.is_empty())
    }

    fn execution_plan<'a>(
        &mut self, project: &SpeechProject, candidates: &[(usize, &'a Block)], blocks: &[(usize, &'a Block)],
    ) -> BTreeMap<&'a str, &'a Block> {
        let mut plan: BTreeMap<_, _> = blocks.iter().map(|&(_, b)| (b.id.as_str(), b)).collect();
        self.deferred.clear();
        // Even an unselected source can change manually while another voice renders.
        if project.settings.continuation && self.selection.is_some() {
            for &(_, b) in candidates {
                if !plan.contains_key(b.id.as_str()) && self.can_defer(project, b) {
                    self.deferred.insert(b.id.clone());
                    plan.insert(b.id.as_str(), b);
                }
            }
        }
        self.execution_text = Some(std::sync::Arc::new(plan.values().map(|b| (b.id.clone(), b.text.clone())).collect()));
        plan
    }

    fn diagnostic(&self, p: &SpeechPaths, error: String) -> String {
        if self.selection.is_some() {
            checked_diagnostic(p, "", error)
        } else {
            error
        }
    }

    // Do not depend on dictionary compilation to distinguish a changed selection
    // from a failure in planning, rendering or quality checks.
    fn reconcile_error(&self, p: &SpeechPaths, pid: &str, error: String) -> String {
        let Some(queued) = &self.selection else { return error };
        if model_conflict(&error) {
            return QUEUED_MODEL_CHANGED.into();
        }
        if error == QUEUED_MODEL_CHANGED || error == crate::jobs::CANCELLED || error.starts_with(crate::jobs::ENGINE_STUCK) {
            return error;
        }
        if let Err(cancelled) = crate::jobs::check_cancelled() {
            return cancelled;
        }
        let Ok(fresh) = crate::speech::load(&p.workspace, pid) else { return error };
        let check = queued.execution_blocks(&fresh, self).and_then(|mut blocks| {
            if self.execution_text.is_none() {
                blocks.retain(|(_, b)| queued.blocks.contains_key(&b.id));
            }
            queued.verify(p, &fresh, &blocks)
        });
        match check {
            Ok(()) => error,
            Err(conflict) => conflict,
        }
    }
}

fn synth_scope(p: &SpeechPaths, pid: &str, scope: &Scope, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let _pass = crate::voices::voxcpm_profile::render_pass();
    let mut execution = scope.clone();
    execute_scope(p, pid, &mut execution, progress).map_err(|error| execution.reconcile_error(p, pid, error))
}

fn execute_scope(p: &SpeechPaths, pid: &str, scope: &mut Scope, progress: &dyn Fn(Value)) -> Result<Value, String> {
    crate::jobs::check_cancelled()?;
    let _seed = ScopedSeed::enter(scope);
    let project = crate::speech::load(&p.workspace, pid)?;
    let qc = project.settings.qc.clone();
    let wanted = wanted(&project, scope);
    let candidates = synthesis_candidates(p, &project, &wanted, scope)?;
    let higgs_plan = candidates.iter().find(|(_, b)| project.engine_of(b) == "higgs").and_then(|(_, b)| {
        if let Some(selection) = &scope.selection {
            if selection.custom_higgs().is_some() {
                if let Some(snapshot) = selection.captured_higgs() {
                    return Some(Ok(snapshot.clone()));
                }
            }
            if selection.higgs_readiness_tag(p).is_some() {
                return None;
            }
        }
        plan_higgs(p, &project, b)
    });
    let selected = higgs_plan.as_ref().and_then(|plan| plan.as_ref().ok());
    let blocks = retain_needed(p, &project, candidates.clone(), scope, selected)?;
    let mut skipped = wanted.len() - blocks.len();
    if blocks.is_empty() {
        crate::jobs::check_cancelled()?;
        return Ok(json!({ "done": 0, "failed": [], "skipped": skipped, "qc_failed": [] }));
    }
    let mut used: Vec<&str> = Vec::new();
    for &(_, b) in &blocks {
        if !used.contains(&project.engine_of(b)) {
            used.push(project.engine_of(b));
        }
    }
    let planned = scope.execution_plan(&project, &candidates, &blocks);
    skipped -= scope.deferred.len();
    let preparation = prepare_scope(p, pid, &project, &blocks, &used, scope, progress);
    if !preparation.as_ref().is_err_and(|e| e == crate::jobs::CANCELLED || e.starts_with(crate::jobs::ENGINE_STUCK)) {
        if let Some(selection) = &scope.selection {
            crate::jobs::check_cancelled()?;
            selection.verify_dispatch(p, &crate::speech::load(&p.workspace, pid)?, scope)?;
        }
    }
    let PreparedScope { ids: prepared, components, mut modes, mut bindings } = preparation?;
    scope.prepared_components = components;
    // Only installations after the initial keys are established can
    // account for a missing stress fingerprint in those keys.
    scope.late_stress.take();
    let initial_keys = if project.settings.continuation && !used.contains(&VOXCPM) && !used.iter().any(|id| crate::engines::is_cloud(id)) {
        Ok(BTreeMap::new())
    } else {
        scope_keys_with_readiness(p, &project, &blocks, scope, None, KeyIdentity::into_render, selected)
    };
    if let Some(selection) = &scope.selection {
        if used.iter().any(|id| crate::engines::is_cloud(id)) {
            selection.verify_dispatch(p, &crate::speech::load(&p.workspace, pid)?, scope)?;
        } else {
            let fresh = crate::speech::load(&p.workspace, pid)?;
            let mut current = selection.execution_blocks(&fresh, scope)?;
            selection.verify(p, &fresh, &current)?;
            current.retain(|(_, b)| !scope.deferred.contains(&b.id));
            selection.verify_snapshots(p, &fresh, &current, false, &modes)?;
        }
    }
    let initial_keys = initial_keys?;
    let dispatched = if used.contains(&"google") && scope.selection.is_some() {
        prefetch_checked(p, pid, &project, &blocks, &initial_keys, scope, progress)?
    } else if used.contains(&"google") {
        prefetch_series(p, pid, &wanted, scope, qc.takes, progress, Some((&planned, &initial_keys)))?
    } else {
        Default::default()
    };
    let checking = qc.asr_check || qc.takes > 1 || qc.similarity || !qc.heuristics.is_empty();
    let mut failed = Vec::new();
    let mut made: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let total = wanted.len();
    let mut series = BTreeMap::new();
    let mut checked_count = 0;
    let mut qc_failed = Vec::new();
    for (i, id) in wanted.iter().enumerate() {
        let Some(before) = planned.get(id.as_str()) else { continue };
        crate::jobs::check_cancelled()?;
        if checking {
            if let Some(link) = &before.match_previous {
                if let Some(numbers) = made.remove(&link.source) {
                    // Resolve only after QC has selected the final take, including a possible retry.
                    let mut source = BTreeMap::from([(link.source.clone(), numbers)]);
                    checked_count += 1;
                    qc_failed.extend(finish_series(p, pid, &mut source, progress, &mut series, scope, &bindings, &modes)?);
                    if qc_failed.contains(&link.source) {
                        skipped += 1;
                        continue;
                    }
                }
            }
        }
        let current = crate::speech::load(&p.workspace, pid)?;
        if let Some(selection) = &scope.selection {
            selection.verify(p, &current, &selection.execution_blocks(&current, scope)?)?;
        }
        let deferred = scope.deferred.remove(id);
        if deferred {
            if let Some(plan) = &mut scope.execution_text {
                std::sync::Arc::make_mut(plan).remove(id);
            }
        }
        if project.engine_of(before) == "google" && !dispatched.contains(id) {
            skipped += 1;
            continue;
        }
        let Some(addressed) = current.blocks().find(|b| &b.id == id && scope.includes(&current, b)) else {
            skipped += 1;
            continue;
        };
        if let Some(selection) = &scope.selection {
            selection.check_engine(&current, addressed, scope)?;
        }
        if addressed.hidden || sp::says_nothing(&addressed.text) || keep_approval(&current, addressed, scope) {
            skipped += 1;
            continue;
        }
        let Some((_, b)) = speech_selection(p, &current, std::slice::from_ref(id))?.render.pop() else {
            skipped += 1;
            continue;
        };
        if !unchanged_series(b, before) || current.engine_of(b) != project.engine_of(before) || b.match_previous != before.match_previous {
            skipped += 1;
            continue;
        }
        let mut higgs = if current.engine_of(b) == "higgs" { higgs_plan.clone() } else { None };
        if let Some(Err(error)) = &higgs {
            if error == crate::jobs::CANCELLED || error.starts_with(crate::jobs::ENGINE_STUCK) {
                return Err(error.clone());
            }
            if model_conflict(error) {
                if scope.selection.is_some() {
                    return Err(QUEUED_MODEL_CHANGED.into());
                }
                failed.push(json!({ "block": id, "error": error }));
                continue;
            }
            // A missing checkpoint may have been installed during preparation.
            if scope.selection.is_some() {
                higgs = plan_higgs(p, &current, b);
            }
        }
        let observed = higgs.as_ref().and_then(|plan| plan.as_ref().ok());
        let identity = match &scope.selection {
            Some(selection) if observed.is_none() && deferred && current.engine_of(b) == "higgs" => {
                let mut batch = KeyBatch::new(p, &current)?;
                if let Some(tag) = selection.higgs_readiness_tag(p) {
                    batch.engines.insert("higgs".into(), tag.into());
                    batch.identity(b, None)
                } else {
                    selection.identity(&mut batch, b)?
                }
            }
            Some(selection) if observed.is_none() => selection.identity(&mut KeyBatch::new(p, &current)?, b)?,
            _ => match prepared_identity(p, &current, b, observed) {
                Err(error) if scope.selection.is_none() && observed.is_some() && model_conflict(&error) => {
                    failed.push(json!({ "block": id, "error": error }));
                    continue;
                }
                result => result?,
            },
        };
        let mut key = identity.render.clone();
        let mut changed_key = b.match_previous.is_none() && (!project.settings.continuation || current.engine_of(b) == VOXCPM || crate::engines::is_cloud(current.engine_of(b)))
            && key != initial_keys[id];
        if changed_key && scope.late_stress.get().is_some() && sp::stress_applies(&current, b, &b.text) {
            // A preceding paragraph may have installed RUAccent after planning.
            // Compare all other inputs with the original, model-less key.
            if let Some(selection) = &scope.selection {
                let mut batch = KeyBatch::prepared(p, &current, observed)?;
                batch.stress_model.set(None).expect("new key batch");
                changed_key = selection.identity(&mut batch, b)?.render != initial_keys[id];
            }
        }
        let stale_audio = alignment::SourceRead::default().stale(p, pid, &current, b, identity.selected());
        if changed_key
            || (!stale_audio && !needs_synthesis(&current, b, identity.selected(), scope))
        {
            if let Some(selection) = &scope.selection {
                let mut active = selection.execution_blocks(&current, scope)?;
                if deferred {
                    active.push((i, b));
                }
                selection.verify(p, &current, &active)?;
            }
            skipped += 1;
            continue;
        }
        if !prepared.contains(id) && !dispatched.contains(id) {
            if let Some(selection) = &scope.selection {
                selection.verify(p, &current, &[(i, b)])?;
                if submitted_mode(&scope.submitted, id).is_none() {
                    selection.require_local_engines(p, &current, &[(i, b)])?;
                }
                if let Some(plan) = &mut scope.execution_text {
                    std::sync::Arc::make_mut(plan).insert(id.clone(), b.text.clone());
                }
                let extra = prepare_scope(p, pid, &current, &[(i, b)], &[current.engine_of(b)], scope, progress)?;
                scope.prepared_components.extend(extra.components);
                modes.extend(extra.modes);
                bindings.extend(extra.bindings);
                crate::jobs::check_cancelled()?;
                let fresh = crate::speech::load(&p.workspace, pid)?;
                selection.verify_dispatch(p, &fresh, scope)?;
                if !extra.ids.contains(id) {
                    skipped += 1;
                    continue;
                }
                // Reference transcription can change the key during preparation.
                key = selection.identity(&mut KeyBatch::prepared(p, &current, observed)?, b)?.into_render();
            }
        }
        if mode_keys(p, &current, &[(i, b)]).first() != submitted_mode(&scope.submitted, id) {
            return Err(QUEUED_MODEL_CHANGED.into());
        }
        series.insert(id.clone(), RenderSeries { block: b.clone(), key, higgs });
        progress(json!({ "type": "progress", "stage": "speech_synth", "msg": t!("speech-synth-block", n = (i + 1) as i64, total = total as i64, text = sp::visible_snippet(&b.text)), "pct": (i * 100 / total.max(1)) as i64 }));
        let source = if qc.takes > 1 { "multitake" } else { "synth" };
        // render_series rechecks the metadata key, which cannot see a byte-only replacement.
        let refresh = stale_audio.then(|| Scope { force: true, ..scope.clone() });
        let render_scope = refresh.as_ref().unwrap_or(scope);
        match render_prepared(p, bindings.get(id).map(std::slice::from_ref).unwrap_or_default(), &modes, || {
            render_series(p, pid, id, qc.takes, source, progress, Some(render_scope), &mut series)
        }).map_err(|error| scope.reconcile_error(p, pid, error)) {
            Ok(ns) if ns.is_empty() => skipped += 1,
            Ok(ns) => {
                made.insert(id.clone(), ns);
            }
            Err(e) if e.starts_with(crate::jobs::ENGINE_STUCK) || e == crate::jobs::CANCELLED => return Err(e),
            Err(e) if e == QUEUED_MODEL_CHANGED || e.starts_with(QUEUED_UNAVAILABLE) => return Err(e),
            Err(e) => failed.push(json!({ "block": id, "error": scope.diagnostic(p, e) })),
        }
    }
    crate::jobs::check_cancelled()?;
    let done = made.len() + checked_count;
    if checking && !made.is_empty() {
        qc_failed.extend(finish_series(p, pid, &mut made, progress, &mut series, scope, &bindings, &modes)?);
    }
    crate::jobs::check_cancelled()?;
    Ok(json!({ "done": done, "failed": failed, "skipped": skipped, "qc_failed": qc_failed }))
}

fn finish_series(
    p: &SpeechPaths, pid: &str, made: &mut BTreeMap<String, Vec<u32>>, progress: &dyn Fn(Value),
    series: &mut BTreeMap<String, RenderSeries>, scope: &Scope, bindings: &BTreeMap<String, String>,
    modes: &[crate::app::SynthesisPlan],
) -> Result<Vec<String>, String> {
    let checked = load_for_checks(p, pid)?;
    let mut qc_failed = check_series(p, pid, &checked, made, progress, Some(series), scope)?;
    let mut unresolved = Vec::new();
    if !qc_failed.is_empty() {
        let again = retry_failed_series(&checked.0, scope, &qc_failed, series, |id, states| {
            render_prepared(p, bindings.get(id).map(std::slice::from_ref).unwrap_or_default(), modes, || {
                render_series(p, pid, id, 1, "retry", progress, Some(scope), states)
            })
                .map_err(|error| scope.reconcile_error(p, pid, error))
                .map_err(|error| scope.diagnostic(p, error))
        })?;
        unresolved = again.recheck(p, pid, &mut qc_failed, progress, series, scope)?;
    }
    if !qc_failed.is_empty() {
        qc_failed = publish_series_failures(p, pid, qc_failed, series)?;
    }
    qc_failed.extend(unresolved);
    Ok(qc_failed)
}

fn publish_series_failures(
    p: &SpeechPaths, pid: &str, failed: Vec<String>, series: &BTreeMap<String, RenderSeries>,
) -> Result<Vec<String>, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let present: BTreeMap<_, _> = project.blocks().map(|b| (b.id.as_str(), b)).collect();
    let (known, missing): (Vec<_>, Vec<_>) = failed.into_iter().partition(|id| {
        let Some(state) = series.get(id) else { return false };
        let Some(current) = present.get(id.as_str()) else { return false };
        state.block.takes.iter().find(|take| Some(take.n) == state.block.active)
            .is_some_and(|take| same_recording(current, take))
    });
    let mut report: Vec<_> = speech_selection(p, &project, &known)?.render.into_iter()
        .filter(|(_, b)| auto_select(b) && same_selection(b, &series[&b.id].block))
        .map(|(_, b)| b.id.clone()).collect();
    if !report.is_empty() {
        mark_checked_for(p, pid, &report, &report, Some(&project))?;
    }
    report.extend(missing);
    Ok(report)
}

#[derive(Default)]
struct QcRetries {
    made: BTreeMap<String, Vec<u32>>,
    discarded: std::collections::HashSet<String>,
}

impl QcRetries {
    fn recheck(
        &self, p: &SpeechPaths, pid: &str, failed: &mut Vec<String>, progress: &dyn Fn(Value),
        series: &mut BTreeMap<String, RenderSeries>, scope: &Scope,
    ) -> Result<Vec<String>, String> {
        let mut unresolved = Vec::new();
        // Only a published verdict on the new take can clear or renew the original failure.
        let mut eligible = self.made.clone();
        let rejected = if eligible.is_empty() {
            Vec::new()
        } else {
            let project = load_for_checks(p, pid)?;
            // Synthesis can prefill QC with guard defects. Only publish_checks refreshes
            // this in-memory copy after ranking; the raw verdict is in rejected.
            for (id, numbers) in &eligible {
                if let Some(state) = series.get_mut(id) {
                    for take in state.block.takes.iter_mut().filter(|t| numbers.contains(&t.n)) {
                        take.qc = None;
                    }
                }
            }
            check_series(p, pid, &project, &mut eligible, progress, Some(series), scope)?
        };
        let rejected: std::collections::HashSet<_> = rejected.into_iter().collect();
        failed.retain(|id| {
            if self.discarded.contains(id) {
                unresolved.push(id.clone());
                return false;
            }
            let Some(numbers) = self.made.get(id) else { return true };
            if rejected.contains(id) {
                return true;
            }
            let published = eligible.contains_key(id) && series.get(id).is_some_and(|state| {
                state.block.takes.iter().any(|take| numbers.contains(&take.n) && take.qc.is_some())
            });
            if !published {
                unresolved.push(id.clone());
            }
            false
        });
        Ok(unresolved)
    }
}

fn retry_failed_series(
    project: &SpeechProject, scope: &Scope, failed: &[String],
    series: &mut BTreeMap<String, RenderSeries>,
    mut render: impl FnMut(&str, &mut BTreeMap<String, RenderSeries>) -> Result<Vec<u32>, String>,
) -> Result<QcRetries, String> {
    let mut again = QcRetries::default();
    if scope.seed.is_some() {
        return Ok(again);
    }
    for id in failed {
        if series.get(id).is_some_and(|checked| project.params_of(&checked.block).seed_mode != "fixed") {
            match render(id, series) {
                Ok(ns) if !ns.is_empty() => {
                    again.made.insert(id.clone(), ns);
                }
                Ok(_) => {
                    again.discarded.insert(id.clone());
                }
                Err(e) if e.starts_with(crate::jobs::ENGINE_STUCK) || e == crate::jobs::CANCELLED
                    || (series.get(id).is_some_and(|state| state.higgs.is_some()) && model_conflict(&e)) => return Err(e),
                Err(e) if e == QUEUED_MODEL_CHANGED || e.starts_with(QUEUED_UNAVAILABLE) => return Err(e),
                Err(e) => tracing::warn!("voicing retry for block {id} failed: {e}"),
            }
        }
    }
    Ok(again)
}

#[cfg(test)]
fn check_rendered(p: &SpeechPaths, pid: &str, made: &mut BTreeMap<String, Vec<u32>>, progress: &dyn Fn(Value)) -> Result<Vec<String>, String> {
    let project = load_for_checks(p, pid)?;
    check_series(p, pid, &project, made, progress, None, &Scope::default())
}

fn check_series(
    p: &SpeechPaths, pid: &str, loaded: &(SpeechProject, Option<u64>), made: &mut BTreeMap<String, Vec<u32>>, progress: &dyn Fn(Value),
    series: Option<&mut BTreeMap<String, RenderSeries>>, scope: &Scope,
) -> Result<Vec<String>, String> {
    crate::jobs::check_cancelled()?;
    let project = &loaded.0;
    if let Some(queued) = &scope.selection {
        let active = queued.execution_blocks(project, scope)?;
        queued.verify(p, project, &active)?;
        let eligible: std::collections::HashSet<_> = active.iter().map(|(_, b)| &b.id).collect();
        made.retain(|id, _| eligible.contains(id));
    }
    if made.is_empty() {
        return Ok(Vec::new());
    }
    let ids = made.keys().map(String::as_str).collect();
    let mut snapshot = CheckSnapshot::new(p, &loaded.0, Some(&ids), CheckScope::Rendered, pid, &KEY_CACHE, loaded.1)?;
    snapshot.render_scope = Some(scope);
    made.retain(|id, _| snapshot.get(id).is_some());
    if made.is_empty() {
        return Ok(Vec::new());
    }
    crate::jobs::check_cancelled()?;
    if let Some(expected) = &series {
        made.retain(|id, _| snapshot.get(id).is_some_and(|entry| {
            expected.get(id).is_some_and(|state| entry.matches_series(state))
        }));
    }
    if let Some(queued) = &scope.selection {
        queued.verify(p, project, &queued.execution_blocks(project, scope)?)?;
    }
    let result = run_checks(pid, &snapshot, made, false, progress, series, None, #[cfg(test)] None);
    if let Some(queued) = &scope.selection {
        if !result.as_ref().is_err_and(|e| e == crate::jobs::CANCELLED || e.starts_with(crate::jobs::ENGINE_STUCK)) {
            crate::jobs::check_cancelled()?;
            let fresh = crate::speech::load(&p.workspace, pid)?;
            queued.verify(p, &fresh, &queued.execution_blocks(&fresh, scope)?)?;
        }
    }
    result.map(|(_, failed)| failed)
}

#[cfg(test)]
mod scope_seed_qc_tests {
    use super::*;

    fn paths(root: &Path) -> SpeechPaths {
        SpeechPaths {
            repo_root: root.into(), workspace: root.join("workspace"),
            voices_dir: root.join("voices"), models_root: root.join("models"),
        }
    }

    #[test]
    fn load_error_restores_previous_seed() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let scope = Scope { seed: Some(0), ..Default::default() };
        assert!(synth_scope(&p, &sp::new_id(), &scope, &|_| unreachable!()).is_err());
        assert_eq!(REPEAT_SEED.get(), None);
    }

    #[test]
    fn nested_scope_clears_then_restores_zero_even_on_unwind() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.auto_stress = false;
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let outer = Scope { seed: Some(0), ..Default::default() };
        let called = std::cell::Cell::new(false);
        let result = synth_scope(&p, &pid, &outer, &|event| {
            assert_eq!(event["stage"], "speech_synth");
            assert_eq!(REPEAT_SEED.get(), Some(0));
            let inner = Scope::default();
            let _ = preflight(&p, &project, &[], &inner);
            assert_eq!(REPEAT_SEED.get(), Some(0));
            let unwind = std::panic::catch_unwind(|| {
                synth_scope(&p, &pid, &inner, &|_| {
                    std::panic::panic_any(REPEAT_SEED.get());
                })
            }).unwrap_err();
            assert_eq!(unwind.downcast_ref::<Option<u64>>(), Some(&None));
            called.set(true);
            assert_eq!(REPEAT_SEED.get(), Some(0));
            crate::speech::edit(&p.workspace, &pid, |fresh| fresh.chapters[0].blocks[0].hidden = true).unwrap();
        }).unwrap();
        assert_eq!(result["skipped"], 1);
        assert!(called.get());
        assert_eq!(REPEAT_SEED.get(), None);
    }

    #[test]
    fn mixed_failures_retry_once_by_effective_mode_and_keep_unresolved_ids() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = SpeechProject::default();
        let params = |mode: &str| tts_host::Params { seed_mode: mode.into(), ..Default::default() };
        project.cast_params.insert("Reader".into(), params("fixed"));
        let blocks = [
            ("default", "", None), ("cast", "Reader", None), ("own", "", Some("fixed")),
            ("override", "Reader", Some("random")), ("up", "", Some("inc")), ("down", "", Some("dec")),
        ].map(|(id, speaker, mode)| Block {
            id: id.into(), speaker: speaker.into(), params: mode.map(params), ..Default::default()
        });
        project.chapters.push(sp::Chapter { id: "chapter".into(), blocks: blocks.into(), ..Default::default() });
        let ids = ["default", "cast", "missing", "own", "override", "up", "down"];
        for (mode, one_voice, seed, expected) in [
            ("random", false, None, &["default", "override", "up", "down"][..]),
            ("fixed", false, None, &["override", "up", "down"]),
            ("random", true, None, &["default", "cast", "own", "override", "up", "down"]),
            ("fixed", true, None, &[]),
            ("random", false, Some(0), &[]),
            ("random", false, Some(42), &[]),
        ] {
            project.settings.params = params(mode);
            project.settings.one_voice = one_voice;
            let scope = Scope { seed, ..Default::default() };
            let mut failed = ids.map(String::from).to_vec();
            let mut calls = Vec::new();
            let mut series = project.blocks().map(|b| (b.id.clone(), RenderSeries {
                block: b.clone(), key: String::new(), higgs: None,
            })).collect();
            let again = retry_failed_series(&project, &scope, &failed, &mut series, |id, _| {
                calls.push(id.to_string());
                match id {
                    "up" => Err("render failed".into()),
                    "down" => Ok(vec![2]),
                    _ => Ok(Vec::new()),
                }
            }).unwrap();
            assert_eq!(calls, expected);
            assert_eq!(again.made.contains_key("down"), expected.contains(&"down"));
            assert_eq!(failed, ids);
            let mut fresh = project.clone();
            fresh.chapters[0].blocks.retain(|b| b.id != "down");
            crate::speech::save(&p.workspace, &pid, &fresh).unwrap();
            let unresolved = again.recheck(&p, &pid, &mut failed, &|_| unreachable!(), &mut series, &Scope::default()).unwrap();
            let report_only = expected.iter().copied().filter(|id| *id != "up").collect::<Vec<_>>();
            assert_eq!(unresolved, report_only);
            assert_eq!(failed, ids.into_iter().filter(|id| !report_only.contains(id)).collect::<Vec<_>>());
            failed.extend(unresolved);
            failed.sort();
            let mut all = ids.map(String::from);
            all.sort();
            assert_eq!(failed, all);
        }
    }

    #[test]
    fn only_a_checked_retry_clears_the_failure() {
        check_retry_publication(Vec::new(), false);
        check_retry_publication(vec!["guard".into()], false);
        check_retry_publication(vec!["guard".into()], true);
    }

    fn check_retry_publication(flawed: Vec<String>, pinned: bool) {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.qc.heuristics.clear();
        project.settings.auto_stress = false;
        let block = &project.chapters[0].blocks[0];
        let key = block_key(&p, &project, block).unwrap();
        let id = block.id.clone();
        let block = project.block_mut(&id).unwrap();
        block.active = Some(2);
        block.pinned = pinned.then_some(2);
        block.takes.push(Take {
            n: 2, key: key.clone(), text: block.text.clone(), source: "retry".into(),
            qc: marked(None, &flawed), flawed: flawed.clone(), ..Default::default()
        });
        let mut series = BTreeMap::from([(id.clone(), RenderSeries { block: block.clone(), key, higgs: None })]);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let again = QcRetries {
            made: BTreeMap::from([(id.clone(), vec![2])]), ..Default::default()
        };
        let mut failed = vec![id.clone()];
        let progress = |event: Value| assert_eq!(event["stage"], "speech_qc");
        let unresolved = again.recheck(&p, &pid, &mut failed, &progress, &mut series, &Scope::default()).unwrap();
        if pinned {
            assert!(failed.is_empty());
            assert_eq!(unresolved, [id]);
            return;
        }
        assert!(failed.is_empty() && unresolved.is_empty());
        let stored = series[&id].block.takes[0].qc.as_ref().unwrap();
        assert_eq!(stored.issues, flawed);
        assert_eq!(stored.ok(), flawed.is_empty());
    }

    #[test]
    fn removed_checked_take_is_reported_but_a_manual_switch_is_respected() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.params.seed_mode = "fixed".into();
        let block = &mut project.chapters[0].blocks[0];
        let id = block.id.clone();
        block.takes = [1, 2].map(|n| Take {
            n, file: format!("take-{n}.flac"), text: block.text.clone(), ..Default::default()
        }).into();
        block.active = Some(2);
        let series = BTreeMap::from([(id.clone(), RenderSeries { block: block.clone(), key: String::new(), higgs: None })]);
        block.active = Some(1);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        assert!(publish_series_failures(&p, &pid, vec![id.clone()], &series).unwrap().is_empty());
        assert_eq!(project.block_mut(&id).unwrap().takes.pop().unwrap().n, 2);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        assert_eq!(publish_series_failures(&p, &pid, vec![id.clone()], &series).unwrap(), [id]);
        let fresh = crate::speech::load(&p.workspace, &pid).unwrap();
        assert!(fresh.chapters[0].blocks[0].error.is_none());
        assert_eq!(fresh.chapters[0].blocks[0].active, Some(1));
    }
}

#[cfg(test)]
mod silent_scope_tests {
    use super::*;
    use crate::engines::models::DRAMA_TTS;
    use crate::text::pron_dict::{self, Entry};
    use std::fs;

    fn paths(root: &Path) -> SpeechPaths {
        SpeechPaths {
            repo_root: root.into(),
            workspace: root.join("workspace"),
            voices_dir: root.join("voices"),
            models_root: root.join("models"),
        }
    }

    fn drama(lines: &[&str]) -> SpeechProject {
        let mut project = SpeechProject::default();
        project.settings.engine = DRAMA_TTS.into();
        project.settings.lang = "ru".into();
        let blocks = lines.iter().enumerate().map(|(n, text)| Block {
            id: n.to_string(), speaker: "Anna".into(), text: text.to_string(), ..Default::default()
        }).collect();
        project.chapters.push(sp::Chapter { id: "chapter".into(), blocks, ..Default::default() });
        project
    }

    fn rule() -> Entry {
        Entry { id: "quiet".into(), find: "слово".into(), say: "(тихо)".into(), ..Default::default() }
    }

    fn unexpected(event: Value) {
        panic!("unexpected progress: {event}");
    }

    fn measured<T>(stage: &str, expected: usize, run: impl FnOnce() -> T) -> T {
        use std::io::Write;

        batch_tests::COMPUTATIONS.set(0);
        let start = std::time::Instant::now();
        let result = run();
        let elapsed = start.elapsed();
        let count = batch_tests::COMPUTATIONS.get();
        writeln!(std::io::stderr().lock(), "{stage}: {count} fingerprints in {elapsed:?}").unwrap();
        assert_eq!(count, expected, "{stage}");
        result
    }

    #[test]
    fn rendered_qc_uses_one_index_lookup_per_previous_recording() {
        const TAKES: u32 = 1024;
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "Hello.", "N");
        project.settings.qc.heuristics.clear();
        project.settings.qc.asr_check = false;
        project.settings.qc.similarity = false;
        project.settings.qc.takes = 1;
        let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        let block = &mut project.chapters[0].blocks[0];
        let id = block.id.clone();
        block.active = Some(1);
        block.takes = (1..=TAKES).map(|n| Take {
            n, file: format!("{n}.wav"), key: key.clone(), text: "Hello.".into(), duration: 1.0,
            ..Default::default()
        }).collect();
        let mut prior = block.clone();
        prior.takes.reverse();
        prior.takes[0].qc = Some(Default::default());
        let mut series = BTreeMap::from([(id.clone(), RenderSeries { block: prior, key: key.clone(), higgs: None })]);
        let mut made = BTreeMap::from([(id.clone(), vec![TAKES])]);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let current = &project.chapters[0].blocks[0];
        let penultimate = TAKES as usize - 2;
        series.get_mut(&id).unwrap().block.takes[penultimate].spoken_text = Some("Changed.".into());
        assert!(!series[&id].current(current, &key));
        batch_tests::QC_TAKE_VISITS.set(0);
        batch_tests::QC_TAKE_LOOKUPS.set(0);
        let mut rejected = made.clone();
        let loaded = load_for_checks(&p, &pid).unwrap();
        assert!(check_series(&p, &pid, &loaded, &mut rejected, &unexpected, Some(&mut series), &Scope::default()).unwrap().is_empty());
        assert!(rejected.is_empty());
        assert_eq!(batch_tests::QC_TAKE_VISITS.get(), TAKES as usize);
        assert_eq!(batch_tests::QC_TAKE_LOOKUPS.get(), penultimate + 1);
        assert_eq!(crate::speech::load(&p.workspace, &pid).unwrap(), project);

        series.get_mut(&id).unwrap().block.takes[penultimate].spoken_text = None;
        assert!(series[&id].current(current, &key));
        batch_tests::QC_TAKE_LOOKUPS.set(0);
        let loaded = load_for_checks(&p, &pid).unwrap();
        assert!(check_series(&p, &pid, &loaded, &mut made, &|_| {}, Some(&mut series), &Scope::default()).unwrap().is_empty());
        assert_eq!(batch_tests::QC_TAKE_LOOKUPS.get(), TAKES as usize + 1);
        let saved = crate::speech::load(&p.workspace, &pid).unwrap();
        let selected = &saved.chapters[0].blocks[0];
        assert_eq!(selected.active, Some(TAKES));
        assert!(selected.takes.last().unwrap().qc.is_some());
        assert_eq!(series[&id].block, *selected);
    }

    #[test]
    fn selective_jobs_on_4500_blocks_follow_the_current_continuation() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        fs::create_dir_all(&p.models_root).unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"tts_keep_loaded":"1","sep_backend":"cpu","asr_backend":"cpu"}"#).unwrap();
        let mut project = SpeechProject::default();
        project.settings.lang = "en".into();
        project.settings.auto_stress = false;
        project.settings.continuation = true;
        project.settings.qc.heuristics.clear();
        let paragraph = "The narrator reads a passage from the book. ".repeat(6);
        for chapter in 0..9 {
            let blocks = (0..500).map(|row| {
                let id = (chapter * 500 + row).to_string();
                Block { text: format!("{paragraph}{id}."), id, ..Default::default() }
            }).collect();
            project.chapters.push(sp::Chapter { id: chapter.to_string(), blocks, ..Default::default() });
        }
        project.block_mut("11").unwrap().hidden = true;
        project.block_mut("12").unwrap().text.clear();
        assert!(project.blocks().map(|b| b.text.chars().count()).sum::<usize>() >= 1_000_000);
        let source = project.block_mut("3999").unwrap();
        source.takes = [1, 2].map(|n| Take { n, file: format!("source-{n}.wav"), ..Default::default() }).into();
        source.active = Some(1);
        let all = measured("full book", 4500, || keys(&p, &project));
        assert_eq!(all.len(), 4500);
        let last = project.chapters.last().unwrap().blocks.iter().map(|b| b.id.as_str()).collect();
        for ids in [vec!["4000"], vec!["4499", "9", "4000", "10"], last, vec![]] {
            let selected = ids.iter().copied().collect();
            let actual = measured("selected", ids.len(), || selected_keys(&p, &project, &selected).unwrap());
            assert_eq!(actual, ids.iter().map(|&id| (id.to_string(), all[id].clone())).collect());
        }

        let target = project.block_mut("4000").unwrap();
        target.takes.push(Take { n: 1, key: all["4000"].clone(), text: target.text.clone(), ..Default::default() });
        target.active = Some(1);
        let scope = Scope { ids: Some(vec!["4000".into()]), ..Default::default() };
        let ids = wanted(&project, &scope);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let skipped = json!({"done":0, "skipped":1, "failed":[], "qc_failed":[]});
        assert_eq!(measured("synth_scope ready", 1, || synth_scope(&p, &pid, &scope, &unexpected).unwrap()), skipped);
        let made = BTreeMap::from([("4000".into(), vec![1]), ("absent".into(), vec![1])]);
        let checked = measured("check_takes and save", 2, || {
            check_takes(&p, &pid, &made, false, &|ev| assert_eq!(ev["stage"], "speech_qc")).unwrap()
        });
        assert!(checked.is_empty());
        measured("voice_block_in_scope", 1, || {
            assert!(voice_block_in_scope(&p, &pid, "4000", 2, "multitake", &unexpected, Some(&scope)).unwrap().is_empty());
        });
        crate::speech::edit(&p.workspace, &pid, |fresh| fresh.block_mut("3999").unwrap().active = Some(2)).unwrap();
        measured("check_takes stale", 1, || {
            assert!(check_takes(&p, &pid, &made, false, &unexpected).unwrap().is_empty());
        });
        measured("mark_checked stale", 1, || mark_checked(&p, &pid, &ids, &ids).unwrap());
        let remove = |event: Value| {
            assert_eq!(event["stage"], "speech_synth");
            crate::speech::edit(&p.workspace, &pid, |fresh| {
                let removed = fresh.chapters[8].blocks.remove(0);
                assert_eq!(removed.id, "4000");
                assert!(removed.error.is_none() && removed.takes[0].qc.is_some());
            }).unwrap();
        };
        assert_eq!(measured("synth_scope changed", 1, || synth_scope(&p, &pid, &scope, &remove).unwrap()), skipped);
        let fresh = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(fresh.chapters[8].blocks[0].id, "4001");
        assert!(fresh.chapters[8].blocks[0].takes.is_empty());
        assert!(wanted(&fresh, &scope).is_empty());
        assert!(!takes_dir(&p, &pid).exists());

        project.settings.continuation = false;
        project.settings.engine = "google".into();
        project.settings.cloud_model = "unknown-model".into();
        project.settings.cloud_voice = "test".into();
        let key = block_key(&p, &project, &project.chapters[0].blocks[9]).unwrap();
        let b = project.block_mut("9").unwrap();
        b.active = Some(1);
        b.takes.push(Take { n: 1, key, ..Default::default() });
        let scope = Scope {
            from: Some("9".into()),
            ids: Some(["12", "11", "10", "absent", "9", "10", "8"].map(String::from).into()),
            ..Default::default()
        };
        let ids = wanted(&project, &scope);
        assert_eq!(ids, ["9", "10", "11", "12"]);
        let plan = measured("planned_blocks", 2, || planned_blocks(&p, &project, &ids, &scope).unwrap());
        assert_eq!(plan.iter().map(|(n, _)| *n).collect::<Vec<_>>(), [10]);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let google_ids = ["12", "11", "9", "9", "absent"].map(String::from);
        measured("google_prefetch", 1, || google_prefetch(&p, &pid, &google_ids, &scope, 2, &unexpected).unwrap());
        assert!(!p.workspace.join(&pid).join("cloud").exists());
    }

    #[test]
    fn silent_job() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = drama(&["(тихо)", "（小声）", "[pause 50ms] (с усмешкой)", "слово"]);
        project.settings.auto_stress = true;
        project.settings.qc.asr_check = true;
        project.settings.qc.similarity = true;
        project.settings.qc.takes = 3;
        project.dictionary.push(rule());
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let path = crate::speech::project_path(&p.workspace, &pid);
        let before = fs::read(&path).unwrap();
        let ids = wanted(&project, &Scope::default());
        assert_eq!(ids.len(), 4);
        assert_eq!(no_voice(&p, &project, &ids), None);
        assert_eq!(not_ready(&p, &project, &ids), None);
        let scope = Scope { ids: Some(ids.clone()), force: true, ..Default::default() };
        assert!(preflight(&p, &project, &ids, &scope).unwrap().is_empty());
        assert_eq!(synth_scope(&p, &pid, &scope, &unexpected).unwrap(),
            json!({"done":0, "skipped":4, "failed":[], "qc_failed":[]}));
        assert_eq!(fs::read(path).unwrap(), before);
        assert!(!takes_dir(&p, &pid).exists() && !p.models_root.exists() && !p.voices_dir.exists());
    }

    #[test]
    fn selection() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = drama(&["(тихо)", "（小声）", "(громкий голос)", "(2020)", "(тихо) Слово", "[laughs]", "(тихо)", "(ти<|emotion:awe|>хо)"]);
        project.settings.engine = "higgs".into();
        project.cast_engines.insert("Anna".into(), DRAMA_TTS.into());
        project.block_mut("6").unwrap().engine = Some("higgs".into());
        let scope = Scope {
            from: Some("1".into()),
            ids: Some(["7", "6", "4", "3", "2", "1", "0", "5", "2", "absent"].map(String::from).into()),
            ..Default::default()
        };
        let ids = wanted(&project, &scope);
        assert_eq!(ids, ["1", "2", "3", "4", "5", "6", "7"]);
        let blocks = planned_blocks(&p, &project, &ids, &scope).unwrap();
        assert_eq!(blocks.iter().map(|(n, _)| *n).collect::<Vec<_>>(), [2, 3, 4, 5, 6, 7]);
        assert_eq!(silent_ids(&p, &project, scope.ids.as_ref().unwrap()).unwrap(), ["0".into(), "1".into()].into());
        let missing = no_voice(&p, &project, &ids).unwrap();
        assert!(missing.contains("3 «") && !missing.contains("2 «") && !missing.contains("7 «"), "{missing}");
        project.settings.one_voice = true;
        assert!(silent_ids(&p, &project, &ids).unwrap().is_empty());
        project.settings.engine = DRAMA_TTS.into();
        assert_eq!(silent_ids(&p, &project, &ids).unwrap(), ["1".into(), "6".into()].into());
    }

    #[test]
    fn recordings() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = drama(&["(тихо)", "слово", "(тихо)", "слово", "* * *", "(тихо)", "слово"]);
        project.dictionary.push(rule());
        for (i, b) in project.chapters[0].blocks.iter_mut().enumerate() {
            b.active = Some(if i == 5 { 8 } else { 7 });
            let source = if i < 2 { "own" } else { "synth" };
            b.takes.push(Take { n: 7, source: source.into(), ..Default::default() });
            if i >= 2 {
                b.review = "approved".into();
            }
            b.hidden = i == 6;
        }
        let ids = wanted(&project, &Scope::default());
        assert_eq!(silent_ids(&p, &project, &ids).unwrap(), ["4".into(), "5".into(), "6".into()].into());
        let scope = Scope { ids: Some(ids.clone()), force: true, ..Default::default() };
        assert!(planned_blocks(&p, &project, &ids, &scope).unwrap().is_empty());
        assert!(preflight(&p, &project, &ids, &scope).unwrap().is_empty());
    }

    #[tokio::test]
    async fn dictionary_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = drama(&["слово", "слово", "слово"]);
        project.cast.insert("Anna".into(), "Vera".into());
        project.block_mut("1").unwrap().voice = Some("Other".into());
        project.block_mut("2").unwrap().lang = "en".into();
        let ids = wanted(&project, &Scope::default());
        let scoped = Entry { voice: "Vera".into(), engine: DRAMA_TTS.into(), lang: "ru".into(), ..rule() };
        pron_dict::save_global(&p.repo_root, &[scoped]).unwrap();
        assert_eq!(silent_ids(&p, &project, &ids).unwrap(), ["0".into()].into());
        project.settings.one_voice = true;
        assert!(silent_ids(&p, &project, &ids).unwrap().is_empty());
        project.settings.voice = Some("Vera".into());
        assert_eq!(silent_ids(&p, &project, &ids).unwrap(), ["0".into(), "1".into()].into());
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        assert!(silent_ids(&p, &project, &ids).unwrap().is_empty());
        project.settings.voice = None;
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let path = pron_dict::global_path(&p.repo_root);
        fs::write(&path, "{").unwrap();
        let error = silent_ids(&p, &project, &ids).unwrap_err();
        assert!(error.contains(&path.display().to_string()));
        assert_eq!(not_ready(&p, &project, &ids), Some(("dictionary_error", error.clone())));
        assert_eq!(synth_scope(&p, &pid, &Scope::default(), &unexpected).unwrap_err(), error);
        assert_eq!(voice_block(&p, &pid, "0", 1, "patch", &unexpected).unwrap_err(), error);
        assert_eq!(google_prefetch(&p, &pid, &ids, &Scope::default(), 1, &unexpected).unwrap_err(), error);
        let made = BTreeMap::from([("0".into(), vec![1])]);
        assert_eq!(check_takes(&p, &pid, &made, false, &unexpected).unwrap_err(), error);
        let queue = crate::jobs::JobQueue::new();
        let response = crate::speech::synthesis::enqueue(&p, &queue, pid, json!({})).await;
        assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], "dictionary_error");
        assert_eq!(body["detail"], checked_diagnostic(&p, "", error));
        assert!(!body["detail"].as_str().unwrap().contains(&path.display().to_string()));
        assert!(queue.list(None).await.is_empty());
    }

    #[test]
    fn changed_before_attempt() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = drama(&["(тихо)", "Hello", "Hello"]);
        project.settings.auto_stress = false;
        project.settings.qc.takes = 2;
        for b in project.chapters[0].blocks.iter_mut().skip(1) {
            b.engine = Some("higgs".into());
            b.lang = "en".into();
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let called = std::cell::Cell::new(false);
        let progress = |event: Value| {
            assert_eq!(event["stage"], "speech_synth");
            assert!(!called.replace(true));
            crate::speech::edit(&p.workspace, &pid, |fresh| {
                let b = fresh.block_mut("1").unwrap();
                b.engine = None;
                b.text = "слово".into();
                fresh.dictionary.push(rule());
                fresh.block_mut("2").unwrap().hidden = true;
            }).unwrap();
        };
        assert_eq!(synth_scope(&p, &pid, &Scope::default(), &progress).unwrap(),
            json!({"done":0, "skipped":3, "failed":[], "qc_failed":[]}));
        assert!(called.get());
        for id in ["1", "2", "absent"] {
            assert!(voice_block(&p, &pid, id, 1, "retry", &unexpected).unwrap().is_empty());
        }
        let mut made = BTreeMap::from([("1".into(), vec![1]), ("2".into(), vec![2])]);
        assert!(check_rendered(&p, &pid, &mut made, &unexpected).unwrap().is_empty());
        assert!(made.is_empty());
        let after = crate::speech::load(&p.workspace, &pid).unwrap();
        assert!(after.blocks().all(|b| b.takes.is_empty() && b.error.is_none()));
        assert!(!takes_dir(&p, &pid).exists());
    }

    #[test]
    fn google_force() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = drama(&["Hello", "Hello", "[pause 50ms]", "(тихо)", "Ready"]);
        project.settings.engine = "google".into();
        project.settings.cloud_model = "unknown-model".into();
        project.settings.cloud_voice = "test".into();
        project.block_mut("1").unwrap().hidden = true;
        project.block_mut("3").unwrap().engine = Some(DRAMA_TTS.into());
        let keys = keys_checked(&p, &project).unwrap();
        for id in ["0", "4"] {
            let b = project.block_mut(id).unwrap();
            b.takes.push(Take { n: 1, key: keys[id].clone(), ..Default::default() });
            b.active = Some(1);
        }
        project.block_mut("0").unwrap().review = "approved".into();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let ids = wanted(&project, &Scope::default());
        google_prefetch(&p, &pid, &ids, &Scope::default(), 2, &unexpected).unwrap();
        let general = Scope { force: true, ..Default::default() };
        google_prefetch(&p, &pid, &ids[..4], &general, 2, &unexpected).unwrap();
        let direct = Scope { ids: Some(ids[..4].to_vec()), ..general.clone() };
        let b = &project.chapters[0].blocks[0];
        assert!(!needs_synthesis(&project, b, &keys["0"], &general));
        assert!(!needs_synthesis(&project, b, &keys["0"], &direct));
        assert!(planned_blocks(&p, &project, &ids[..4], &direct).unwrap().is_empty());
        assert!(preflight(&p, &project, &ids[..4], &direct).unwrap().is_empty());
        let direct = Scope { ids: Some(ids.clone()), ..direct };
        assert!(needs_synthesis(&project, project.blocks().last().unwrap(), &keys["4"], &direct));
        project.settings.engine = "higgs".into();
        project.block_mut("0").unwrap().engine = Some("google".into());
        assert!(keep_approval(&project, project.blocks().next().unwrap(), &direct));
        project.settings.engine = "google".into();
        project.block_mut("0").unwrap().engine = Some("higgs".into());
        assert!(!keep_approval(&project, project.blocks().next().unwrap(), &direct));
        assert!(!p.workspace.join(&pid).join("cloud").exists());
    }
}
