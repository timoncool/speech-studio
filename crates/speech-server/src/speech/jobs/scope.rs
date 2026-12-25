
/// Задача озвучки проекта: свой запрос, затем всё, что встало в очередь, пока она шла.
pub fn synth(p: &SpeechPaths, pid: &str, scope: &Scope, progress: &dyn Fn(Value)) -> Result<Value, String> {
    if let Ok(mut q) = QUEUE.lock() {
        q.insert(pid.to_string(), Some(Vec::new()));
    }
    let mut current = scope.clone();
    let mut total = json!({ "done": 0, "failed": [], "skipped": 0, "qc_failed": [] });
    let result = loop {
        match synth_scope(p, pid, &current, progress) {
            Ok(v) => {
                total["done"] = json!(total["done"].as_u64().unwrap_or(0) + v["done"].as_u64().unwrap_or(0));
                total["skipped"] = json!(total["skipped"].as_u64().unwrap_or(0) + v["skipped"].as_u64().unwrap_or(0));
                for k in ["failed", "qc_failed"] {
                    if let (Some(all), Some(more)) = (total[k].as_array().cloned(), v[k].as_array()) {
                        total[k] = json!(all.into_iter().chain(more.iter().cloned()).collect::<Vec<_>>());
                    }
                }
            }
            Err(e) => break Err(e),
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
            Some(item) => current = item.scope,
            None => break Ok(total.clone()),
        }
    };
    if let Ok(mut q) = QUEUE.lock() {
        q.remove(pid);
    }
    result
}

/// The blocks `scope` voices, in order.
pub(crate) fn wanted(project: &SpeechProject, scope: &Scope) -> Vec<String> {
    let order: Vec<String> = project.blocks().map(|b| b.id.clone()).collect();
    let start = scope.from.as_ref().and_then(|f| order.iter().position(|id| id == f)).unwrap_or(0);
    order[start..].iter().filter(|id| scope.ids.as_ref().is_none_or(|ids| ids.contains(id))).cloned().collect()
}

/// Why the `wanted` blocks cannot be voiced for want of a voice: those whose engine speaks only a library voice and
/// who have none, by number and text; and what to do when the library has no voice to give them. None when every one
/// has a voice.
pub(crate) fn no_voice(p: &SpeechPaths, project: &SpeechProject, wanted: &[String]) -> Option<String> {
    let silent: Vec<String> = project
        .blocks()
        .enumerate()
        .filter(|(_, b)| wanted.contains(&b.id) && !b.hidden && !sp::says_nothing(&b.text) && project.voice_of(b).is_none())
        .filter(|(_, b)| crate::engines::get(project.engine_of(b)).is_some_and(|e| e.needs_voice))
        .map(|(n, b)| format!("{} «{}»", n + 1, sp::visible_snippet(&b.text)))
        .collect();
    if silent.is_empty() {
        return None;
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
    let mut engines: Vec<&str> = Vec::new();
    for b in project.blocks().filter(|b| wanted.contains(&b.id) && !b.hidden && !sp::says_nothing(&b.text)) {
        if !engines.contains(&project.engine_of(b)) {
            engines.push(project.engine_of(b));
        }
    }
    let window = crate::engines::for_window(&p.models_root);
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
            return Some(("model_missing", why));
        }
        if ["higgs", crate::engines::supertonic::ENGINE, crate::engines::audio8::ENGINE].contains(&id) {
            if let Err(e) = crate::engines::acpp::build_for(crate::engines::models::server_choice(&p.models_root, "tts_backend")) {
                return Some(("no_device", e));
            }
        }
    }
    None
}

fn synth_scope(p: &SpeechPaths, pid: &str, scope: &Scope, progress: &dyn Fn(Value)) -> Result<Value, String> {
    crate::jobs::check_cancelled()?;
    REPEAT_SEED.with(|s| s.set(scope.seed));
    let project = crate::speech::load(&p.workspace, pid)?;
    let qc = project.settings.qc.clone();
    let random_seed = project.settings.params.seed_mode != "fixed";
    let wanted = wanted(&project, scope);
    let mut used: Vec<&str> = vec![project.settings.engine.as_str()];
    for b in project.blocks().filter(|b| wanted.contains(&b.id)) {
        if !used.contains(&project.engine_of(b)) {
            used.push(project.engine_of(b));
        }
    }
    for id in &used {
        crate::engines::get(id).ok_or_else(|| t!("speech-engine-unknown", engine = id.to_string()))?;
    }
    for b in project.blocks().filter(|b| wanted.contains(&b.id)) {
        let engine = crate::engines::get(project.engine_of(b)).ok_or_else(|| t!("speech-engine-unknown", engine = project.engine_of(b).to_string()))?;
        if !crate::engines::supports(&engine, project.lang_of(b)) {
            return Err(t!("speech-lang-unsupported", lang = project.lang_of(b).to_uppercase(), engine = engine.name.to_string()));
        }
    }
    // one error naming every block that cannot be voiced, before any model loads
    if let Some(e) = no_voice(p, &project, &wanted) {
        return Err(e);
    }
    let library = crate::voices::list(&p.voices_dir).0;
    let unknown: Vec<String> = project
        .blocks()
        .enumerate()
        .filter(|(_, b)| wanted.contains(&b.id) && !b.hidden)
        .filter_map(|(n, b)| {
            let engine = crate::engines::get(project.engine_of(b))?;
            let voice = project.voice_of(b)?;
            let missing = engine.clone != "none" && !engine.presets.iter().any(|x| x.id == voice) && !library.iter().any(|x| x.name == voice);
            missing.then(|| format!("{} «{}» ({voice})", n + 1, sp::visible_snippet(&b.text)))
        })
        .collect();
    if !unknown.is_empty() {
        let mut blocks = unknown.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
        if unknown.len() > 10 {
            blocks.push_str(", …");
        }
        return Err(t!("speech-unknown-voice-blocks", blocks = blocks));
    }
    // a library voice without its reference text is heard once here, before the takes' keys are made of that text
    let mut heard: Vec<String> = Vec::new();
    for b in project.blocks().filter(|b| wanted.contains(&b.id) && !b.hidden && b.own_ref.as_ref().is_none_or(|r| r.file.is_empty())) {
        let Some(voice) = project.voice_of(b) else { continue };
        let clones = crate::engines::get(project.engine_of(b)).is_some_and(|e| e.clone != "none" && !e.presets.iter().any(|x| x.id == voice));
        let untold = crate::voices::read_transcript(&p.voices_dir, &voice).is_none_or(|t| t.trim().is_empty());
        if clones && untold && !heard.contains(&voice) && library.iter().any(|x| x.name == voice) {
            let vp = crate::voices::VoicePaths { repo_root: p.repo_root.clone(), models_root: p.models_root.clone(), voices_dir: p.voices_dir.clone() };
            crate::voices::transcribe_in(&vp, &voice, project.lang_of(b), progress)?;
            heard.push(voice);
        }
    }
    // the build of the voicing device the local engines run on, once their models are here
    let mut builds: Vec<&str> = Vec::new();
    let higgs = used.contains(&"higgs") && crate::engines::acpp::higgs_gguf(&p.models_root).is_file();
    let supertonic = used.contains(&crate::engines::supertonic::ENGINE) && crate::engines::supertonic::installed(&p.models_root);
    let audio8 = used.contains(&crate::engines::audio8::ENGINE) && crate::engines::audio8::installed(&p.models_root);
    if higgs || supertonic || audio8 {
        let build = crate::engines::acpp::build_for(crate::engines::models::server_choice(&p.models_root, "tts_backend"))?;
        builds.push(crate::engines::acpp::component(build));
        builds.extend(crate::engines::acpp::runtime_component(build));
    }
    if used.iter().any(|e| crate::engines::qwen_tts::is_engine(e)) && crate::engines::qwen_tts::dir(&p.models_root).join(crate::engines::qwen_tts::CODEC).is_file() {
        builds.extend(crate::engines::qwen_tts::build_components(&p.models_root)?);
    }
    if !builds.is_empty() {
        crate::app::ensure_components(&p.repo_root, &builds, &|ev| progress(ev))?;
    }
    if wanted.iter().any(|id| project.blocks().any(|b| &b.id == id && sp::stress_applies(&project, b, &b.text))) {
        crate::app::ensure_components(&p.repo_root, &[crate::engines::stress::COMPONENT, "onnxruntime"], &|ev| progress(ev))?;
    }
    if project.blocks().any(|b| wanted.contains(&b.id) && project.engine_of(b) == "google") {
        google_prefetch(p, pid, &wanted, scope.force, qc.takes, progress)?;
    }
    let checking = qc.asr_check || qc.takes > 1 || qc.similarity || !qc.heuristics.is_empty();
    let (mut done, mut failed, mut skipped) = (0usize, Vec::new(), 0usize);
    let mut made: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let total = wanted.len();
    for (i, id) in wanted.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        let project = crate::speech::load(&p.workspace, pid)?;
        let Some(b) = project.blocks().find(|b| &b.id == id).cloned() else { continue };
        let key = keys(p, &project).remove(id).unwrap_or_default();
        let state = sp::status(&b, &key);
        let approved = b.review == "approved" && scope.ids.as_ref().is_none_or(|ids| !ids.contains(id));
        if state == "skipped" || (!scope.force && state == "ready") || (approved && state == "ready") {
            skipped += 1;
            continue;
        }
        progress(json!({ "type": "progress", "stage": "speech_synth", "msg": t!("speech-synth-block", n = (i + 1) as i64, total = total as i64, text = sp::visible_snippet(&b.text)), "pct": (i * 100 / total.max(1)) as i64 }));
        match voice_block(p, pid, id, qc.takes, if qc.takes > 1 { "multitake" } else { "synth" }, progress) {
            Ok(ns) => {
                done += 1;
                made.insert(id.clone(), ns);
            }
            Err(e) if e.starts_with(crate::jobs::ENGINE_STUCK) || e == crate::jobs::CANCELLED => return Err(e),
            Err(e) => failed.push(json!({ "block": id, "error": e })),
        }
    }
    crate::jobs::check_cancelled()?;
    if let Err(e) = report_speed(p, pid, &made) {
        tracing::warn!("hub: the voicing speed of project {pid} was not reported: {e}");
    }
    let mut qc_failed = Vec::new();
    if checking && !made.is_empty() {
        qc_failed = check_takes(p, pid, &made, false, progress)?;
        if random_seed && !qc_failed.is_empty() {
            let mut again: BTreeMap<String, Vec<u32>> = BTreeMap::new();
            for id in &qc_failed {
                match voice_block(p, pid, id, 1, "retry", progress) {
                    Ok(ns) => { again.insert(id.clone(), ns); }
                    Err(e) if e.starts_with(crate::jobs::ENGINE_STUCK) || e == crate::jobs::CANCELLED => return Err(e),
                    Err(e) => tracing::warn!("voicing retry for block {id} failed: {e}"),
                }
            }
            if !again.is_empty() {
                qc_failed = check_takes(p, pid, &again, false, progress)?;
            }
        }
        mark_checked(p, pid, &qc_failed, &qc_failed)?;
    }
    crate::jobs::check_cancelled()?;
    if done == 0 && !failed.is_empty() {
        return Err(t!("speech-synth-all-failed", error = failed[0]["error"].as_str().unwrap_or("").to_string()));
    }
    Ok(json!({ "done": done, "failed": failed, "skipped": skipped, "qc_failed": qc_failed }))
}

/// The speed of the card the voicing ran on: the seconds of speech the local engines made in this job and the seconds
/// they took, the job queue running one job at a time. Cloud engines run on no card of this computer.
fn report_speed(p: &SpeechPaths, pid: &str, made: &BTreeMap<String, Vec<u32>>) -> Result<(), String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let (mut media, mut work) = (0.0f64, 0.0f64);
    for b in project.blocks().filter(|b| made.contains_key(&b.id) && !crate::engines::is_cloud(project.engine_of(b))) {
        for take in b.takes.iter().filter(|t| made[&b.id].contains(&t.n)) {
            media += take.duration;
            work += take.synth_secs;
        }
    }
    if media > 0.0 && work > 0.0 {
        crate::app::hub_worked(crate::jobs::JobKind::Synth.as_str(), media, std::time::Duration::from_secs_f64(work));
    }
    Ok(())
}
