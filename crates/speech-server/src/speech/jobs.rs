//! Задачи Speech: синтез блоков и экспорт. Синтез перечитывает проект перед каждым блоком и пишет дубль сразу —
//! правки окна и агента во время озвучки не теряются, а окно видит блоки готовыми по одному. Сырой выход модели —
//! FLAC в `takes/`. Экспорт склеивает выбранные дубли с паузами (отрицательная — перекрытие), ставит громкость
//! пресета в два прохода и кодирует в нужный формат; блоки без звука или устаревшие экспорт не пропускает.

use super::naming::{name_keys, sequence_width, EXPORT_NAME_KEYS};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::speech::{project as sp, text as stx};
use crate::speech::project::{Block, SpeechProject, Take};
use crate::speech::text::Piece;
use crate::engines::tts_host;
use crate::engines::models::{voxcpm_source, VoxSource as BaseVox};
use crate::voices::voxcpm_apply::Route as NativeVox;
use speech_engines::voxcpm::ENGINE as VOXCPM;
use super::preparation::opts as prep_opts;

// KeyBatch selects either this tag or VoxCPM's native string signature.
// Keep recording evidence separate from the label hashed for ordinary takes.
pub(super) mod preparation {
    use crate::speech::preparation as base;
    use std::path::Path;
    pub(super) use base::{fingerprint_compiled, prepare, Opts};
    #[cfg(test)]
    pub(super) use base::{prepare_text, PrepareText};

    pub(in crate::speech) struct VoiceTag {
        pub current: String,
        base: base::VoiceTag,
    }

    impl VoiceTag {
        pub fn preset(name: &str) -> Self {
            let base = base::VoiceTag::preset(name);
            Self { current: base.current.clone(), base }
        }

        pub fn read(dir: &Path, name: Option<&str>) -> Self {
            let base = base::VoiceTag::read(dir, name);
            let mut current = base.current.clone();
            if let Some(name) = name.filter(|name| current.strip_prefix(*name).is_some_and(|s| s.starts_with('|'))) {
                let revision = crate::voices::lookup_audio(dir, name).and_then(|audio| {
                    let path = audio.ok_or_else(|| t!("speech-fragment-edited"))?;
                    crate::voices::audio_revision(&path)
                });
                current.push('\0');
                match revision {
                    Ok(hash) => current.push_str(&hash),
                    Err(error) => {
                        current.push('!');
                        current.push_str(&error);
                    }
                }
            }
            Self { current, base }
        }

        pub fn legacy(&self, created: u64, own_ref: bool) -> Option<&str> {
            self.base.legacy(created, own_ref)
        }
    }
}

mod take_origin;
pub(super) mod acting;
#[cfg(test)]
mod model_profile_keys;
pub(super) mod alignment;
pub(super) mod director_candidate;
pub(super) mod director_timing;
mod export_sources;
mod reference_bleed;
mod pace_forecast;
pub(super) mod ensemble;

pub const SR: u32 = 24_000;

#[derive(Clone)]
pub struct SpeechPaths {
    pub repo_root: PathBuf,
    pub workspace: PathBuf,
    pub voices_dir: PathBuf,
    pub models_root: PathBuf,
}

/// Loads what voicing `engine` with `voice` in `lang` takes before its first phrase: the engine as that phrase will
/// use it (a clone or the engine's own voice) and, for Russian, the stress model.
/// A phrase said aloud goes into the timings: its engine and voice, the wait the person heard, the engine's time.
fn time_aloud(live: &crate::speech::live::Phrase, take: &Take) {
    if live.is_aloud() {
        crate::app::note("tts", json!({
            "block": live.block(), "engine": take.engine, "voice": take.voice, "chars": take.text.chars().count(),
            "heard_ms": take.heard_ms, "first_ms": take.first_ms, "synth_ms": (take.synth_secs * 1000.0).round() as u64,
            "audio_secs": (take.duration * 100.0).round() / 100.0, "queue_wait_ms": crate::speech::live::queue_wait_ms(live.block()),
        }));
    }
}

/// Loads `engine` (and the stress model for Russian) ahead of its first phrase; how long it took goes into the timings.
pub fn warm(p: &SpeechPaths, engine: &str, voice: Option<&str>, lang: &str) -> Result<(), String> {
    let started = std::time::Instant::now();
    let warmed = load(p, engine, voice, lang);
    crate::app::note("load", json!({ "engine": engine, "voice": voice, "ms": started.elapsed().as_millis() as u64, "error": warmed.as_ref().err() }));
    warmed
}

fn load(p: &SpeechPaths, engine: &str, voice: Option<&str>, lang: &str) -> Result<(), String> {
    if engine == VOXCPM {
        let source = VoxRoute::Base(voxcpm_source(&p.models_root)?);
        let reference = voice.map(|name| vox_voice(&p.voices_dir, name)).transpose()?;
        crate::jobs::check_cancelled()?;
        LocalEngine::vox(p, &source)?;
        source.verify()?;
        if reference != voice.map(|name| vox_voice(&p.voices_dir, name)).transpose()? {
            return Err(t!("render-model-changed"));
        }
        return crate::jobs::check_cancelled();
    }
    let clones = voice.is_some_and(|v| crate::voices::audio_path(&p.voices_dir, v).is_some());
    let mut binding = take_origin::Binding::warming(p, engine, clones)?;
    if engine == crate::engines::models::DRAMA_TTS {
        tts_host::drama(&p.models_root)?;
    } else if engine == crate::engines::supertonic::ENGINE {
        tts_host::supertonic(&p.repo_root, &p.models_root)?;
    } else if crate::engines::qwen_tts::is_engine(engine) {
        let loaded = tts_host::qwen(&p.models_root, clones, engine == crate::engines::qwen_tts::ENGINE_STRESS)?;
        if let Some(binding) = &mut binding {
            binding.bound(&loaded.checked_tag(None)?)?;
        }
    } else if engine == speech_engines::catalog::MAT3 {
        if !matches!(lang, "ru" | "auto" | "") { return Err("unsupported_language".into()); }
        tts_host::mat3(&p.models_root)?;
        return Ok(());
    } else if engine == crate::engines::audio8::ENGINE {
        tts_host::audio8(&p.repo_root, &p.models_root)?;
    } else if engine == "higgs" {
        let loaded = tts_host::higgs(&p.repo_root, &p.models_root)?;
        if let Some(binding) = &mut binding {
            binding.bound(&loaded.checked_tag(None)?)?;
        }
    }
    if matches!(lang, "ru" | "auto" | "") && crate::engines::stress::installed(&p.repo_root) {
        crate::engines::stress::shared(&p.models_root)?;
    }
    Ok(())
}

/// The Higgs quantization the settings pick.
pub fn higgs_quant(p: &SpeechPaths) -> String {
    match tts_host::higgs_version(&p.models_root) {
        Ok(version) => version,
        Err(_) => "!unavailable".into(),
    }
}

#[cfg(test)]
impl SpeechPaths {
    pub(crate) fn higgs_listing_key(&self, book: &str) -> String {
        let mut project = sp::from_lines(book, "Hello.", "Narrator");
        project.settings.engine = "higgs".into();
        project.settings.auto_stress = false;
        keys_cached(self, &project).into_values().next().unwrap()
    }

    pub(crate) fn higgs_test_keys(&self) -> (String, String, Result<String, String>) {
        let mut project = sp::from_lines("Book", "Hello.", "Narrator");
        project.settings.engine = "higgs".into();
        project.settings.auto_stress = false;
        let block = project.blocks().next().unwrap();
        let tag = engine_tag(self, &project, project.engine_of(block));
        let key = keys_checked(self, &project).unwrap()[&block.id].clone();
        let (attempt, snapshot) = attempt_key(self, &project, block).unwrap();
        (tag, key, snapshot.map(|_| attempt))
    }
}

pub fn ref_limit(models_root: &Path) -> f64 {
    crate::engines::models::load_selection(models_root).get("higgs_ref_secs").and_then(Value::as_str).and_then(|v| v.parse::<f64>().ok()).unwrap_or(12.0)
}

/// The voice, when it is one of the engine's own voices rather than a library voice.
fn preset_of<'a>(engine: &str, voice: Option<&'a str>) -> Option<&'a str> {
    let voice = voice?;
    crate::engines::get(engine).filter(|e| e.presets.iter().any(|p| p.id == voice)).map(|_| voice)
}

include!("jobs/keys.rs");
include!("jobs/cloud.rs");
include!("jobs/synthesis.rs");

pub(super) fn stress_build(paths: &SpeechPaths, book: &SpeechProject, block: &Block) -> Result<Value, String> {
    let blocks = [(0, block)];
    let modes = crate::app::check_requirements(&paths.repo_root, &paths.models_root,
        &mode_keys(paths, book, &blocks), crate::app::Readiness::Ready).map_err(|(_, e)| e)?;
    let weights = acting::artifacts(paths, crate::engines::supertonic::ENGINE, true)?;
    Ok(json!({"modes":modes,"weights":weights}))
}

pub(super) fn stress_synth(
    paths: &SpeechPaths, pid: &str, book: &SpeechProject, block: &Block, request: &tts_host::Request,
    guard: &dyn Fn() -> Result<(), String>,
) -> Result<tts_host::Synth, String> {
    let engine = crate::engines::supertonic::ENGINE;
    if book.engine_of(block) != engine || !crate::jobs::current().is_some_and(|job| job.probe) {
        return Err("missing_contract".into());
    }
    let selection = QueuedSelection::capture_scope(paths, book, &[(0, block)], &[])?;
    let captured = JobSnapshot::capture(paths, book, block, &mut VoxInputs::default());
    selection.check_attempt(paths, book, block, &captured)?;
    let Some(JobSnapshot::Host(host)) = captured? else { return Err("missing_contract".into()) };
    let scope = Scope {
        ids: Some(vec![block.id.clone()]), force: true, seed: Some(request.fresh_seed),
        selection: Some(std::sync::Arc::new(selection)), ..Default::default()
    };
    with_dispatch(paths, pid, Some(&scope), || {
        let loaded = host.bind(&paths.repo_root, engine, request.preset)?;
        let verify = || host.verify(engine, request.preset.map(str::to_owned), &loaded.checked_tag(request.preset)?);
        verify()?;
        guard()?;
        SpeechPaths::check_dispatch()?;
        let result = tts_host::synth_for(&loaded, request, tts_host::Operation::Block { phrase: 1, joined: false })?;
        verify()?;
        Ok(result)
    })
}

pub(super) fn stress_pcm(result: &mut tts_host::Synth, seed: u64) -> Result<Vec<f32>, String> {
    if result.seed != seed || result.sr <= 0 || result.samples.is_empty() || result.flawed.is_some()
        || !result.defects.is_empty() || result.samples.iter().any(|s| !s.is_finite())
        || !result.seconds.is_finite() || !result.temperature.is_finite()
    {
        return Err("invalid_candidate".into());
    }
    let mut samples = resample_to(std::mem::take(&mut result.samples), result.sr);
    fade_edges(&mut samples, SR);
    if samples.is_empty() || samples.iter().any(|s| !s.is_finite()) || !samples.iter().any(|s| s.abs() > 0.0001) {
        return Err("invalid_candidate".into());
    }
    Ok(samples)
}

pub(super) fn stress_qc(book: &SpeechProject, block: &Block, take: &Take, decoded: PathBuf)
    -> Result<crate::audio::qc::Check, String>
{
    let mut input = qc_shared::CheckInput::prepare(take, decoded, true, |path| {
        crate::audio::wavio::read_mono_f32(path).map(|(samples, _)| samples)
    })?;
    input.asr = qc_shared::CheckAsr::Listen;
    let spoken = take.spoken_text.as_deref().ok_or("missing_contract")?;
    let spec = qc_shared::CheckSpec::for_take(book, block, take, spoken, "ru", voice_norm(book, Some(&take.voice)));
    let mut check = qc_shared::judge_input::<String>(&input, spec, None,
        |_| Err("unsupported_mode".into()), |_| Err("unsupported_mode".into()),
        |_| Err("unsupported_mode".into()), |_| Ok(None))?;
    check.passed &= check.issues.is_empty();
    Ok(check)
}
include!("jobs/queue.rs");
pub(crate) mod qc_shared;
pub(crate) mod epub_overlay;
include!("jobs/checks.rs");
include!("jobs/scope.rs");
include!("jobs/timeline.rs");
include!("jobs/repair.rs");
include!("jobs/review.rs");

// Only the render sees these overrides; the edit lock still guards the original.
fn comparison_input<'a>(
    p: &'a SpeechPaths, project: &'a SpeechProject, before: &Block, original_key: &str,
    side: &sp::AbSide, render: &'a mut Option<SpeechProject>,
) -> Result<(Block, KeyBatch<'a>, String), String> {
    let (block, mut batch) = comparison_side(p, project, before, original_key, side)?;
    let previous_voice = project.voice_of(&block);
    let mut block = block.for_render();
    if project.settings.continuation && project.voice_of(&block) != previous_voice {
        batch.sources.remove(block.id.as_str());
        if let Some(source) = sp::continuation_source(project, &block) {
            let current = project.blocks().find(|b| b.id == block.id).expect("checked comparison block");
            batch.sources.insert(&current.id, source);
        }
    }
    let post_key = batch.key_with_active(&block, None, None).0;
    let explicit_reference = side.voice.is_some();
    if explicit_reference || side.engine != crate::engines::models::DRAMA_TTS {
        block.match_previous = None;
    }
    if project.settings.one_voice || explicit_reference {
        let view = render.insert(project.clone());
        if view.settings.one_voice {
            if !explicit_reference && view.settings.continuation && view.settings.engine != side.engine {
                // Changing the target engine must not re-cast earlier winners.
                for (original, earlier) in project.blocks().zip(view.chapters.iter_mut().flat_map(|c| &mut c.blocks)) {
                    if earlier.id == block.id {
                        break;
                    }
                    if sp::voted_comparison(project, original).is_some() {
                        let active = earlier.active;
                        if let Some(choice) = earlier.takes.iter_mut().find(|t| Some(t.n) == active)
                            .and_then(|t| t.comparison.as_mut())
                        {
                            choice.bind_render_engine(&side.engine);
                        }
                    } else {
                        earlier.ab.clear();
                    }
                }
            }
            view.settings.engine.clone_from(&side.engine);
            if side.voice.is_some() {
                view.settings.voice.clone_from(&side.voice);
            }
        }
        if explicit_reference {
            block.own_ref = None;
            view.settings.continuation = false;
        }
        batch.project = view;
        batch.sources.remove(block.id.as_str());
        if let Some(source) = sp::continuation_source(batch.project, &block) {
            let current = batch.project.blocks().find(|b| b.id == block.id).ok_or_else(|| t!("speech-fragment-edited"))?;
            batch.sources.insert(current.id.as_str(), source);
        }
    }
    Ok((block, batch, post_key))
}

impl KeyBatch<'_> {
    // Keep the normal scoped preparation (including voice-specific rules),
    // replacing only the name in the tag with the identity of the recording.
    fn comparison_voice(&mut self, block: &Block) -> Result<Option<(String, String, String)>, String> {
        if block.match_previous.is_some() { return Ok(None); }
        self.library_inputs(block, |revision| revision.to_owned())
    }

    fn library_inputs(
        &mut self, block: &Block, prefix: impl FnOnce(&str) -> String,
    ) -> Result<Option<(String, String, String)>, String> {
        let engine = self.project.engine_of(block);
        let Some(voice) = self.project.voice_of(block) else { return Ok(None) };
        if preset_of(engine, Some(&voice)).is_some() {
            return Ok(None);
        }
        if !sp::comparison_replaces_reference(self.project, block) {
            if block.own_ref.as_ref().is_some_and(|reference| !reference.file.is_empty()) {
                return Ok(None);
            }
            if crate::engines::get(engine).is_some_and(|manifest| manifest.continuation)
                && self.sources.get(block.id.as_str()).is_some_and(|(_, take)| {
                    take.duration > 0.5 && take.duration <= reference_limit_for(self.paths, engine) + 0.5
                })
            {
                return Ok(None);
            }
        }
        let slot = (engine.to_owned(), Some(voice.clone()));
        fn signature<'a>(batch: &'a mut KeyBatch<'_>, slot: &(String, Option<String>)) -> Result<&'a mut String, String> {
            if slot.0 == VOXCPM {
                let name = slot.1.as_ref().expect("library voice");
                batch.vox.voices.get_mut(name).ok_or_else(|| t!("speech-fragment-edited"))?
                    .as_mut().map_err(|error| error.clone())
            } else {
                batch.tags.get_mut(slot).map(|tag| &mut tag.current).ok_or_else(|| t!("speech-fragment-edited"))
            }
        }
        let tag = signature(self, &slot)?;
        let (label, revision) = sp::voice_evidence(tag, engine, &voice);
        let Some(suffix) = label.strip_prefix(voice.as_str()).and_then(|tag| tag.strip_prefix('|')) else {
            return Ok(None);
        };
        let revision = revision?.ok_or_else(|| t!("speech-fragment-edited"))?.to_owned();
        let stable = format!("{}|{suffix}", prefix(&revision));
        let original = std::mem::replace(tag, stable);
        let inputs = self.key_with_active(block, None, None).0;
        *signature(self, &slot)? = original;
        Ok(Some((voice, inputs, revision)))
    }
}

/// The library rename migrates only the then-current block key. A side
/// that was inactive at that point must prove its own inputs when picked.
pub(super) fn reconcile_comparison_names(p: &SpeechPaths, project: &mut SpeechProject) -> Result<(), String> {
    let mut batch = None;
    let mut updates = BTreeMap::new();
    for (index, block) in project.blocks().enumerate() {
        let Some(take) = block.takes.iter().find(|t| Some(t.n) == block.active) else { continue };
        if let Some(rename) = take.recording_rename.as_ref().filter(|r| {
            r.trusted && r.key == take.key && take.comparison.is_none()
                && matches!(take.source.as_str(), "synth" | "multitake" | "retry")
        }) {
            let engine = project.engine_of(block);
            if take.engine.split(':').next() != Some(engine) || project.voice_of(block).as_deref() != Some(take.voice.as_str()) {
                continue;
            }
            if batch.is_none() {
                crate::speech::validate(project)?;
                batch = Some(KeyBatch::new(p, project)?);
            }
            let keys = batch.as_mut().expect("recording key batch");
            let key = keys.key_with_active(block, None, None).0;
            // Rebuild the saved key with its original label but today's
            // pronunciation rules, reference, engine and script.
            let prior = keys.library_inputs(block, |revision| {
                if take.key_recording.is_some() {
                    format!("{revision}|{}", rename.from)
                } else {
                    rename.from.clone()
                }
            })?;
            let expected = take.key_recording.as_deref().or(take.metadata_recording.as_deref()).or_else(|| match &take.origin {
                Some(sp::TakeOrigin::Rendered { voice: sp::VoiceOrigin::Library { audio_revision, .. }, .. }) => {
                    Some(audio_revision.as_str())
                }
                _ => None,
            });
            if prior.is_some_and(|(_, old, revision)| old == rename.key && expected == Some(revision.as_str())) {
                updates.insert(index, (take.n, key, true));
            }
            continue;
        }
        if !matches!(take.source.as_str(), "ab" | "fragment" | "patch") {
            continue;
        }
        let Some(choice) = take.comparison.as_ref() else { continue };
        let Some((name, expected, original)) = choice.pending_rename(project.engine_of(block)) else { continue };
        if project.voice_of(block).as_deref() != Some(name) {
            continue;
        }
        if batch.is_none() {
            crate::speech::validate(project)?;
            batch = Some(KeyBatch::new(p, project)?);
        }
        let keys = batch.as_mut().expect("comparison key batch");
        let key = keys.key_with_active(block, None, None).0;
        if keys.comparison_voice(block)?.is_some_and(|(_, inputs, _)| inputs == expected) {
            updates.insert(index, (take.n, key, true));
        } else if let Some(previous) = original.filter(|old| *old != take.key) {
            // Undo a bulk migration that did not check this side's scoped
            // pronunciation. Keep it pending in case those inputs return.
            updates.insert(index, (take.n, previous.to_owned(), false));
        }
    }
    drop(batch);
    if !updates.is_empty() {
        for (index, block) in project.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks).enumerate() {
            if let Some((n, key, verified)) = updates.remove(&index) {
                let take = block.takes.iter_mut().find(|t| t.n == n).ok_or_else(|| t!("speech-fragment-edited"))?;
                if verified {
                    if let Some(choice) = &mut take.comparison {
                        choice.reconciled();
                    } else {
                        take.recording_rename = None;
                    }
                }
                take.key = key;
            }
        }
    }
    Ok(())
}

pub(super) fn scoped_ab_takes(
    p: &SpeechPaths, pid: &str, id: &str, sides: &[sp::AbSide], progress: &dyn Fn(Value),
) -> Result<Value, String> {
    engine_ab::compare_bound(p, pid, id, sides, progress, |voice, lang| {
        let paths = crate::voices::VoicePaths {
            repo_root: p.repo_root.clone(), models_root: p.models_root.clone(), voices_dir: p.voices_dir.clone(),
        };
        crate::voices::transcribe_in(&paths, voice, lang, progress).map(|_| ())
    }, synth_captured_bound)
}

pub(super) mod engine_ab;
#[cfg(test)]
use engine_ab::compare_with;

include!("jobs/export.rs");
#[cfg(test)]
include!("jobs/export_tail.rs");
include!("jobs/tests.rs");
#[cfg(test)]
mod voxcpm_tests;
