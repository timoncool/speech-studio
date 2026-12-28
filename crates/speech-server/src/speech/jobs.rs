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
use crate::engines::models::{voxcpm_source, VoxSource};
use speech_engines::voxcpm::ENGINE as VOXCPM;
use super::preparation::{self, opts as prep_opts};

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
        let source = voxcpm_source(&p.models_root)?;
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
    if engine == crate::engines::models::DRAMA_TTS {
        tts_host::drama(&p.models_root)?;
    } else if engine == crate::engines::supertonic::ENGINE {
        tts_host::supertonic(&p.repo_root, &p.models_root)?;
    } else if crate::engines::qwen_tts::is_engine(engine) {
        tts_host::qwen(&p.models_root, clones, engine == crate::engines::qwen_tts::ENGINE_STRESS)?;
    } else if engine == crate::engines::audio8::ENGINE {
        tts_host::audio8(&p.repo_root, &p.models_root)?;
    } else if engine == "higgs" {
        tts_host::higgs(&p.repo_root, &p.models_root)?;
    }
    if matches!(lang, "ru" | "auto" | "") && crate::engines::stress::installed(&p.repo_root) {
        crate::engines::stress::shared(&p.models_root)?;
    }
    Ok(())
}

/// The Higgs quantization the settings pick.
pub fn higgs_quant(p: &SpeechPaths) -> String {
    crate::engines::models::resolve_tts(&p.models_root, &crate::engines::models::load_selection(&p.models_root)).1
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
include!("jobs/queue.rs");
pub(crate) mod qc_shared;
pub(crate) mod epub_overlay;
include!("jobs/checks.rs");
include!("jobs/scope.rs");
include!("jobs/timeline.rs");
include!("jobs/repair.rs");
include!("jobs/review.rs");
include!("jobs/export.rs");
#[cfg(test)]
include!("jobs/export_tail.rs");
include!("jobs/tests.rs");
#[cfg(test)]
mod voxcpm_tests;
