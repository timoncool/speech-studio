
/// The words a cloud engine is given for one `Piece::Say`: the same adapter the recognition verdict reads the block
/// through, so a direction note dropped from the check is dropped from the request too.
fn cloud_say(text: &str, lang: &str, engine: &str) -> String {
    stx::for_engine(text, lang, engine).0
}

/// Звук одного блока: фразы синтезом, паузы тишиной. Возвращает сэмплы (SR), что разметки проигнорировано и сводку.
/// Блок облаком: фраза за фразой, паузы и темп — как у Higgs. OpenRouter — своим клиентом, fal и Runware — через
/// каталог (`cloud`), с ручкой задачи на диске до ответа и ценой в журнале расходов.
fn synth_block_cloud(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, spoken: Option<&str>) -> Result<(Vec<f32>, Value, Take), String> {
    cloud_request(p, pid, project, b, n, spoken, crate::jobs::check_cancelled)
}

fn cloud_request(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, spoken: Option<&str>,
    guard: impl Fn() -> Result<(), String>,
) -> Result<(Vec<f32>, Value, Take), String> {
    let provider = project.engine_of(b);
    let google = if provider == "google" { Some(crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?) } else { None };
    let (model, voice) = if let Some(g) = &google {
        (g.model.clone(), g.voice.clone())
    } else if provider == "openrouter" {
        crate::app::voice_synthesis::model_and_voice(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?
    } else {
        let model = project.settings.cloud_model.trim().to_string();
        if model.is_empty() {
            return Err(t!("cloud-no-model-chosen", provider = provider.to_string()));
        }
        let voice = project.settings.cloud_values.iter().find(|(k, _)| k.to_lowercase().contains("voice")).and_then(|(_, v)| v.as_str()).unwrap_or_default().to_string();
        (model, voice)
    };
    let entries = dictionary(p, project);
    let stress = sp::stress_applies(project, b, &b.text);
    let prepared = match spoken {
        Some(_) => None,
        None => Some(preparation::prepare(&b.text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), Some(voice.as_str()), &entries, stress)).map_err(|e| t!("stress-failed", detail = e))?),
    };
    let text = spoken.map(str::to_string).or_else(|| prepared.as_ref().map(|p| p.text.clone())).ok_or_else(|| t!("speech-block-silent"))?;
    let lang = crate::text::prep::block_lang(&b.text, project.lang_of(b));
    let (mut out, mut rate, started) = (Vec::new(), 1.0f64, std::time::Instant::now());
    let (mut cost, mut estimate) = (None::<f64>, None::<f64>);
    let mut words = RequestWords::default();
    let live = crate::speech::live::Phrase::begin(pid, &b.id);
    live.voiced(&p.workspace, &format!("{}|{voice}", project.engine_of(b)), voice_norm(project, Some(voice.as_str()).filter(|v| !v.is_empty())).lufs);
    for (k, piece) in stx::pieces(&text).into_iter().enumerate() {
        match piece {
            Piece::Pause(ms) => {
                live.pause(ms, SR);
                out.extend(std::iter::repeat_n(0.0, (SR as u64 * ms as u64 / 1000) as usize))
            }
            Piece::Rate(r) => rate = r,
            Piece::Say(text) => {
                let say = cloud_say(&text, &lang, project.engine_of(b));
                if say.trim().is_empty() {
                    continue;
                }
                guard()?;
                let samples = if let Some(g) = &google {
                    let (samples, est) = crate::app::google::phrase(&p.repo_root, &p.models_root, &p.workspace.join(pid), pid, g, &say, b.direction.trim(), n)?;
                    estimate = match (estimate, est) { (Some(a), Some(b)) => Some(a + b), (a, b) => a.or(b) };
                    samples
                } else if provider == "openrouter" {
                    crate::app::costs::check_limit(&p.repo_root, &p.models_root, None)?;
                    let samples = crate::app::voice_synthesis::synth(&say, &model, &voice, b.direction.trim())?;
                    crate::app::costs::record(&p.repo_root, crate::app::costs::Spent { at: chrono::Utc::now().timestamp_millis(), day: chrono::Local::now().format("%Y-%m-%d").to_string(), project: pid.to_string(), provider: "openrouter".into(), model: model.clone(), task: "speech".into(), cost_source: "unknown".into(), origin: crate::app::current_actor(), ..Default::default() });
                    samples
                } else {
                    let handle = p.workspace.join(pid).join("cloud").join(format!("{}-{n}-{k}.json", b.id));
                    let run = crate::app::remote::Run { repo_root: &p.repo_root, models_root: &p.models_root, project: pid, task: vs_providers::Task::Speech, handle_file: &handle };
                    let (samples, done) = crate::app::remote::speak(&run, provider, &model, &project.settings.cloud_values, &say)?;
                    cost = match (cost, done.cost) { (Some(a), Some(b)) => Some(a + b), (a, b) => a.or(b) };
                    estimate = match (estimate, done.estimate) { (Some(a), Some(b)) => Some(a + b), (a, b) => a.or(b) };
                    samples
                };
                let samples = if (rate - 1.0).abs() > 1e-3 { at_rate(&samples, rate)? } else { samples };
                words.push(&say);
                live.chunk(&samples, SR);
                out.extend(samples);
            }
        }
    }
    if out.is_empty() {
        return Err(t!("speech-block-silent"));
    }
    let fitted = fit_to_cue(project, b, out)?;
    let tidy = crate::audio::trim::tidy(&fitted.samples, SR).samples.len() as f64 / SR as f64;
    let tidy_pauses = project.settings.tidy_pauses.then(|| {
        if crate::text::markup::has_explicit_pause(&b.text) {
            crate::audio::trim::tidy_keeping_pauses(&fitted.samples, SR).samples.len() as f64 / SR as f64
        } else {
            tidy
        }
    });
    let take = Take {
        n,
        created: sp::now(),
        source: "cloud".into(),
        synth_secs: started.elapsed().as_secs_f64(),
        duration: fitted.samples.len() as f64 / SR as f64,
        tidy: Some(tidy),
        tidy_pauses,
        text: b.text.clone(),
        spoken_text: Some(words.finish(&text, &lang, provider)),
        spoken_lang: Some(take_language(project, b)),
        direction: b.direction.clone(),
        // the pauses this synthesis inserted between the phrases: its sound carries them, and the check subtracts them
        inserted_silence: Some(stx::written_pause(&b.text).inserted_s),
        voice: voice.clone(),
        engine: format!("{provider}:{model}"),
        fit_stretch: fitted.stretch,
        fit_lead: fitted.lead,
        fit_over: fitted.over,
        native_speed: 1.0,
        cost,
        estimate,
        first_ms: live.first_ms(),
        heard_ms: live.heard_ms(),
        ..Default::default()
    };
    time_aloud(&live, &take);
    live.end(true);
    Ok((fitted.samples, prepared.as_ref().map(|p| serde_json::to_value(&p.ignored).unwrap_or(Value::Null)).unwrap_or(Value::Null), take))
}

/// Gemini: фразы всех блоков задачи, которые будут озвучены, заранее в кэш — обычными запросами в несколько потоков
/// или пачкой, по режиму; синтез блоков берёт звук оттуда. Фразы собираются тем же разбором, что и в
/// `synth_block_cloud`, с номерами дублей, которые получат блоки (`takes` на блок при нескольких дублях).
#[cfg(test)]
fn google_prefetch(p: &SpeechPaths, pid: &str, ids: &[String], scope: &Scope, takes: u32, progress: &dyn Fn(Value)) -> Result<(), String> {
    prefetch_series(p, pid, ids, scope, takes, progress, None)
}

fn prefetch_series(
    p: &SpeechPaths, pid: &str, ids: &[String], scope: &Scope, takes: u32, progress: &dyn Fn(Value),
    planned: Option<(&BTreeMap<&str, &Block>, &BTreeMap<String, String>)>,
) -> Result<(), String> {
    crate::jobs::check_cancelled()?;
    let project = crate::speech::load(&p.workspace, pid)?;
    let mut blocks = synthesis_candidates(p, &project, ids, scope)?;
    blocks.retain(|(_, b)| project.engine_of(b) == "google");
    let selected = blocks.iter().map(|(_, b)| b.id.as_str()).collect();
    let keys = selected_keys(p, &project, &selected)?;
    blocks.retain(|(_, b)| needs_synthesis(&project, b, &keys[&b.id], scope)
        && planned.is_none_or(|(before, initial)| before.get(b.id.as_str()).is_some_and(|old|
            unchanged_series(b, old) && initial[&b.id] == keys[&b.id])));
    if blocks.is_empty() {
        return Ok(());
    }
    let g = crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?;
    let entries = dictionary(p, &project);
    let mut phrases = Vec::new();
    for (_, b) in blocks {
        let stress = sp::stress_applies(&project, b, &b.text);
        let prepared = preparation::prepare(&b.text, &prep_opts(p, &project, project.lang_of(b), project.engine_of(b), Some(g.voice.as_str()), &entries, stress)).map_err(|e| t!("stress-failed", detail = e))?;
        let lang = crate::text::prep::block_lang(&b.text, project.lang_of(b));
        let first = b.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        for piece in stx::pieces(&prepared.text) {
            if let Piece::Say(text) = piece {
                let say = cloud_say(&text, &lang, project.engine_of(b));
                if !say.trim().is_empty() {
                    for n in first..first + takes.max(1) {
                        phrases.push((b, crate::app::google::Want { text: say.clone(), style: b.direction.trim().to_string(), n }));
                    }
                }
            }
        }
    }
    dispatch_prefetch(p, pid, scope, &keys, phrases, |wants| {
        crate::app::google::prefetch(&p.repo_root, &p.models_root, &p.workspace.join(pid), pid, &g, wants, progress).map(|_| ())
    })
}

fn dispatch_prefetch(
    p: &SpeechPaths, pid: &str, scope: &Scope, keys: &BTreeMap<String, String>,
    phrases: Vec<(&Block, crate::app::google::Want)>,
    send: impl FnOnce(&[crate::app::google::Want]) -> Result<(), String>,
) -> Result<(), String> {
    crate::jobs::check_cancelled()?;
    if phrases.is_empty() {
        return Ok(());
    }
    let fresh = crate::speech::load(&p.workspace, pid)?;
    let ids: Vec<_> = keys.keys().cloned().collect();
    let blocks = synthesis_candidates(p, &fresh, &ids, scope)?;
    let current = selected_keys(p, &fresh, &blocks.iter().map(|(_, b)| b.id.as_str()).collect())?;
    let allowed: BTreeMap<_, _> = blocks.into_iter()
        .filter(|(_, b)| fresh.engine_of(b) == "google" && current[&b.id] == keys[&b.id]
            && needs_synthesis(&fresh, b, &current[&b.id], scope))
        .map(|(_, b)| (&b.id, b)).collect();
    let wants: Vec<_> = phrases.into_iter().filter_map(|(before, want)| {
        let b = allowed.get(&before.id)?;
        unchanged_series(b, before).then_some(want)
    }).collect();
    crate::jobs::check_cancelled()?;
    if wants.is_empty() { Ok(()) } else { send(&wants) }
}
