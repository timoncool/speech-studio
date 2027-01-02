//! Component preparation, readiness policy and activation before engine execution.

use std::path::Path;

use serde::Serialize;
use serde_json::{json, Value};
use speech_setup::voxcpm_runner;

use crate::setup::{
    manifest, Component, ComponentStatus, Delivery, DlError, ProgressCb, Requirement, GH_LLAMA_BUILD,
};
use crate::{jobs, setup};
use crate::engines::{acpp, models};
use acpp_server::asset::Build;

// v0.6.0 identifiers are inventory keys only, never download or removal targets.
const MIGRATION: &[(&str, Build)] = &[
    ("transcribe-engine", Build::Cuda13),
    ("transcribe-engine-cuda12", Build::Cuda12),
    ("transcribe-engine-vulkan", Build::Vulkan),
    ("transcribe-engine-cpu", if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu }),
];

#[cfg(windows)]
const PRESENCE: &[&str] = &["transcribe.dll", "transcribe_engine.dll"];
#[cfg(target_os = "macos")]
const PRESENCE: &[&str] = &["libtranscribe_engine.dylib"];
#[cfg(not(any(windows, target_os = "macos")))]
const PRESENCE: &[&str] = &["libtranscribe.so"];

pub(super) fn migration_ids(ids: &[String]) -> Vec<String> {
    let mut selected = Vec::new();
    for id in ids {
        if let Some(&(_, build)) = MIGRATION.iter().find(|(old, _)| *old == id.as_str()) {
            for part in std::iter::once(acpp::component(build)).chain(acpp::runtime_component(build)) {
                if !selected.iter().any(|s| s == part) {
                    selected.push(part.to_owned());
                }
            }
        } else if !selected.contains(id) {
            selected.push(id.clone());
        }
    }
    selected
}

fn inventory_entry(path: &Path, directory: bool) -> bool {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "Cannot inspect previous ASR installation");
            return false;
        }
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    if directory { meta.is_dir() } else { meta.is_file() }
}

fn previous_servers(models: &Path) -> Vec<&'static str> {
    let mut previous = Vec::new();
    if !inventory_entry(models, true) {
        return previous;
    }
    for &(id, build) in MIGRATION {
        let dir = models.join(id);
        if inventory_entry(&dir, true) && PRESENCE.iter().any(|name| inventory_entry(&dir.join(name), false)) {
            previous.push(acpp::component(build));
        }
    }
    previous
}

pub(super) mod requirements;
pub(super) mod repair;
pub(crate) use repair::{check_requirements, Readiness, SynthesisPlan};

// ── Полный статус (для GET /setup/status) ────────────────────────────────────

/// A component this release updates, with why.
#[derive(Clone, Debug, Serialize)]
pub struct ComponentUpdate {
    pub id: String,
    pub name: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupStatus {
    pub components: Vec<ComponentStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voxcpm_training: Option<VoxcpmTraining>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requirements: Vec<requirements::Plan>,
    /// The required components this release replaces on a computer that has their earlier version, each with the
    /// reason: with them and nothing else missing, the window shows an update, not a first start.
    pub updates: Vec<ComponentUpdate>,
    /// Всё ли обязательное на месте (тогда фронт показывает обычный hero, а не «первый запуск»).
    pub ready: bool,
    /// Совокупный размер того, что ещё надо скачать (обязательное+рекомендованное, что missing и Download).
    pub download_pending: u64,
    /// Драйвер NVIDIA найден (nvcuda.dll грузится); годится ли он под CUDA 13 — в gpu.
    pub driver_ok: bool,
    /// build-строки для диагностики (llama-билд и т.п.).
    pub llama_build: String,
    /// Why the assistant runs another build than the card's (a CUDA build the system cannot start); None when it does not.
    pub llama_note: Option<String>,
    /// Папка моделей (куда кладёт «Первый запуск»).
    pub models_dir: String,
    /// Свободно на томе моделей, байт; None — ОС не ответила, место не проверяется.
    pub free_bytes: Option<u64>,
    /// Видеокарта и драйвер против требований CUDA 13.
    pub gpu: crate::engines::hw::GpuReport,
    /// Фоновая закачка (идёт, на паузе, прервана перезапуском, упала или завершилась). Заполняет обработчик.
    pub active: Option<super::downloads::DownloadJob>,
    pub queue: super::downloads::QueueSnapshot,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoxcpmTraining {
    pub component_ids: Vec<&'static str>,
    pub model_revision: Option<&'static str>,
    pub runner_revision: Option<&'static str>,
    pub reason: Option<&'static str>,
}

fn voxcpm_training(manifest: &[Component]) -> Option<VoxcpmTraining> {
    if !voxcpm_runner::SUPPORTED || !manifest.iter().any(|c| c.id == voxcpm_runner::MODEL_ID) {
        return None;
    }
    let snapshot = crate::components::packages::Snapshot::current();
    let model_revision = match snapshot.voxcpm_model_revision() {
        Ok(revision) => Some(revision),
        Err(error) => {
            tracing::debug!(%error, "VoxCPM2 training model unavailable in applied catalogue");
            None
        }
    };
    let offered = snapshot.offers_voxr();
    Some(VoxcpmTraining {
        component_ids: if offered { vec![voxcpm_runner::RUNNER, voxcpm_runner::MODEL_ID] }
            else { vec![voxcpm_runner::MODEL_ID] },
        model_revision,
        runner_revision: offered.then_some(voxcpm_runner::REV),
        reason: (!offered).then_some("unconfirmed_release_report"),
    })
}

/// Запас видеопамяти под рабочий стол и окна поверх оценки модели.
const VRAM_HEADROOM: u64 = 512 * 1024 * 1024;

/// Модели по видеопамяти карты (`total`, байт; 0 — неизвестна): каждой отмечено, влезет ли она, а в группе
/// квантов одной модели (`higgs`, `higgs-q6_k`, ...) обязательным становится самый большой влезающий вариант.
/// Группа, где не влезает ничего, готовность не держит: эта стадия идёт на сервере или в облаке. Группу, где
/// вариант уже скачан, не трогает: выбор сделан.
fn fit_to_vram(comps: &mut [ComponentStatus], total: u64) {
    if total == 0 {
        return;
    }
    let group = |id: &str| id.split('-').next().unwrap_or(id).to_string();
    for c in comps.iter_mut().filter(|c| c.vram > 0) {
        c.fits_vram = Some(c.vram + VRAM_HEADROOM <= total);
    }
    let groups: std::collections::BTreeSet<String> = comps
        .iter()
        .filter(|c| c.vram > 0 && c.requirement == Requirement::Required && c.fits_vram == Some(false))
        .map(|c| group(&c.id))
        .filter(|g| !comps.iter().any(|c| c.vram > 0 && c.installed && group(&c.id) == *g))
        .collect();
    for g in groups {
        let best = comps
            .iter()
            .filter(|c| c.vram > 0 && group(&c.id) == g && c.fits_vram == Some(true))
            .max_by_key(|c| c.vram)
            .map(|c| c.id.clone());
        for c in comps.iter_mut().filter(|c| c.vram > 0 && group(&c.id) == g) {
            if Some(&c.id) == best.as_ref() {
                c.requirement = Requirement::Required;
            } else if c.requirement == Requirement::Required {
                c.requirement = Requirement::Optional;
            }
        }
    }
}

/// Варианты одной модели (`parakeet`, `parakeet-ultra`, ...) взаимозаменяемы: скачанный вариант закрывает
/// группу, и обязательный по умолчанию больше не держит готовность — иначе выбор юзера на первом запуске
/// упирается в докачку варианта, который он не выбирал.
fn installed_variant_covers_group(comps: &mut [ComponentStatus]) {
    let group = |id: &str| id.split('-').next().unwrap_or(id).to_string();
    let covered: std::collections::BTreeSet<String> = comps.iter().filter(|c| c.vram > 0 && c.installed).map(|c| group(&c.id)).collect();
    for c in comps.iter_mut() {
        if c.vram > 0 && !c.installed && c.requirement == Requirement::Required && covered.contains(&group(&c.id)) {
            c.requirement = Requirement::Optional;
        }
    }
}

pub fn setup_status(repo_root: &Path) -> SetupStatus {
    status_from(repo_root, &crate::app::models_root(repo_root), &manifest())
}

pub(super) fn status_from(repo_root: &Path, mroot: &Path, manifest: &[Component]) -> SetupStatus {
    status_for(repo_root, mroot, manifest, true)
}

pub(super) fn status_for(repo_root: &Path, mroot: &Path, manifest: &[Component], detailed: bool) -> SetupStatus {
    let inspect = if detailed { setup::status_at } else { setup::summary_at };
    let mut comps: Vec<ComponentStatus> = manifest.iter().map(|c| {
        if c.id == voxcpm_runner::MODEL_ID {
            voxcpm_runner::model_status(repo_root, mroot, c)
        } else {
            inspect(repo_root, mroot, c)
        }
    }).collect();
    #[cfg(windows)]
    for runtime in comps.iter_mut().filter_map(|c| c.drama_runtime.as_mut()) {
        crate::components::packages::Snapshot::current().qualify_drama(runtime);
    }
    // Облачный пресет (OpenRouter) снимает ОБЯЗАТЕЛЬНОСТЬ тяжёлых локальных движков: если стадия перевода/
    // TTS идёт через облако (флаг + ключ), её локальную модель качать НЕ обязательно — не гейтит ready и не
    // преселектится на первом запуске (юзер выбрал облако -> не тянет ненужные гигабайты Gemma/Higgs).
    let cloud_llm = !crate::engines::models::local_gemma_needed(&mroot);
    let cloud_tts = crate::engines::models::cloud_tts_on(&mroot);
    let cloud_asr = crate::engines::models::openrouter_asr_on(&mroot);
    let tiny_default = !cloud_asr && super::asr::tinyasr_requested(&models::load_selection(mroot), "")
        && crate::model_storage::sessions(repo_root)
            .selected_release(super::component_sessions::tinyasr::FILE_MODEL, "q4_0").is_some();
    for c in comps.iter_mut() {
        if c.requirement != Requirement::Required {
            continue;
        }
        let is_gemma = c.id.starts_with("gemma") || c.id == "llama";
        let is_higgs = c.id.starts_with("higgs");
        let is_asr =
            c.id.starts_with("parakeet") || c.id.starts_with("crisperwhisper") || c.id == "langid";
        if (cloud_llm && is_gemma) || (cloud_tts && is_higgs) || (cloud_asr && is_asr) || (tiny_default && c.id.starts_with("parakeet")) {
            c.requirement = Requirement::Optional;
        }
    }
    // Backend локальных стадий: в CPU-режиме (без NVIDIA) CUDA-компоненты не нужны — сепарация идёт
    // CPU-сборкой, тяжёлое в облаке. CPU-движок сепарации становится рекомендованным (преселект на
    // первом запуске), а CUDA-движок + CUDA-рантайм — необязательными (не тянем лишние гигабайты).
    // В GPU-режиме наоборот: CPU-движок не нужен.
    let backend = crate::engines::models::local_backend(&mroot);
    let asr_build = (!cloud_asr).then(|| acpp::build_for(models::server_choice(mroot, "asr_backend")));
    if let Some(Err(error)) = &asr_build {
        tracing::warn!("ASR: {error}");
    }
    for c in comps.iter_mut() {
        if backend == "cpu" {
            if c.id == "bsroformer-engine-cpu" {
                c.requirement = Requirement::Recommended;
            } else if c.id == "bsroformer-engine" || c.id == "cuda-runtime" || c.id == "onnxruntime-gpu" || c.id == "cudnn" {
                c.requirement = Requirement::Optional;
            }
        } else if c.id == "bsroformer-engine-cpu" {
            c.requirement = Requirement::Optional;
        } else if c.id == "onnxruntime-gpu" || c.id == "cudnn" {
            // the process keeps the first ONNX Runtime it loads: on a GPU the CUDA build must be here before any session
            c.requirement = Requirement::Required;
        }
        if let Some(Ok(build)) = asr_build {
            if c.id == acpp::component(build) || Some(c.id.as_str()) == acpp::runtime_component(build) {
                c.requirement = Requirement::Required;
            }
        }
    }
    if backend == "gpu" {
        fit_to_vram(&mut comps, crate::engines::hw::total_vram());
    }
    installed_variant_covers_group(&mut comps);
    // A recognizer-only setup needs audio.cpp, not the synthesis weights.
    if tiny_default {
        for c in &mut comps {
            if c.requirement == Requirement::Required && (c.id == "higgs" || c.id.starts_with("higgs-q"))
                && !c.installed && !manifest.iter().find(|m| m.id == c.id)
                    .is_some_and(|m| setup::has_earlier_version_at(repo_root, mroot, m))
            {
                c.requirement = Requirement::Recommended;
            }
        }
    }
    // ready = всё СКАЧИВАЕМОЕ/бандл-обязательное на месте. External (драйвер NVIDIA) НЕ гейтит: без NVIDIA
    // приложение работает на CPU/в облаке, а старый драйвер — предупреждение на экране, а не запертый вход.
    let ready = !matches!(asr_build, Some(Err(_))) && comps
        .iter()
        .filter(|c| c.requirement == Requirement::Required && c.delivery != Delivery::External)
        .all(|c| c.installed);
    let download_pending = comps
        .iter()
        .filter(|c| c.delivery == Delivery::Download && !c.installed)
        .map(|c| c.size.saturating_sub(c.bytes_on_disk))
        .sum();
    let gpu = crate::engines::hw::gpu_report();
    let previous = previous_servers(mroot);
    let updates = comps
        .iter()
        .filter(|c| c.requirement == Requirement::Required && c.delivery == Delivery::Download && !c.installed)
        .filter(|c| previous.contains(&c.id.as_str()) ||
            manifest.iter().find(|m| m.id == c.id).is_some_and(|m| setup::has_earlier_version_at(repo_root, mroot, m)))
        .map(|c| ComponentUpdate { id: c.id.clone(), name: c.name.clone(), reason: setup::update_reason(&c.id) })
        .collect();
    SetupStatus {
        voxcpm_training: voxcpm_training(manifest),
        updates,
        requirements: if detailed { requirements::plans(repo_root, mroot, manifest, &comps) } else { Vec::new() },
        components: comps,
        ready,
        download_pending,
        driver_ok: gpu.nvidia,
        llama_build: GH_LLAMA_BUILD.to_string(),
        llama_note: crate::setup::llama_note(),
        models_dir: mroot.to_string_lossy().to_string(),
        free_bytes: crate::model_storage::space(&mroot),
        gpu,
        active: None,
        queue: Default::default(),
    }
}

pub(crate) fn remove_components(repo_root: &Path, ids: &[String]) -> Result<setup::RemovalReport, DlError> {
    let _permit = crate::model_storage::writer(repo_root)?;
    let mroot = crate::app::models_root(repo_root);
    setup::remove_files(repo_root, ids, |id| {
        let mut errors = Vec::new();
        for (engine, variant) in setup::component_selection(id) {
            if engine == "asr_engine" {
                continue;
            }
            if let Err(e) = models::clear_selection_if(&mroot, engine, &variant) {
                errors.push(format!("active.json ({engine}): {e}"));
            }
        }
        errors
    })
}

fn dependencies(root: &Path, ids: &[String], cancel: &dyn Fn() -> bool, progress: &ProgressCb) -> Result<Value, DlError> {
    let _permit = crate::model_storage::writer(root)?;
    repair::Prepared::full(root, &crate::app::models_root(root), ids, false)?.run(cancel, progress)
}

/// Скачать набор компонентов по id (идемпотентно: целые файлы закреплённой версии пропускаются, уже лежащий
/// файл перед пропуском сверяется по SHA-256). Тело синхронное: зовут фоновый поток менеджера или джоба.
/// cancel — пауза: скачанное остаётся в .part с манифестом чанков и докачивается следующим запуском.
pub fn download_components(repo_root: &Path, ids: &[String], cancel: &dyn Fn() -> bool, progress: &ProgressCb) -> Result<Value, DlError> {
    let _permit = crate::model_storage::writer(repo_root)?;
    repair::Prepared::full(repo_root, &crate::app::models_root(repo_root), &migration_ids(ids), true)?.run(cancel, progress)
}

/// Перед задачей догружаются компоненты, нужные именно ей, если их нет на диске (прогресс — в тот же SSE):
/// проверка похожести голоса — WeSpeaker, GPU-стадия без CUDA-стека — cuFFT, onnxruntime-GPU, cuDNN.
/// Докачать в задаче недостающие компоненты из списка (отмена задачи прерывает закачку).
pub(crate) fn ensure_components(repo_root: &Path, ids: &[&str], progress: &setup::ProgressCb) -> Result<(), String> {
    let selected = migration_ids(&ids.iter().map(|id| id.to_string()).collect::<Vec<_>>());
    let ids: Vec<_> = selected.iter().map(String::as_str).collect();
    ensure_components_with(repo_root, &setup::manifest(), &ids, progress, &dependencies)
}

type Download<'a> = dyn Fn(&Path, &[String], &dyn Fn() -> bool, &ProgressCb) -> Result<Value, DlError> + 'a;

fn ensure_components_with(repo_root: &Path, manifest: &[Component], ids: &[&str], progress: &ProgressCb, download: &Download<'_>) -> Result<(), String> {
    let models = crate::app::models_root(repo_root);
    for &id in ids {
        if id.starts_with("audiocpp-") && !manifest.iter().any(|c| c.id == id) {
            return Err(format!("unsupported audio.cpp build: {id}"));
        }
    }
    let need: Vec<String> = ids
        .iter()
        .filter(|id| {
            manifest
                .iter()
                .find(|c| c.id == **id)
                .is_some_and(|c| !setup::status_at(repo_root, &models, c).installed)
        })
        .map(|id| id.to_string())
        .collect();
    if need.is_empty() {
        return Ok(());
    }
    progress(json!({ "stage": "download", "msg": t!("setup-fetching-missing") }));
    let ctl = jobs::current();
    let cancel = move || ctl.as_ref().is_some_and(|c| c.is_cancelled());
    download(repo_root, &need, &cancel, progress).map(|_| ()).map_err(|e| e.detail)
}

/// Для своей Gemma: llama-server и модель «Первого запуска», если их нет; сервер пользователя и OpenRouter ничего
/// не скачивают.
pub(crate) fn ensure_llm_components(repo_root: &Path, models_root: &Path, progress: &setup::ProgressCb) -> Result<(), String> {
    ensure_llm_components_with(repo_root, models_root, progress, &dependencies)
}

fn ensure_llm_components_with(repo_root: &Path, models_root: &Path, progress: &ProgressCb, download: &Download<'_>) -> Result<(), String> {
    if models::llm_backend(models_root, "llm") != models::LlmBackend::Local {
        return Ok(());
    }
    let manifest = setup::manifest();
    let missing = |id: &str| {
        manifest
            .iter()
            .find(|c| c.id == id)
            .is_some_and(|c| !setup::component_status(repo_root, c).installed)
    };
    let (model, _) = models::resolve_mt(models_root, &models::load_selection(models_root));
    let mut need: Vec<String> = Vec::new();
    if missing("llama") {
        need.push("llama".to_string());
    }
    if !model.is_file() && missing("gemma") {
        need.push("gemma".to_string());
    }
    if need.is_empty() {
        return Ok(());
    }
    progress(json!({ "stage": "download", "msg": t!("setup-fetching-missing") }));
    let ctl = jobs::current();
    let cancel = move || ctl.as_ref().is_some_and(|c| c.is_cancelled());
    download(repo_root, &need, &cancel, progress).map_err(|e| e.detail)?;
    crate::app::augment_path_for_tools(repo_root);
    Ok(())
}

pub(crate) fn ensure_job_components(
    repo_root: &Path,
    models_root: &Path,
    similarity: bool,
    diarization: bool,
    progress: &setup::ProgressCb,
) -> Result<(), String> {
    ensure_job_components_with(repo_root, models_root, similarity, diarization, progress, &dependencies)
}

fn ensure_job_components_with(
    repo_root: &Path,
    models_root: &Path,
    similarity: bool,
    diarization: bool,
    progress: &ProgressCb,
    download: &Download<'_>,
) -> Result<(), String> {
    let manifest = setup::manifest();
    let missing = |id: &str| -> bool {
        manifest
            .iter()
            .find(|c| c.id == id)
            .map(|c| !setup::component_status(repo_root, c).installed)
            .unwrap_or(false)
    };
    let mut need: Vec<String> = Vec::new();
    if similarity && missing("wespeaker") {
        need.push("wespeaker".to_string());
    }
    // Любая локальная стадия на GPU → полный CUDA-стек: ASR грузит onnxruntime-GPU + cuDNN,
    // ggml-движки (сепарация/Higgs) — cuda-runtime (cudart/cublas/cuFFT). Без cuFFT CUDA-EP не поднимется.
    let gpu = ["sep_backend", "asr_backend"]
        .iter()
        .any(|k| models::stage_backend(models_root, k) == "gpu");
    if gpu {
        for id in ["cuda-runtime", "onnxruntime-gpu", "cudnn"] {
            if missing(id) {
                need.push(id.to_string());
            }
        }
    }
    // Диаризация идёт на сервере audio.cpp: сборка устройства диаризации и её CUDA-рантайм.
    if diarization {
        let build = crate::engines::acpp::build_for(models::server_choice(models_root, "diar_backend"))?;
        let parts = std::iter::once(crate::engines::acpp::component(build)).chain(crate::engines::acpp::runtime_component(build));
        for id in parts {
            if missing(id) && !need.iter().any(|n| n == id) {
                need.push(id.to_string());
            }
        }
    }
    // Диаризация (дубляж/транскрипт) → модель Nemotron 3 Diarization. Её сбой закачки не валит джобу:
    // анализ штатно деградирует в single-speaker и пишет об этом в журнал (см. analyze::run).
    let need_diar = diarization && missing("sortformer");
    if need.is_empty() && !need_diar {
        return Ok(());
    }
    progress(json!({ "stage": "download", "msg": t!("setup-fetching-missing") }));
    let ctl = jobs::current();
    let cancel = move || ctl.as_ref().is_some_and(|c| c.is_cancelled());
    if !need.is_empty() {
        download(repo_root, &need, &cancel, progress).map_err(|e| e.detail)?;
    }
    if need_diar {
        if let Err(e) = download(repo_root, &["sortformer".to_string()], &cancel, progress) {
            progress(json!({
                "stage": "download",
                "msg": t!("setup-diarization-missing", error = e.detail.clone()),
            }));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod repair_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod eng_setup {
    use super::*;
    use setup::{Extract, FileSpec, Marker, TransferPlan};
    use sha2::{Digest, Sha256};
    use std::fs;

    #[test]
    fn eng_setup_migration_clean_catalogue_and_legacy_inventory() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        assert!(previous_servers(&models).is_empty());
        let all = manifest();
        let cpu_build = if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu };
        for (old, build, runtime) in [
            ("transcribe-engine", Build::Cuda13, Some("cuda-runtime")),
            ("transcribe-engine-cuda12", Build::Cuda12, Some("cuda12-runtime")),
            ("transcribe-engine-vulkan", Build::Vulkan, None),
            ("transcribe-engine-cpu", cpu_build, None),
        ] {
            assert!(!all.iter().any(|c| c.id == old));
            let dir = models.join(old);
            fs::create_dir_all(&dir).unwrap();
            for name in PRESENCE {
                let path = dir.join(name);
                fs::write(&path, b"old").unwrap();
                assert_eq!(previous_servers(&models), [acpp::component(build)]);
                fs::remove_file(path).unwrap();
            }
            let server = acpp::component(build);
            let mapped = migration_ids(&[old.into(), old.into(), server.into(), "parakeet".into()]);
            let mut expected = vec![server];
            expected.extend(runtime);
            expected.push("parakeet");
            assert_eq!(mapped, expected);
            assert_eq!(migration_ids(&mapped), mapped);
        }
        let cpu = migration_ids(&["transcribe-engine-cpu".into()]);
        let server = all.iter().find(|c| c.id == cpu[0]).unwrap();
        assert!(server.files[0].url.contains("/audio.cpp/"));
        assert!(!setup::status_at(root.path(), &models, server).installed);
        assert!(!super::manifest().iter().flat_map(|c| c.files).any(|f| f.url.contains("/transcribe.cpp/")));
    }

    pub(super) fn fixture(id: &'static str, path: &'static str, bytes: &[u8], extract: Extract) -> Component {
        let size = bytes.len() as u64;
        let file = FileSpec {
            url: "https://example.invalid/offline", dest_rel: path, size, extract,
            sha256: Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect::<String>().leak(),
        };
        Component {
            id, name: id.into(), purpose: String::new(), requirement: Requirement::Required,
            delivery: Delivery::Download, size, files: vec![file].leak(), markers: &[], external_url: None,
        }
    }

    #[test]
    #[cfg(windows)]
    fn eng_setup_migration_direct_pair_is_inventory_only() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        let dir = models.join("transcribe-engine-cpu");
        fs::create_dir_all(&dir).unwrap();
        let record = dir.join("transcribe_engine.dll.json");
        let dll = dir.join("transcribe_engine.dll");
        fs::write(&record, br#"{"files":[{"path":"../other.dll"}]}"#).unwrap();
        let original = fs::read(&record).unwrap();
        assert!(previous_servers(&models).is_empty());
        fs::write(&dll, b"user").unwrap();
        assert_eq!(previous_servers(&models), [acpp::component(Build::Cpu)]);
        assert_eq!(fs::read(record).unwrap(), original);
        assert_eq!(fs::read(dll).unwrap(), b"user");
    }

    #[cfg(unix)]
    #[test]
    fn eng_setup_migration_ignores_linked_inventory() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        let outside = root.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let marker = outside.join(PRESENCE[0]);
        fs::write(&marker, b"old").unwrap();
        let dir = models.join("transcribe-engine-cpu");
        fs::create_dir_all(&dir).unwrap();
        symlink(marker, dir.join(PRESENCE[0])).unwrap();
        symlink(outside, models.join("transcribe-engine")).unwrap();
        assert!(previous_servers(&models).is_empty());
    }

    #[test]
    fn offline_update_is_atomic_and_restart_reuses_verified_weights() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let models = root.join("models");
        let legacy = models.join("transcribe-engine-cpu");
        fs::create_dir_all(&legacy).unwrap();
        let old = legacy.join(PRESENCE[0]);
        fs::write(&old, b"old").unwrap();
        let selection = models.join("active.json");
        fs::write(&selection, br#"{"asr_backend":"cpu"}"#).unwrap();
        let model = fixture("parakeet", "models/parakeet/test.gguf", b"GGUF", Extract::None);
        let weights = root.join(model.files[0].dest_rel);
        fs::create_dir_all(weights.parent().unwrap()).unwrap();
        fs::write(&weights, b"gguf").unwrap();
        assert!(!setup::status_at(root, &models, &model).installed);
        fs::write(&weights, b"GGUF").unwrap();
        let identity = setup::file_identity(root, &models, model.files[0].dest_rel).unwrap();
        let ids = migration_ids(&["transcribe-engine-cpu".into(), model.id.into()]);
        // Stored ZIP with one member, audiocpp_server.exe containing "new".
        let bytes = b"PK\x03\x04\x14\x00\x00\x00\x00\x00\x00\x00!\x00ED\xe3k\x03\x00\x00\x00\x03\x00\x00\x00\x13\x00\x00\x00audiocpp_server.exenew\
            PK\x01\x02\x14\x00\x14\x00\x00\x00\x00\x00\x00\x00!\x00ED\xe3k\x03\x00\x00\x00\x03\x00\x00\x00\x13\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00audiocpp_server.exe\
            PK\x05\x06\x00\x00\x00\x00\x01\x00\x01\x00A\x00\x00\x004\x00\x00\x00\x00\x00";
        let mut server = fixture(acpp::component(acpp::build_for("cpu").unwrap()),
            "tools/audiocpp-cpu/_server.zip", bytes, Extract::Flat);
        let program = "tools/audiocpp-cpu/audiocpp_server.exe";
        server.markers = vec![Marker { rel: program, expect: 3 }].leak();
        let clean = tempfile::tempdir().unwrap();
        let data = clean.path();
        let library = data.join("models");
        let clean_ids = [server.id.to_owned(), model.id.to_owned()];
        let clean_plan = || TransferPlan::full(data, &library, vec![server.clone(), model.clone()], &clean_ids).unwrap();
        let cache = |data: &Path, pin: &FileSpec, content: &[u8]| {
            let path = setup::part_path(data, pin);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            let mut done = path.into_os_string();
            done.push(".done");
            fs::write(done, 0u64.to_le_bytes()).unwrap();
        };
        cache(data, &server.files[0], bytes);
        cache(data, &model.files[0], b"GGUF");
        setup::fetch_plan(&clean_plan(), &|| false, &|_| {}, || Ok((None, ())), || Ok(()), |_| ()).unwrap();
        assert!(clean_plan().intact(&|| false).unwrap());
        assert_eq!(fs::read(data.join(program)).unwrap(), b"new");
        assert_eq!(fs::read(data.join(model.files[0].dest_rel)).unwrap(), b"GGUF");
        assert!(previous_servers(&library).is_empty());

        let prepare = |server: &Component| TransferPlan::full(root, &models, vec![server.clone(), model.clone()], &ids).unwrap();
        let mut large = server.clone();
        let mut file = server.files[0].clone();
        file.size = u64::MAX / 2;
        large.size = file.size;
        large.files = vec![file].leak();
        assert_eq!(prepare(&large).check_space().unwrap_err().code, "disk_space");
        let part = setup::part_path(root, &server.files[0]);
        let plan = prepare(&server);
        let run = |cancel, reject| setup::fetch_plan(&plan, &|| cancel, &|_| {}, || Ok((None, ())),
            || if reject { Err(DlError::new("rejected", "server rejected")) } else { Ok(()) }, |_| ());
        for (cancel, reject, error) in [(true, false, setup::CANCELLED), (false, false, "hash_mismatch"), (false, true, "rejected")] {
            let mut cached = bytes.to_vec();
            if error == "hash_mismatch" { cached[0] ^= 1; }
            cache(root, &server.files[0], &cached);
            assert_eq!(run(cancel, reject).unwrap_err().code, error);
            assert!(!root.join(program).exists());
            assert_eq!(fs::read(&old).unwrap(), b"old");
            assert_eq!(fs::read(&selection).unwrap(), br#"{"asr_backend":"cpu"}"#);
        }
        cache(root, &server.files[0], bytes);
        run(false, false).unwrap();
        assert_eq!(fs::read(root.join(program)).unwrap(), b"new");
        assert!(!part.exists());
        assert!(prepare(&server).intact(&|| false).unwrap());
        assert_eq!(setup::file_identity(root, &models, model.files[0].dest_rel).unwrap(), identity);
        assert_eq!(fs::read(old).unwrap(), b"old");
    }
}
