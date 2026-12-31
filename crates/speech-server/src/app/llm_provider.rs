//! Провайдер LLM для стадии: своя Gemma (llama-server + mmproj), локальный OpenAI-совместимый сервер
//! пользователя (Ollama, LM Studio, vLLM) или OpenRouter. Перевод ("llm") и vision ("vision") выбираются
//! независимо (models::llm_backend): облачный перевод не требует локальных весов и не зависит от vision.
//!
//! Инвариант: путь своей Gemma неизменен (тот же ServerOpts/ubatch/mmproj). Выбранный, но не настроенный
//! провайдер (нет ключа, модели) — ошибка с причиной, а не тихий переход на другой.

use std::path::{Path, PathBuf};
use acpp_server::asset::Build;
use dub_core::proc::target::{ChildTarget, Visibility};
use crate::app::component_sessions::{devices::DeviceLease, JobSnapshot};
use crate::components::capabilities::{gemma_route, targets::{target_device, target_id, visible_cards}};
use crate::engines::{hw::{self, LocalDevice, LocalInventory}, models, profiles};
use serde_json::Value;

#[cfg(test)]
mod device_tests;
#[cfg(test)]
mod generation_tests;

use dub_llm::openrouter::Capability;
use dub_llm::{ChatClient, LlamaServer, ServerOpts};

use crate::app::localize::Localize;
use crate::app::tools::assistant::AgentJob;
use crate::engines::models::LlmBackend;

/// Режим вызова: плоский текст (перевод/ремикс) или мультимодальный (vision-анализ кадров).
#[derive(Clone, Copy, PartialEq)]
pub enum LlmMode {
    Text,
    Vision,
}

impl LlmMode {
    fn stage(self) -> &'static str {
        match self {
            LlmMode::Text => "llm",
            LlmMode::Vision => "vision",
        }
    }
}

/// Готовый провайдер: клиент чата + (для своей Gemma) живой llama-server, который глушится по Drop.
pub enum LlmProvider {
    /// Своя Gemma: сервер держим живым, пока провайдер в скоупе (Drop останавливает процесс).
    Local {
        _server: LlamaServer,
        _device: Option<DeviceLease>,
        _components: crate::app::component_sessions::JobSnapshot,
        client: ChatClient,
    },
    /// Локальный сервер пользователя или OpenRouter: только HTTP-клиент.
    Remote {
        client: ChatClient,
        label: String,
        _agent_job: Option<std::sync::Arc<AgentJob>>,
    },
}

impl LlmProvider {
    pub fn client(&self) -> &ChatClient {
        match self {
            LlmProvider::Local { client, .. } => client,
            LlmProvider::Remote { client, .. } => client,
        }
    }

    /// Кто отвечает — для строк прогресса.
    pub fn describe(&self) -> String {
        match self {
            LlmProvider::Local { .. } => "Gemma (llama-server)".to_string(),
            LlmProvider::Remote { label, .. } => label.clone(),
        }
    }
}

/// Параметры открытия провайдера (пути локальных весов + models_root для чтения настроек).
pub struct LlmOpen<'a> {
    pub llama_bin: &'a Path,
    pub mt_model: &'a Path,
    pub mmproj: &'a Path,
    pub repo_root: &'a Path,
    pub models_root: &'a Path,
}

const CUDA_MIN_GLIBC: (u32, u32) = (2, 38);

enum Placement {
    Cpu,
    Cuda { uuid: String, build: Build },
    Vulkan(u32),
}

impl Placement {
    fn resolve(inventory: &LocalInventory, target: &str) -> Result<Self, String> {
        let key = target_device(inventory, target)?;
        match inventory.resolve(&key).map_err(|_| "device_missing")? {
            LocalDevice::Cpu => Ok(Self::Cpu),
            LocalDevice::MetalAndCpu => Err("missing_contract".into()),
            LocalDevice::Vulkan(card) => Ok(Self::Vulkan(card.physical_index)),
            LocalDevice::Cuda(card) => {
                let build = match card.cuda_build.ok_or("backend_unavailable")? {
                    hw::CudaBuild::Cuda12 => Build::Cuda12,
                    hw::CudaBuild::Cuda13 => Build::Cuda13,
                };
                let mask = hw::cards::child_mask(card.id.as_ref().ok_or("identity_unknown")?)
                    .map_err(|_| "visibility_changed")?;
                // ChildMask only exposes the validated selector through Command, never via Display.
                let mut command = std::process::Command::new("llama-server");
                mask.apply_to(&mut command).map_err(|_| "visibility_changed")?;
                let uuid = command.get_envs().find(|(name, _)| *name == "CUDA_VISIBLE_DEVICES")
                    .and_then(|(_, value)| value?.to_str()).ok_or("identity_unknown")?.to_owned();
                Ok(Self::Cuda { uuid, build })
            }
        }
    }

    fn address(&self, glibc: Option<(u32, u32)>) -> Result<(Build, ChildTarget<'_>), String> {
        match self {
            Self::Cpu => Ok((Build::Cpu, ChildTarget::Cpu)),
            Self::Vulkan(index) => Ok((Build::Vulkan, ChildTarget::Vulkan { physical_index: *index })),
            Self::Cuda { uuid, build } => {
                if !matches!(build, Build::Cuda12 | Build::Cuda13) || glibc.is_some_and(|v| v < CUDA_MIN_GLIBC) {
                    return Err("backend_unavailable".into());
                }
                Ok((*build, ChildTarget::Cuda { uuid }))
            }
        }
    }
}

fn local_placement(selection: &Value) -> Result<Placement, String> {
    if selection.get("device_selection").is_some_and(|saved| !saved.is_object()) {
        return Err("invalid_device_selection".into());
    }
    let choice = models::backend(selection, "local_backend");
    if selection.get("local_backend").is_some_and(|v| !v.as_str().is_some_and(|s| models::is_selection_value("local_backend", s))) {
        return Err("invalid_backend".into());
    }
    let saved = &selection["device_selection"]["local_backend"];
    let index = selection.get("gpu_index").filter(|v| *v != "auto" && matches!(choice, "gpu" | "auto"));
    if !saved.is_null() && saved["backend"] != choice {
        return Err("selection_changed".into());
    }
    if choice == "cpu" {
        if !saved.is_null() { models::check_target(saved, &[])?; }
        return Ok(Placement::Cpu);
    }
    if let Some(index) = index {
        let index = index.as_u64().or_else(|| index.as_str()?.parse().ok())
            .filter(|index| *index < 64).ok_or("invalid_gpu_index")?;
        if saved["indexed"] != true || selection["device_selection"]["index"] != index
            || !saved["target"].is_string() || saved["target"] != selection["device_selection"]["cuda"]
        {
            return Err("identity_unknown".into());
        }
    } else if saved["indexed"] == true {
        return Err("selection_changed".into());
    }
    let inventory = hw::refresh_local_inventory();
    if !saved.is_null() && (choice != "auto" || saved["target"] != target_id("auto", ())) {
        let target = saved["target"].as_str().ok_or("device_missing")?;
        let placement = Placement::resolve(&inventory, target)?;
        return match (&placement, choice) {
            (Placement::Cuda { .. }, "gpu" | "auto") | (Placement::Vulkan(_), "vulkan") => Ok(placement),
            _ => Err("backend_unavailable".into()),
        };
    }
    let backend = if choice != "auto" {
        choice
    } else {
        if inventory.host == hw::HostPackage::MetalAndCpu {
            return Err("missing_contract".into());
        }
        let cuda = matches!(&inventory.cuda, hw::Availability::Available(list)
            if list.complete && list.cards.iter().any(|card| card.ordinal == 0 && card.cuda_build.is_some()));
        if cuda && crate::setup::glibc_version().is_none_or(|v| v >= CUDA_MIN_GLIBC) {
            "gpu"
        } else if cuda || matches!(&inventory.vulkan, hw::Availability::Available(cards)
            if cards.iter().any(|card| card.visible_index == 0 && !card.nvidia))
        {
            "vulkan"
        } else {
            return Ok(Placement::Cpu);
        }
    };
    let cards = visible_cards(&inventory);
    let mut matching = cards.iter().filter(|card| card.backend == backend && card.slot == 0);
    let card = matching.next().ok_or("device_missing")?;
    if matching.next().is_some() || !card.supported {
        return Err("backend_unavailable".into());
    }
    Placement::resolve(&inventory, &card.id)
}

const LLAMA_EXE: &str = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };

fn external_binary(o: &LlmOpen) -> Option<PathBuf> {
    std::env::var_os("SPEECH_STUDIO_LLAMA_BIN").or_else(|| std::env::var_os("DUB_STUDIO_LLAMA_BIN"))
        .map(PathBuf::from).or_else(|| {
            let setup_path = [Build::Cpu, Build::Cuda12, Build::Cuda13, Build::Vulkan].iter()
                .any(|build| o.llama_bin == crate::setup::llama_dir(o.repo_root, *build).join(LLAMA_EXE));
            (!setup_path).then(|| o.llama_bin.to_owned())
        })
}

fn selected_binary(snapshot: &JobSnapshot, unit: &str, member: &str) -> anyhow::Result<Option<PathBuf>> {
    match snapshot.acquire(unit) {
        Ok(lease) => lease.lookup(member).map(Some),
        Err(error) if error.to_string() == "not_selected" => Ok(None),
        Err(error) => Err(error),
    }
}

fn start_gemma(o: &LlmOpen, mode: LlmMode) -> Result<LlmProvider, String> {
    let external = external_binary(o);
    if let Some(path) = external.as_ref().filter(|path| !path.is_file()) {
        return Err(t!("llm-llama-server-missing", path = path.display().to_string()));
    }
    let snapshot = match crate::jobs::current_components() {
        Some(snapshot) => snapshot,
        None => crate::model_storage::sessions(o.repo_root).pin().map_err(|e| e.to_string())?,
    };
    if !snapshot.belongs_to(o.repo_root, o.models_root) {
        return Err("selection_changed".into());
    }
    let selection = models::try_load_selection(o.models_root).map_err(|e| e.to_string())?;
    let model = models::GEMMA.iter().find(|model| o.mt_model.ends_with(model.weights));
    if models::LAUNCH.get().is_some_and(|l| l.library == o.models_root && !l.unchanged()) {
        return Err("visibility_changed".into());
    }
    let mut device = None;
    let placement = if let Some(model) = model {
        let route = profiles::route_id(&gemma_route(model, mode.stage(), true));
        if let Some(plan) = snapshot.audio_assignment(&route).map_err(|e| e.to_string())? {
            if plan.request.unit != model.unit || plan.candidate.abi != model.abi {
                return Err("incompatible_abi".into());
            }
            let (lease, inventory) = snapshot.start_llama_device(&route).map_err(|e| e.to_string())?;
            device = Some(lease);
            Placement::resolve(&inventory, &plan.candidate.target_id)?
        } else {
            local_placement(&selection)?
        }
    } else {
        local_placement(&selection)?
    };
    let plan = GemmaLaunch { glibc: crate::setup::glibc_version(), snapshot: &snapshot, device: device.as_ref(), model, selection: &selection,
        placement, external, lookup: &selected_binary, visibility: Visibility::inherited() };
    let (server, client) = launch(o, mode, plan, |opts, target| {
        let server = LlamaServer::start_on(opts, target).map_err(|e| e.code().to_string())?;
        let client = ChatClient::new(server.base_url()).map_err(|e| t!("llm-chat-client", error = e.localize()))?;
        Ok((server, client))
    })?;
    Ok(LlmProvider::Local { _server: server, _device: device, _components: snapshot, client })
}

struct GemmaLaunch<'a> {
    glibc: Option<(u32, u32)>,
    snapshot: &'a JobSnapshot,
    device: Option<&'a DeviceLease>,
    model: Option<&'a models::Gemma>,
    selection: &'a Value,
    placement: Placement,
    external: Option<PathBuf>,
    lookup: &'a dyn Fn(&JobSnapshot, &str, &str) -> anyhow::Result<Option<PathBuf>>,
    visibility: Visibility,
}

fn launch<T>(
    o: &LlmOpen, mode: LlmMode, plan: GemmaLaunch<'_>,
    start: impl FnOnce(&ServerOpts, ChildTarget<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let GemmaLaunch { glibc, snapshot, device, model, selection, placement, external, lookup, visibility } = plan;
    let (build, target) = placement.address(glibc)?;
    target.validate(&visibility).map_err(|_| "visibility_changed")?;
    let binary = if let Some(path) = external {
        path
    } else {
        if crate::setup::llama_parts(build).files.is_empty() {
            return Err("backend_unavailable".into());
        }
        let unit = crate::setup::llama_unit(build);
        let member = format!("tools/{unit}/{LLAMA_EXE}");
        match lookup(snapshot, unit, &member).map_err(|error| format!("llama-server: {error:#}"))? {
            Some(path) => path,
            None if device.is_some() => return Err("missing_release".into()),
            None => o.repo_root.join(member),
        }
    };
    if !binary.is_file() {
        return Err(t!("llm-llama-server-missing", path = binary.display().to_string()));
    }
    let with_mmproj = mode == LlmMode::Vision;
    let (weights, projector) = if let Some(model) = model {
        if with_mmproj && !o.mmproj.ends_with(model.mmproj) {
            return Err("Gemma: incompatible mmproj".into());
        }
        let managed = if with_mmproj {
            snapshot.gemma_vision(model, device.map(DeviceLease::component))
        } else if let Some(device) = device {
            device.component().lookup(&format!("models/{}", model.weights))
                .map(|path| Some((path, o.mmproj.to_owned())))
        } else {
            selected_binary(snapshot, model.unit, &format!("models/{}", model.weights))
                .map(|path| path.map(|path| (path, o.mmproj.to_owned())))
        }.map_err(|error| format!("Gemma: {error:#}"))?;
        match managed {
            Some(paths) => paths,
            None => models::gemma_paths(o.models_root, &serde_json::json!({"mt": model.quant}), None, with_mmproj)
                .map_err(|error| format!("Gemma: {error:#}"))?,
        }
    } else {
        if with_mmproj {
            return Err("Gemma: unknown projector ABI".into());
        }
        (o.mt_model.to_owned(), o.mmproj.to_owned())
    };
    if !weights.is_file() {
        return Err(t!("llm-gemma-missing", path = weights.display().to_string()));
    }
    if with_mmproj && !projector.is_file() {
        return Err(t!("llm-mmproj-missing", path = projector.display().to_string()));
    }
    let mut opts = ServerOpts::new(binary, &weights);
    if target == ChildTarget::Cpu {
        opts.n_gpu_layers = 0;
    }
    let mut opts = opts
        .with_ubatch(models::selection_number(selection, "llama_ubatch").map(|f| f as u32))
        .with_log_file(llama_log_path(o.repo_root));
    if with_mmproj {
        opts = opts.with_mmproj(&projector);
    }
    let running = start(&opts, target)?;
    if let Some(device) = device {
        device.confirm(&device.assignment().candidate.target_id, device.component().generation())
            .map_err(|e| e.to_string())?;
    }
    Ok(running)
}

/// Локальный OpenAI-совместимый сервер: адрес, модель стадии, ключ из хранилища секретов — если он сохранён для
/// этого адреса.
fn open_server(o: &LlmOpen, mode: LlmMode) -> Result<LlmProvider, String> {
    let url = crate::engines::models::server_url(o.models_root);
    let model = crate::engines::models::server_model(o.models_root, mode.stage());
    if model.trim().is_empty() {
        return Err(match mode {
            LlmMode::Text => t!("llm-local-no-text-model", url = url.clone()),
            LlmMode::Vision => t!("llm-local-no-vision-model", url = url.clone()),
        });
    }
    let client = ChatClient::openai_compatible(&url, model.clone(), crate::platform::credentials::local_server_key_for(&url))
        .map_err(|e| t!("llm-local-client", error = e.localize()))?;
    Ok(LlmProvider::Remote { client, label: t!("llm-local-label", url = url.clone(), model = model.clone()), _agent_job: None })
}

/// OpenRouter: ключ, модель стадии из настроек, запись каталога (что модель принимает и как думает).
fn open_openrouter(o: &LlmOpen, mode: LlmMode) -> Result<LlmProvider, String> {
    let key = crate::engines::models::openrouter_key().ok_or_else(|| t!("llm-openrouter-no-key"))?;
    let model = crate::engines::models::openrouter_model(o.models_root, mode.stage());
    if model.trim().is_empty() {
        return Err(match mode {
            LlmMode::Text => t!("llm-openrouter-no-text-model"),
            LlmMode::Vision => t!("llm-openrouter-no-vision-model"),
        });
    }
    let capability = if mode == LlmMode::Vision { Capability::Vision } else { Capability::Text };
    let entry = crate::integrations::openrouter::describe(o.models_root, &model);
    if let Some(entry) = &entry {
        if !entry.supports(capability) {
            return Err(match mode {
                LlmMode::Text => t!("llm-openrouter-not-text", model = model.clone()),
                LlmMode::Vision => t!("llm-openrouter-not-vision", model = model.clone()),
            });
        }
    }
    let client = ChatClient::openrouter(key, model.clone())
        .map_err(|e| e.localize())?
        .with_profile(entry.as_ref().map(|entry| entry.profile()));
    Ok(LlmProvider::Remote { client, label: format!("OpenRouter · {model}"), _agent_job: None })
}

/// The agent connected over MCP: the studio's own chat client, pointed at this server's `/mcp/agent-llm`, which
/// hands each request to the application's agent broker. One attempt: a repeat would ask the agent twice.
fn open_agent(mode: LlmMode, connected: bool) -> Result<LlmProvider, String> {
    if mode == LlmMode::Vision {
        return Err(t!("llm-agent-no-vision"));
    }
    // without an agent its route answers 409, which the window would show as a bare HTTP code
    if !connected {
        return Err(t!("llm-agent-absent"));
    }
    let port = crate::app::service::bound_port().ok_or_else(|| t!("llm-agent-no-port"))?;
    let job = crate::jobs::current().map(AgentJob::bind);
    let model = job.as_ref().map_or("agent", |job| job.model.as_str());
    let client = ChatClient::openai_compatible(&format!("http://127.0.0.1:{port}/mcp/agent-llm"), model, None)
        .map_err(|e| t!("llm-local-client", error = e.localize()))?
        .with_retries(0);
    Ok(LlmProvider::Remote { client, label: t!("llm-agent-label"), _agent_job: job })
}

/// Открыть провайдер одной стадии: Text — перевод (своя Gemma без mmproj), Vision — кадры (своя Gemma с
/// mmproj). Err — человекочитаемая причина.
pub fn open(o: &LlmOpen, mode: LlmMode) -> Result<LlmProvider, String> {
    match crate::engines::models::llm_backend(o.models_root, mode.stage()) {
        LlmBackend::Local => start_gemma(o, mode),
        LlmBackend::Server => open_server(o, mode),
        LlmBackend::OpenRouter => open_openrouter(o, mode),
        LlmBackend::Agent => open_agent(mode, crate::app::tools::agent_present()),
    }
}

/// Лог llama-server рядом с логами студии: <корень>/logs/llama-server.log.
pub fn llama_log_path(repo_root: &Path) -> std::path::PathBuf {
    repo_root.join("logs").join("llama-server.log")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dub-provider-{tag}-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open_in(root: &Path, mode: LlmMode) -> Result<LlmProvider, String> {
        let missing = root.join("missing.gguf");
        open(&LlmOpen { llama_bin: &missing, mt_model: &missing, mmproj: &missing, repo_root: root, models_root: root }, mode)
    }

    fn error<T>(result: Result<T, String>) -> String {
        match result {
            Ok(_) => panic!("an error was expected"),
            Err(e) => e,
        }
    }

    #[test]
    fn the_agent_as_the_model_is_named_absent_before_any_request() {
        let _language = crate::i18n::test_language("ru");
        assert!(error(open_agent(LlmMode::Text, false)).contains("агент сейчас не подключён"));
        assert!(error(open_agent(LlmMode::Vision, true)).contains("картинки"));
    }

    #[test]
    fn a_local_server_translates_without_any_local_weights() {
        let root = scratch("server");
        crate::engines::models::set_selection(&root, "llm_provider", "server").unwrap();
        crate::engines::models::set_selection(&root, "srv_llm", "gemma3:12b").unwrap();
        let provider = open_in(&root, LlmMode::Text).unwrap();
        assert_eq!(provider.client().endpoint(), dub_llm::Endpoint::OpenAiCompatible);
        assert_eq!(provider.client().model(), Some("gemma3:12b"));
        assert!(provider.describe().contains("127.0.0.1:11434"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_chosen_provider_without_its_model_says_so() {
        let _language = crate::i18n::test_language("ru");
        let root = scratch("unset");
        crate::engines::models::set_selection(&root, "llm_provider", "server").unwrap();
        assert!(error(open_in(&root, LlmMode::Text)).contains("модель не выбрана"));
        crate::engines::models::set_selection(&root, "vision_provider", "server").unwrap();
        assert!(error(open_in(&root, LlmMode::Vision)).contains("vision"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_own_gemma_is_required_only_when_chosen() {
        let _language = crate::i18n::test_language("ru");
        let root = scratch("local");
        assert!(error(open_in(&root, LlmMode::Text)).contains("llama-server не найден"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
