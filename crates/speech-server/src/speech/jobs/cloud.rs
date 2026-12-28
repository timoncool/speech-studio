
pub(super) struct CloudVoice {
    model: String,
    pub(super) voice: Option<String>,
}

impl CloudVoice {
    pub(super) fn resolve(p: &SpeechPaths, project: &SpeechProject, provider: &str) -> Result<Self, String> {
        let settings = &project.settings;
        let model = settings.cloud_model.trim();
        let voice = &settings.cloud_voice;
        match provider {
            "google" => {
                let setup = crate::app::google::setup(&p.models_root, model, voice)?;
                Ok(Self { model: setup.model, voice: Some(setup.voice) })
            }
            "openrouter" => {
                let (model, voice) = crate::app::voice_synthesis::model_and_voice(&p.models_root, model, voice)?;
                Ok(Self { model, voice: Some(voice) })
            }
            "fal" | "runware" if model.is_empty() => Err(t!("cloud-no-model-chosen", provider = provider.to_string())),
            "fal" | "runware" => {
                let mut voice = None;
                for key in ["voice_id", "voiceId", "voiceID", "voice", "voice_name", "voiceName"] {
                    if let Some(value) = settings.cloud_values.get(key) {
                        let id = value.as_str().filter(|id| !id.trim().is_empty())
                            .ok_or_else(|| format!("{provider}: invalid {key}"))?;
                        if voice.as_deref().is_some_and(|previous| previous != id) {
                            return Err(format!("{provider}: conflicting voice identifiers"));
                        }
                        voice = Some(id.to_string());
                    }
                }
                Ok(Self { model: model.into(), voice })
            }
            _ => Err(t!("speech-engine-unknown", engine = provider.to_string())),
        }
    }

    fn tag(&self, project: &SpeechProject, provider: &str) -> String {
        let variant = if matches!(provider, "fal" | "runware") {
            let values = serde_json::to_vec(&project.settings.cloud_values).expect("JSON values");
            blake3::hash(&values).to_hex()[..10].to_string()
        } else {
            self.voice.clone().expect("resolved provider voice")
        };
        format!("{provider}:{}:{variant}", self.model)
    }
}

fn last_attempt(b: &Block, count: u32) -> Result<u32, String> {
    b.takes.iter().map(|t| t.n).max().unwrap_or(0).checked_add(count)
        .ok_or_else(|| format!("block {}: take number overflow", b.id))
}

/// The words a cloud engine is given for one `Piece::Say`: the same adapter the recognition verdict reads the block
/// through, so a direction note dropped from the check is dropped from the request too.
fn cloud_say(text: &str, lang: &str, engine: &str) -> String {
    stx::for_engine(text, lang, engine).0
}

/// Звук одного блока: фразы синтезом, паузы тишиной. Возвращает сэмплы (SR), что разметки проигнорировано и сводку.
/// Блок облаком: фраза за фразой, паузы и темп — как у Higgs. OpenRouter — своим клиентом, fal и Runware — через
/// каталог (`cloud`), с ручкой задачи на диске до ответа и ценой в журнале расходов.
fn synth_block_cloud(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, spoken: Option<&str>) -> Result<(Vec<f32>, Value, Take), String> {
    let original = project.blocks().find(|item| item.id == b.id).ok_or_else(|| t!("speech-fragment-edited"))?;
    if sp::active_approved(original) || original.hidden || sp::silent_for(project, original) {
        return Err(t!("speech-fragment-edited"));
    }
    let key = block_identity(p, project, original)?.into_render();
    cloud_request(p, pid, project, b, n, spoken, || {
        let fresh = crate::speech::load(&p.workspace, pid)?;
        let current = fresh.blocks().find(|item| item.id == b.id).ok_or_else(|| t!("speech-fragment-edited"))?;
        if current.hidden || !unchanged_series(current, original)
            || block_identity(p, &fresh, current)?.into_render() != key
        {
            return Err(t!("speech-fragment-edited"));
        }
        crate::jobs::check_cancelled()
    })
}

fn cloud_request(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, spoken: Option<&str>,
    guard: impl Fn() -> Result<(), String>,
) -> Result<(Vec<f32>, Value, Take), String> {
    let provider = project.engine_of(b);
    if sp::active_approved(b) || b.hidden {
        return Err(t!("speech-fragment-edited"));
    }
    crate::jobs::check_cancelled()?;
    validate_order(p, project, &[(0, b)], 1)?;
    let CloudVoice { model, voice } = CloudVoice::resolve(p, project, provider)?;
    let google = if provider == "google" {
        Some(crate::app::google::setup(&p.models_root, &model, voice.as_deref().expect("Google voice"))?)
    } else {
        None
    };
    let entries = checked_dictionary(p, project)?;
    let stress = sp::stress_applies(project, b, &b.text);
    let prepared = match spoken {
        Some(_) => None,
        None => Some(preparation::prepare(&b.text, &prep_opts(p, project, project.lang_of(b), provider, voice.as_deref(), &entries, stress)).map_err(|e| t!("stress-failed", detail = e))?),
    };
    let text = spoken.map(str::to_string).or_else(|| prepared.as_ref().map(|p| p.text.clone())).ok_or_else(|| t!("speech-block-silent"))?;
    let lang = crate::text::prep::block_lang(&b.text, project.lang_of(b));
    if sp::says_nothing(&stx::projected_speech(&text, &lang, provider, false)) {
        return Err(t!("speech-block-silent"));
    }
    let (mut out, mut rate, started) = (Vec::new(), 1.0f64, std::time::Instant::now());
    let (mut cost, mut estimate) = (None::<f64>, None::<f64>);
    let spoken_lang = take_language(project, b);
    let mut origin = take_origin::Attempt::cloud(provider, &model, voice.as_deref(), &b.direction);
    origin.catalog_controls(&project.settings.cloud_values);
    let voice = voice.unwrap_or_default();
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
                crate::jobs::check_cancelled()?;
                let samples = if let Some(g) = &google {
                    let project_dir = p.workspace.join(pid);
                    let (samples, est) = origin.google_phrase(&project_dir, &g.model, &g.voice, &say, b.direction.trim(), n, |dir| {
                        crate::app::google::phrase(&p.repo_root, &p.models_root, dir, pid, g, &say, b.direction.trim(), n)
                    })?;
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
                    let request = || {
                        #[cfg(test)]
                        if let Some(send) = cloud_order_tests::CATALOG.take() {
                            return send(provider, &say);
                        }
                        crate::app::remote::speak(&run, provider, &model, &project.settings.cloud_values, &say)
                            .map(|(samples, done)| (samples, done.submitted, done.cost, done.estimate))
                    };
                    let (samples, submitted, paid, estimated) = request()?;
                    origin.catalog_submission(Some(submitted));
                    cost = match (cost, paid) { (Some(a), Some(b)) => Some(a + b), (a, b) => a.or(b) };
                    estimate = match (estimate, estimated) { (Some(a), Some(b)) => Some(a + b), (a, b) => a.or(b) };
                    samples
                };
                let samples = if (rate - 1.0).abs() > 1e-3 { at_rate(&samples, rate)? } else { samples };
                words.sent(&say, rate);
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
        origin: Some(origin.finish(None, None, std::mem::take(&mut words.rates), fitted.stretch)?),
        spoken_text: Some(words.finish(&text, &lang, provider)),
        spoken_lang: Some(spoken_lang),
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
    prefetch_series(p, pid, ids, scope, takes, progress, None).map(|_| ())
}

fn prefetch_series(
    p: &SpeechPaths, pid: &str, ids: &[String], scope: &Scope, takes: u32, progress: &dyn Fn(Value),
    planned: Option<(&BTreeMap<&str, &Block>, &BTreeMap<String, String>)>,
) -> Result<take_origin::SynthesisSession, String> {
    crate::jobs::check_cancelled()?;
    let project = crate::speech::load(&p.workspace, pid)?;
    let mut blocks = synthesis_candidates(p, &project, ids, scope)?;
    let selected = blocks.iter().map(|(_, b)| b.id.as_str()).collect();
    let identities = job_identities(p, &project, &selected)?;
    let keys: BTreeMap<String, String> = identities.iter()
        .map(|(id, identity)| (id.clone(), identity.render.clone()))
        .collect();
    blocks.retain(|(_, b)| {
        let identity = &identities[&b.id];
        needs_synthesis(&project, b, identity.selected(), scope)
            && planned.is_none_or(|(before, initial)| before.get(b.id.as_str()).is_some_and(|old|
                unchanged_series(b, old) && initial[&b.id].as_str() == identity.render.as_str()))
    });
    validate_order(p, &project, &blocks, takes)?;
    blocks.retain(|(_, b)| project.engine_of(b) == "google");
    if blocks.is_empty() {
        return Ok(Default::default());
    }
    let g = crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?;
    let entries = checked_dictionary(p, &project)?;
    let mut phrases = Vec::new();
    for (_, b) in blocks {
        let stress = sp::stress_applies(&project, b, &b.text);
        let prepared = preparation::prepare(&b.text, &prep_opts(p, &project, project.lang_of(b), project.engine_of(b), Some(g.voice.as_str()), &entries, stress)).map_err(|e| t!("stress-failed", detail = e))?;
        let lang = crate::text::prep::block_lang(&b.text, project.lang_of(b));
        let first = last_attempt(b, 1)?;
        let last = last_attempt(b, takes)?;
        for piece in stx::pieces(&prepared.text) {
            if let Piece::Say(text) = piece {
                let say = cloud_say(&text, &lang, project.engine_of(b));
                if !say.trim().is_empty() {
                    for n in first..=last {
                        phrases.push((b, crate::app::google::Want { text: say.clone(), style: b.direction.trim().to_string(), n }));
                    }
                }
            }
        }
    }
    let mut series = take_origin::SynthesisSession::default();
    let dispatched = dispatch_prefetch(p, pid, scope, &keys, phrases, |wants| {
        series.prefetch(&p.workspace.join(pid), &g.model, &g.voice, wants, |dir, _written| {
            #[cfg(test)]
            if let Some(send) = cloud_order_tests::PREFETCH.take() {
                return send(dir, &g.voice, wants, _written);
            }
            // The current transport returns only aggregate statistics. Keep
            // its immediate cache publication and live recovery journal.
            crate::app::google::prefetch(&p.repo_root, &p.models_root, dir, pid, &g, wants, progress).map(|_| ())
        })
    })?;
    Ok(series.dispatched(dispatched))
}

fn dispatch_prefetch(
    p: &SpeechPaths, pid: &str, scope: &Scope, keys: &BTreeMap<String, String>,
    phrases: Vec<(&Block, crate::app::google::Want)>,
    send: impl FnOnce(&[crate::app::google::Want]) -> Result<(), String>,
) -> Result<std::collections::HashSet<String>, String> {
    crate::jobs::check_cancelled()?;
    if phrases.is_empty() {
        return Ok(Default::default());
    }
    let fresh = crate::speech::load(&p.workspace, pid)?;
    let ids: Vec<_> = keys.keys().cloned().collect();
    let blocks = synthesis_candidates(p, &fresh, &ids, scope)?;
    let selected = blocks.iter().map(|(_, b)| b.id.as_str()).collect();
    let identities = job_identities(p, &fresh, &selected)?;
    let allowed: BTreeMap<_, _> = blocks.into_iter()
        .filter(|(_, b)| {
            let identity = &identities[&b.id];
            fresh.engine_of(b) == "google"
                && identity.render.as_str() == keys[&b.id].as_str()
                && needs_synthesis(&fresh, b, identity.selected(), scope)
        })
        .map(|(_, b)| (&b.id, b)).collect();
    let mut dispatched = std::collections::HashSet::new();
    let mut seen = std::collections::HashSet::new();
    let wants: Vec<_> = phrases.into_iter().filter_map(|(before, want)| {
        let b = allowed.get(&before.id)?;
        if !unchanged_series(b, before) {
            return None;
        }
        dispatched.insert(b.id.clone());
        seen.insert((want.text.clone(), want.style.clone(), want.n)).then_some(want)
    }).collect();
    crate::jobs::check_cancelled()?;
    if !wants.is_empty() {
        crate::speech::validate(&fresh)?;
        crate::jobs::check_cancelled()?;
        send(&wants)?;
    }
    Ok(dispatched)
}

#[cfg(test)]
mod cloud_order_tests {
    use super::*;
    use crate::app::google::Want;
    use crate::text::pron_dict::{self, Entry};
    use std::cell::Cell;
    use std::fs;

    type Batch = Box<dyn FnOnce(&Path, &str, &[Want], &take_origin::GoogleWriter<'_>) -> Result<(), String>>;
    type Phrase = Box<dyn FnOnce(&str, &str, &str, u32) -> Result<(Vec<f32>, Option<f64>), String>>;
    type Catalog = Box<dyn FnOnce(&str, &str) -> Result<(Vec<f32>, bool, Option<f64>, Option<f64>), String>>;
    thread_local! {
        pub(super) static CATALOG: Cell<Option<Catalog>> = const { Cell::new(None) };
        pub(super) static PREFETCH: Cell<Option<Batch>> = const { Cell::new(None) };
        pub(super) static PHRASE: Cell<Option<Phrase>> = const { Cell::new(None) };
    }

    pub(super) fn fixture(root: &Path) -> (SpeechPaths, SpeechProject) {
        let paths = SpeechPaths {
            repo_root: root.into(), workspace: root.join("ws"),
            models_root: root.join("models"), voices_dir: root.join("voices"),
        };
        let mut book = sp::from_lines("Book", "cat\ndog", "Reader");
        book.settings.engine = "google".into();
        book.settings.lang = "en".into();
        book.settings.auto_stress = false;
        book.settings.cloud_voice = " Kore ".into();
        book.settings.voice = Some("Anna".into());
        for (voice, say) in [("Anna", "local"), ("Kore", "kitten")] {
            book.dictionary.push(Entry {
                id: voice.into(), voice: voice.into(), find: "cat".into(), say: say.into(), ..Default::default()
            });
        }
        book.chapters[0].blocks[0].direction = " calm ".into();
        (paths, book)
    }

    #[test]
    fn no_dispatch_for_invalid_order_or_protected_take() {
        let root = tempfile::tempdir().unwrap();
        let (p, book) = fixture(root.path());
        let ids = wanted(&book, &Scope::default());
        let pid = sp::new_id();
        PREFETCH.set(Some(Box::new(|_, _, _, _| panic!("unexpected prefetch"))));
        PHRASE.set(Some(Box::new(|_, _, _, _| panic!("unexpected phrase"))));
        for cause in ["params", "regex", "number", "pin", "provider", "global"] {
            let mut bad = book.clone();
            let second = &mut bad.chapters[0].blocks[1];
            match cause {
                "params" => {
                    let mut params = bad.settings.params.clone();
                    params.temperature = -1.0;
                    second.params = Some(params);
                }
                "regex" => bad.dictionary.push(Entry {
                    id: "bad".into(), kind: "regex".into(), find: "(".into(), say: "dog".into(), ..Default::default()
                }),
                "number" => second.takes.push(Take { n: u32::MAX - 1, ..Default::default() }),
                "pin" => second.pinned = Some(1),
                "provider" => {
                    bad.settings.cloud_voice.clear();
                    bad.settings.cloud_model = "unknown-model".into();
                    assert!(keys_cached(&p, &bad)[&ids[0]].starts_with('!'));
                }
                _ => {
                    pron_dict::save_global(&p.repo_root, &[]).unwrap();
                    fs::write(pron_dict::global_path(&p.repo_root), "{").unwrap();
                }
            }
            let path = crate::speech::project_path(&p.workspace, &pid);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, serde_json::to_vec(&bad).unwrap()).unwrap();
            assert!(google_prefetch(&p, &pid, &ids, &Scope::default(), 2, &|_| panic!()).is_err(), "{cause}");
            assert!(!takes_dir(&p, &pid).exists() && !p.workspace.join(&pid).join("cloud").exists());
        }
        assert!(PREFETCH.take().is_some() && PHRASE.take().is_some());
    }

    #[test]
    fn cancelled_phrase_and_stale_batch_never_reach_transport() {
        let root = tempfile::tempdir().unwrap();
        let (p, mut book) = fixture(root.path());
        let pid = sp::new_id();
        let before = book.clone();
        let b = before.blocks().next().unwrap();
        let keys = keys_checked(&p, &before).unwrap();
        book.settings.cloud_voice = "Puck".into();
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let wants = vec![(b, Want { text: "kitten".into(), style: "calm".into(), n: 1 })];
        let sent = dispatch_prefetch(&p, &pid, &Scope::default(), &keys, wants, |_| panic!("stale batch")).unwrap();
        assert!(sent.is_empty());
        PHRASE.set(Some(Box::new(|_, _, _, _| panic!("unexpected phrase"))));
        assert!(synth_block_cloud(&p, &pid, &before, b, 1, None).is_err());
        let error = cloud_request(&p, &pid, &before, b, 1, None, || Err(crate::jobs::CANCELLED.into())).unwrap_err();
        assert_eq!(error, crate::jobs::CANCELLED);
        assert!(PHRASE.take().is_some());
        assert!(!takes_dir(&p, &pid).exists() && !p.workspace.join(&pid).join("cloud").exists());
    }

    #[test]
    fn provider_words_and_keys_follow_the_paid_order() {
        let root = tempfile::tempdir().unwrap();
        let (p, mut book) = fixture(root.path());
        let pid = sp::new_id();
        let ids = wanted(&book, &Scope::default());
        let second = book.block_mut(&ids[1]).unwrap();
        second.takes.push(Take { n: 1, ..Default::default() });
        second.active = Some(1);
        second.review = "approved".into();
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let key = block_key(&p, &book, book.blocks().next().unwrap()).unwrap();
        for force in [false, true] {
            for selected in [None, Some(ids.clone())] {
                let scope = Scope { force, ids: selected, ..Default::default() };
                PREFETCH.set(Some(Box::new(|_, g, wants, _| {
                    assert_eq!(g, "Kore");
                    let actual: Vec<_> = wants.iter().map(|w| (w.text.as_str(), w.style.as_str(), w.n)).collect();
                    assert_eq!(actual, [("kitten", "calm", 1), ("kitten", "calm", 2)]);
                    Ok(())
                })));
                google_prefetch(&p, &pid, &ids, &scope, 2, &|_| panic!()).unwrap();
                assert!(PREFETCH.take().is_none());
            }
        }
        PHRASE.set(Some(Box::new(|g, text, style, n| {
            assert_eq!((g, text, style, n), ("Kore", "kitten", "calm", 1));
            Ok((vec![0.2; 4800], None))
        })));
        let scope = Scope { ids: Some(ids.clone()), force: true, ..Default::default() };
        let made = voice_block_in_scope(&p, &pid, &ids[0], 2, "multitake", &|_| {
            PHRASE.set(Some(Box::new(|_, _, _, _| panic!("second attempt"))));
            crate::speech::edit(&p.workspace, &pid, |fresh| {
                fresh.block_mut(&ids[0]).unwrap().review = "approved".into();
            }).unwrap();
        }, Some(&scope)).unwrap();
        assert_eq!(made, [1]);
        assert!(PHRASE.take().is_some());
        let saved = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = saved.blocks().next().unwrap();
        let take = &b.takes[0];
        assert_eq!(take.voice, "Kore");
        assert_eq!(take.engine, format!("google:{}", crate::integrations::google_tts::DEFAULT_MODEL));
        assert_eq!(take.key, key);
        assert_eq!(take.spoken_text.as_deref(), Some("kitten"));
        assert_eq!(engine_text_of(&p, &saved, b, &b.text).unwrap(), "kitten");
        let current = |project: &SpeechProject| {
            let all = keys_checked(&p, project).unwrap();
            assert_eq!(keys_cached(&p, project), all);
            assert_eq!(all[&ids[0]], block_key(&p, project, project.blocks().next().unwrap()).unwrap());
            all[&ids[0]].clone()
        };
        book.settings.voice = Some("Other".into());
        book.block_mut(&ids[0]).unwrap().own_ref = Some(sp::OwnRef { file: "ignored.wav".into(), ..Default::default() });
        assert_eq!(current(&book), key);
        book.settings.cloud_voice = "Puck".into();
        assert_ne!(current(&book), key);
        book.settings.cloud_voice = "Kore".into();
        assert_eq!(current(&book), key);
        book.settings.cloud_model = "other".into();
        assert_ne!(current(&book), key);
        book.settings.cloud_model.clear();
        book.dictionary[1].say = "kitty".into();
        assert_ne!(current(&book), key);
    }

    #[test]
    fn catalog_identifiers_and_defaults_do_not_use_the_cast() {
        let root = tempfile::tempdir().unwrap();
        let (p, mut book) = fixture(root.path());
        book.settings.cloud_voice.clear();
        let voice = |book: &SpeechProject| effective_voice(&p, book, book.blocks().next().unwrap()).unwrap().unwrap();
        assert_eq!(voice(&book), crate::app::google::setup(&p.models_root, "", "").unwrap().voice);
        book.settings.engine = "openrouter".into();
        assert_eq!(voice(&book), crate::app::voice_synthesis::model_and_voice(&p.models_root, "", "").unwrap().1);
        book.settings.cloud_voice = "Kore".into();
        assert_eq!(voice(&book), "Kore");
        book.settings.cloud_model = "catalog".into();
        for (engine, field) in [("fal", "voice_id"), ("runware", "voiceId")] {
            book.settings.engine = engine.into();
            book.settings.cloud_values.clear();
            book.settings.cloud_values.insert("a_voice_description".into(), json!("ignore"));
            book.settings.cloud_values.insert(field.into(), json!("provider"));
            assert_eq!(voice(&book), "provider");
        }
        book.settings.engine = "higgs".into();
        assert_eq!(voice(&book), "Anna");
    }
}
