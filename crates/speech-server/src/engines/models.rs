//! Динамический резолв активного варианта модели для КАЖДОГО движка — переключение квантов.
//!
//! Порт-баг, который это чинит: пути моделей морозились в AppState при старте, а `set_opts` был
//! заглушкой — скачанный альт-квант (Higgs q6_k, Roformer Q5_0, Parakeet Ultra int8, Gemma q8_0) никогда
//! не применялся, работали только дефолты. Теперь резолв идёт ПРИ КАЖДОЙ джобе (analyze/render):
//!   env-override → сохранённый выбор (models/active.json) → скан установленного → дефолт.
//! Так «скачал/выбрал квант → применился» без рестарта сервера.
//!
//! active.json = {"tts":"q6_k","asr":"ultra-int8","mt":"q8_0","sep":"Q5_0"} — токен варианта на движок.
//! Пишется при завершении скачки компонента (setup) и при смене в дропдауне (POST /engine/select).

pub use super::asr::AsrChoice;

use serde_json::Value;
use std::path::{Path, PathBuf};

/// Прочитать сохранённый выбор вариантов (models/active.json). Нет файла/битый → пусто (=авто).
pub fn load_selection(mroot: &Path) -> Value {
    std::fs::read_to_string(mroot.join("active.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| Value::Object(Default::default()))
}



/// The chosen Qwen3-TTS talker quantisation; the first of `qwen_tts::QUANTS` when none is chosen.
pub fn qwen_quant(mroot: &Path) -> String {
    load_selection(mroot)
        .get("qwen_tts_quant")
        .and_then(|v| v.as_str())
        .filter(|v| crate::engines::qwen_tts::QUANTS.iter().any(|(q, _, _)| q == v))
        .unwrap_or(crate::engines::qwen_tts::QUANTS[0].0)
        .to_string()
}

/// Записать/обновить один слот выбора (engine -> variant) атомарно.
pub fn set_selection(mroot: &Path, engine: &str, variant: &str) -> std::io::Result<()> {
    let _held = selection_writes();
    let mut v = load_selection(mroot);
    v.as_object_mut()
        .expect("load_selection returns object")
        .insert(engine.to_string(), Value::String(variant.to_string()));
    if engine == "or_tts_on" {
        v["tts_provider"] = (if variant == "1" {
            "openrouter"
        } else {
            "local"
        })
        .into();
    }
    write_selection(mroot, &v)
}

/// Держится от чтения active.json до записи обратно (ручки настроек, агент и джобы пишут его
/// одновременно) и делит между писателями один active.json.tmp. Не реентерабелен.
pub(crate) fn selection_writes() -> std::sync::MutexGuard<'static, ()> {
    static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());
    WRITES.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Записать весь выбор атомарно (tmp + rename) под уже взятым selection_writes.
pub fn write_selection(mroot: &Path, selection: &Value) -> std::io::Result<()> {
    let _ = std::fs::create_dir_all(mroot);
    let tmp = mroot.join("active.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(selection).unwrap_or_default(),
    )?;
    std::fs::rename(&tmp, mroot.join("active.json"))?;
    apply_faces_backend(mroot);
    Ok(())
}

/// Модели кастинга (лица и голос, крейт dub-faces) идут туда же, куда локальные стадии: читают
/// DUB_FACES_BACKEND при загрузке. Ставится на старте и при каждой записи выбора — переключение без рестарта.
pub fn apply_faces_backend(mroot: &Path) {
    let backend = faces_backend_for(stage_backend(mroot, "local_backend"), crate::engines::hw::gpu_report().cuda_build.is_some());
    std::env::set_var("DUB_FACES_BACKEND", backend);
}

/// The device the casting models (dub-faces: WeSpeaker voice similarity) run on, given the stage backend and whether a
/// card here can run a CUDA build. They run on ONNX Runtime's CUDA execution provider, which fails hard (`ort
/// commit_from_file … CUDA failure 801 ; GPU=-1`) when no CUDA device is present or usable, so «gpu» without one
/// becomes «cpu» — the models run on the processor, as they do under «auto» with no card, instead of crashing the job.
/// Vulkan has no ONNX Runtime provider here and already loads them on the processor.
fn faces_backend_for(backend: &'static str, cuda_build: bool) -> &'static str {
    if backend == "gpu" && !cuda_build {
        "cpu"
    } else {
        backend
    }
}

/// Выбор для ответов API. Секреты не уходят никогда: вместо ключа OpenRouter — `or_key_set`, пароль
/// вырезан из `proxy_url`, вместо него — `proxy_password_set`.
/// `llm_provider`/`vision_provider` в ответе — действующий провайдер стадии, даже если в active.json его ещё нет
/// (прежние флаги or_llm_on/or_vision_on).
pub fn public_selection(mroot: &Path) -> Value {
    let mut public = redact_selection(
        &load_selection(mroot),
        crate::platform::credentials::openrouter_source().is_some(),
        crate::platform::credentials::proxy_password().is_some(),
    );
    let slots = public.as_object_mut().expect("redact_selection returns object");
    slots.insert(
        "google_key_set".into(),
        crate::platform::credentials::google_api_key().is_some().into(),
    );
    slots.insert("tts_provider".into(), tts_provider(mroot).into());
    for (key, stage) in [("llm_provider", "llm"), ("vision_provider", "vision")] {
        slots.insert(key.into(), Value::String(llm_backend(mroot, stage).as_str().into()),
        );
    }
    public
}

pub(crate) fn redact_selection(selection: &Value, or_key_set: bool, proxy_password_set: bool,
) -> Value {
    let mut slots = selection.as_object().cloned().unwrap_or_default();
    slots.remove("or_key");
    slots.remove("google_key");
    let mut inline_password = false;
    if let Some(url) = slots.get("proxy_url").and_then(Value::as_str).map(str::to_owned) {
        let (bare, password) = split_proxy_password(&url);
        inline_password = password.is_some();
        slots.insert("proxy_url".into(), Value::String(bare));
    }
    slots.insert("or_key_set".into(), Value::Bool(or_key_set));
    slots.insert("proxy_password_set".into(), Value::Bool(proxy_password_set || inline_password),
    );
    Value::Object(slots)
}

/// Снять слот выбора, если он указывает на этот вариант (вариант удалён — резолв возьмёт установленный).
pub fn clear_selection_if(mroot: &Path, engine: &str, variant: &str) -> std::io::Result<()> {
    let _held = selection_writes();
    let mut v = load_selection(mroot);
    let obj = v.as_object_mut().expect("load_selection returns object");
    if obj.get(engine).and_then(Value::as_str) != Some(variant) {
        return Ok(());
    }
    obj.remove(engine);
    write_selection(mroot, &v)
}

fn pick<'a>(sel: &'a Value, engine: &str) -> Option<&'a str> {
    sel.get(engine).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// Очищать ли новый голос Roformer перед клоном (настройка `voice_clean`, по умолчанию да).
pub fn voice_clean_default(mroot: &Path) -> bool {
    load_selection(mroot).get("voice_clean").and_then(Value::as_str) != Some("0")
}

/// Разрешённые слоты для прямой установки через POST /engine/select {key,value} (без скачивания):
/// переключение движка/модели/кванта + видимые в настройках лимиты RAM. Возврат true, если слот допустим.
pub fn is_selection_key(key: &str) -> bool {
    matches!(
        key,
        "tts" | "asr" | "mt" | "sep" | "asr_engine"
            // Backend КАЖДОЙ локальной стадии независимо (auto|gpu|cpu): любой движок на любой инстанс.
            // gpu = CUDA, cpu = без NVIDIA. sep=сепарация(BSRoformer CUDA/CPU-сборка), diar=диаризация
            // (Nemotron 3 Diarization в audiocpp_server), asr=локальный ASR (transcribe.cpp / CrisperWhisper в audiocpp_server).
            | "local_backend" | "sep_backend" | "diar_backend" | "asr_backend"
            | "tts_backend"     // voicing engines in audiocpp_server (Higgs): auto|gpu|vulkan|cpu
            | "fish_audio_backend" | "fish_audio_codec_window" | "fish_audio_cache" | "audio_jev_backend" | "audio_jev_context"
            | "gpu_index"       // карта NVIDIA по порядку PCI (как nvidia-smi); "auto" — как решит драйвер; со следующего запуска
            // Лимиты RAM (видимые контролы в настройках, НЕ авто-магия): против OOM на слабой памяти.
            | "cloud_daily_limit_usd" // дневной лимит облака для агентов и программ, USD; 0 — без лимита
            | "llama_ubatch"    // размер prefill-батча Gemma (меньше = меньше пиковый буфер графа prefill)
            | "higgs_ref_secs"  // длина реф-клипа клона голоса (меньше = меньше prefill Higgs; <12с спасает 32ГБ)
            | "bench"           // пер-стадийный бенчмарк (bench.json + ⏱ в журнале); галка в настройках, ВЫКЛ по умолчанию
            | "duck_on"         // дакинг фона под дубляжом (приглушать фон под речью); ВЫКЛ по умолчанию — не всем нужен
            | "qc_asr"          // "1" -> авто-проверка услышанного текста распознаванием; "0" -> выкл (быстрый синтез)
            | "qc_duration"     // "1" -> строгий контроль длительности/растяжения; "0" -> без ограничений
            | "multitake"       // "1" -> генерировать 3 дубля каждой фразы и выбирать лучший по таймингу; "0" -> один дубль (быстро)
            | "breath_on"       // "1" -> авто-вставка легких вдохов в паузах между фразами; "0" -> выкл
            | "speech_rate_on"  // "1" -> адаптация темпа генерации TTS под длину текста/слота; "0" -> дефолт темп
            | "lead_into_silence" // "1" -> не влезшая фраза начинается раньше, в тишину перед репликой, вместо ускорения
            | "emo_ref_on"      // "1" -> эмоциональный референс сцены (перенос эмоций из оригинального вокала); "0" -> выкл
            | "auto_shorten"    // "1" (по умолчанию) -> не влезшие в слот фразы рендер сокращает через LLM и озвучивает заново
            | "voice_clean"     // "1" (по умолчанию) -> новый голос (файл, микрофон) очищается Roformer перед клоном
            | "drama_vram_gb"   // видеопамять для Drama 3, ГБ; "0" (по умолчанию) — авто, см. drama_vram_limit_mb
            // Провайдер перевода и отдельно vision: local (своя Gemma) | server (локальный OpenAI-совместимый
            // сервер: Ollama, LM Studio, vLLM) | openrouter. Значение проверяет select_model.
            | "llm_provider"
            | "vision_provider"
            // Локальный OpenAI-совместимый сервер: адрес и модели из его /v1/models. Ключ — в хранилище секретов.
            | "srv_url"
            | "srv_llm"
            | "srv_vision"
            // Облачные модели (OpenRouter) — опциональная замена тяжёлого локального LLM/TTS. Всё ВЫКЛ по умолчанию.
            // Ключ OpenRouter сюда не входит: он в хранилище секретов (credentials), ручка /engine/openrouter/settings.
            | "or_llm_on"       // прежний флаг перевода через OpenRouter; читается, только пока llm_provider не задан
            | "or_llm"          // id LLM-модели перевода (напр. "google/gemini-2.5-flash")
            | "or_vision_on"    // прежний флаг vision через OpenRouter; читается, только пока vision_provider не задан
            | "or_vision"       // id vision-модели (пусто -> or_llm, если он принимает картинки)
            | "or_tts_on"       // "1" -> TTS через облако вместо локального Higgs
            | "tts_provider" | "google_tts_model" | "google_tts_mode"
            | "assistant"       // кто отвечает в панели «Ассистент»: openrouter (модель на ключе) или agent (подключённый MCP-агент)
            | "assistant_model" // модель OpenRouter ассистента
            | "tts_idle_unload_min" // через сколько минут простоя выгружать модель озвучки (0 — никогда)
            | "tts_keep_loaded" // "1" — держать модель озвучки в памяти, даже когда распознавание, разделение или режиссёр просят места
            | "live_interrupt"  // кто обрывает речь студии, когда человек говорит поверх: always | agent | never
            | "live_interrupt_ms" // сколько ждать решения агента, мс, прежде чем студия замолчит сама
            | "live_echo_guard" // как Live не слышит саму студию: gate | duplex | text
            | "live_turn"       // как Live слышит конец фразы: timer (пауза) | smart_turn (пауза и Smart Turn)
            | "qwen_tts_quant"  // квант Qwen3-TTS CustomVoice: Q4_K_M или Q8_0
            | "higgs_model"    // своя модель Higgs (GGUF с влитым LoRA): папка с *.gguf, config.json и tokenizer.json, или "none"
            | "voxcpm_lora"    // LoRA-адаптер VoxCPM2 (папка с lora_weights.safetensors и lora_config.json) или "none"
            | "voxcpm_lora_scale" // сила адаптера VoxCPM2, по умолчанию 1.0
            | "cloud_ok_speech" | "cloud_ok_listening" | "cloud_ok_director" | "cloud_ok_assistant" // разрешил ли человек отправлять стадию в облако
            | "clone_terms_ok" // принял ли человек условия клонирования голоса
            | "or_tts_model"    // id TTS-модели OpenRouter (напр. "openai/gpt-4o-mini-tts")
            | "or_tts_voice"    // голос по умолчанию для облачного TTS (напр. "alloy")
            | "or_tts_autocast" // БЕТА: автокастинг голосов по полу спикера (муж->муж/жен->жен); ВКЛ по умолчанию
            | "or_asr_on"       // "1" -> транскрипция (ASR) через OpenRouter вместо локального распознавателя
            | "or_asr"          // id STT-модели OpenRouter (напр. "openai/whisper-large-v3")
            | "or_concurrency"  // число параллельных облачных запросов (чанки в N потоков; OpenRouter ~50 конкур.)
            // Прокси (режим, тип, адрес) меняется только через /engine/proxy/settings: там пароль уходит в хранилище
            // секретов, а маршрут запросов перестраивается сразу.
    )
}

/// Допустимое значение слота, у которого значения — перечень. Для прочих слотов — любое непустое.
pub fn is_selection_value(key: &str, value: &str) -> bool {
    match key {
        "fish_audio_backend" => matches!(value, "auto" | "gpu"),
        "fish_audio_codec_window" => matches!(value, "0" | "32" | "64"),
        "fish_audio_cache" => matches!(value, "0" | "1"),
        "audio_jev_backend" => matches!(value, "auto" | "gpu" | "vulkan" | "cpu"),
        "audio_jev_context" => matches!(value, "2048" | "4096" | "8192"),
        "llm_provider" | "vision_provider" => LlmBackend::parse(value).is_some(),
        "tts_provider" => matches!(value, "local" | "openrouter" | "google"),
        "google_tts_mode" => matches!(value, "standard" | "batch" | "auto"),
        "assistant" => matches!(value, "openrouter" | "agent"),
        "cloud_ok_speech" | "cloud_ok_listening" | "cloud_ok_director" | "cloud_ok_assistant" | "clone_terms_ok" => matches!(value, "0" | "1"),
        "tts_idle_unload_min" => matches!(value, "0" | "5" | "15" | "30" | "60"),
        "tts_keep_loaded" => matches!(value, "0" | "1"),
        "qwen_tts_quant" => crate::engines::qwen_tts::QUANTS.iter().any(|(q, _, _)| *q == value),
        "higgs_model" => value == "none" || higgs_model_ok(std::path::Path::new(value)),
        "voxcpm_lora" => value == "none" || lora_adapter_ok(std::path::Path::new(value)),
        "voxcpm_lora_scale" => value.parse::<f64>().is_ok_and(|v| (0.0..=2.0).contains(&v)),
        "voice_clean" => matches!(value, "0" | "1"),
        "gpu_index" => value == "auto" || value.parse::<u32>().is_ok_and(|i| i < 64),
        "drama_vram_gb" => value.parse::<u32>().is_ok_and(|gb| gb == 0 || (DRAMA_MIN_LIMIT_GB..=256).contains(&gb)),
        "cloud_daily_limit_usd" => value.parse::<f64>().is_ok_and(|v| (0.0..=10_000.0).contains(&v)),
        "google_tts_model" => crate::integrations::google_tts::is_model_id(value),
        _ => crate::speech::floor_settings::is_value(key, value).unwrap_or(true),
    }
}

/// A Higgs model of one's own: a folder with one GGUF already carrying what the engine needs (a LoRA merged into the
/// weights offline, say), and its audio.cpp configuration and tokenizer sidecars. The path must be absolute: the server runs in
/// its own folder. Higgs cannot merge an adapter at run time, so the merge is done before and the GGUF is what speaks.
fn higgs_model_ok(path: &Path) -> bool {
    custom_gguf(path).is_some()
}

fn custom_gguf(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || !path.join("config.json").is_file() || !path.join("tokenizer.json").is_file() {
        return None;
    }
    let mut found = None;
    for entry in std::fs::read_dir(path).ok()? {
        let file = entry.ok()?.path();
        if file.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gguf")) {
            if !file.is_file() || found.is_some() {
                return None;
            }
            found = Some(file);
        }
    }
    found
}

fn higgs_custom_chosen(selection: &Value) -> Option<&str> {
    let raw = selection.get("higgs_model")?.as_str()?.trim();
    (!raw.is_empty() && raw != "none").then_some(raw)
}

// Atomic replacement can preserve both the size and the last write time.
fn hash_model_file(path: &Path, hash: &mut blake3::Hasher) -> std::io::Result<()> {
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    hash.update(&meta.len().to_le_bytes());
    hash.update(&meta.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos().to_le_bytes());
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the file owns this handle for the call and info is writable.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        for part in [info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow] {
            hash.update(&part.to_le_bytes());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        hash.update(&meta.dev().to_le_bytes());
        hash.update(&meta.ino().to_le_bytes());
    }
    Ok(())
}

// The file and its ID must describe one selection, even when the user switches folders during loading.
pub(crate) fn higgs_source(mroot: &Path) -> Result<(PathBuf, String), String> {
    let active = mroot.join("active.json");
    let selection = match std::fs::read(&active) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).map_err(|e| format!("{}: {e}", active.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Object(Default::default()),
        Err(e) => return Err(format!("{}: {e}", active.display())),
    };
    if !selection.is_object() || selection.get("higgs_model").is_some_and(|v| !v.is_string()) {
        return Err(t!("render-higgs-model-custom-missing", path = active.display().to_string()));
    }
    if let Some(raw) = higgs_custom_chosen(&selection) {
        let folder = Path::new(raw);
        let file = custom_gguf(folder).ok_or_else(|| t!("render-higgs-model-custom-missing", path = raw.to_string()))?;
        let mut hash = blake3::Hasher::new();
        for path in std::iter::once(file.clone()).chain(
            ["config.json", "tokenizer.json", "tokenizer_config.json", "higgs_audio_v2_tokenizer_config.json", "chat_template.jinja"]
                .iter().map(|name| folder.join(name)),
        ) {
            hash.update(path.as_os_str().as_encoded_bytes());
            match hash_model_file(&path, &mut hash) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && path != file
                    && !path.ends_with("config.json") && !path.ends_with("tokenizer.json") => {
                    hash.update(b"missing");
                }
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        return Ok((file, format!("custom-{}", hash.finalize().to_hex())));
    }
    let (dir, quant) = resolve_tts(mroot, &selection);
    Ok((dir.join(format!("{quant}.gguf")), quant))
}

/// A LoRA adapter VoxCPM2 can merge at session creation: a folder with `lora_weights.safetensors` and
/// `lora_config.json`, or a `.safetensors` file next to its config. The path must be absolute: the server runs in its
/// own folder, so a relative path would point there, not at the adapter.
fn lora_adapter_ok(path: &std::path::Path) -> bool {
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return false;
    }
    if path.is_dir() {
        return path.join("lora_weights.safetensors").is_file() && path.join("lora_config.json").is_file();
    }
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("safetensors"))
        && path.is_file()
        && path.parent().is_some_and(|dir| dir.join("lora_config.json").is_file())
}

/// The LoRA adapter chosen for VoxCPM2 and its strength: `none` or nothing means the engine's own voice, and an adapter
/// whose files are gone counts as none (the window says so through [`voxcpm_lora_chosen`]).
pub fn voxcpm_lora(mroot: &Path) -> Option<(PathBuf, f64)> {
    voxcpm_lora_source(mroot).ok().flatten()
}

fn voxcpm_lora_path(selection: &Value) -> Option<&str> {
    let raw = selection.get("voxcpm_lora").and_then(Value::as_str)?.trim();
    (!raw.is_empty() && raw != "none").then_some(raw)
}

pub(crate) fn voxcpm_lora_source(mroot: &Path) -> Result<Option<(PathBuf, f64)>, String> {
    let sel = load_selection(mroot);
    let Some(raw) = voxcpm_lora_path(&sel) else { return Ok(None) };
    let path = PathBuf::from(raw);
    if !lora_adapter_ok(&path) {
        return Err(raw.to_string());
    }
    let scale = sel
        .get("voxcpm_lora_scale")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|s| (0.0..=2.0).contains(s))
        .unwrap_or(1.0);
    Ok(Some((path, scale)))
}

/// The adapter path a person chose even when its files are gone: the engine is then named unavailable with that path
/// instead of speaking in the model's own voice without saying so.
pub fn voxcpm_lora_chosen(mroot: &Path) -> Option<String> {
    voxcpm_lora_path(&load_selection(mroot)).map(str::to_string)
}

/// What of the adapter the engine session holds: part of the voicing model cache key, so a change reloads the model.
pub fn voxcpm_lora_sig(mroot: &Path) -> String {
    match voxcpm_lora_source(mroot) {
        Ok(adapter) => voxcpm_adapter_key(adapter.as_ref()),
        Err(path) => format!("missing:{path}"),
    }
}

pub(crate) fn voxcpm_adapter_key(adapter: Option<&(PathBuf, f64)>) -> String {
    adapter.map_or_else(|| "none".to_owned(), |(path, scale)| format!("{}@{scale}", path.display()))
}
/// Backend конкретной локальной стадии по ключу (sep_backend/diar_backend/asr_backend): "cpu"/"gpu"
/// перекрывают; "auto"/пусто -> сначала общий local_backend, затем GPU, только если карта и драйвер годятся
/// под CUDA 13 (hw::gpu_report) — на драйвере до 580 или Pascal «авто» идёт на CPU, а не падает на CUDA.
/// Любой движок на любой инстанс — стадии независимы.
pub fn stage_backend(mroot: &Path, key: &str) -> &'static str {
    let sel = load_selection(mroot);
    let pick_bk = |k: &str| -> Option<&'static str> {
        match pick(&sel, k) {
            Some("cpu") => Some("cpu"),
            Some("vulkan") => Some("vulkan"),
            Some("gpu") | Some("cuda") => Some("gpu"),
            _ => None,
        }
    };
    pick_bk(key)
        .or_else(|| {
            if key == "local_backend" { None } else { pick_bk("local_backend") }
        })
        .unwrap_or(if crate::engines::hw::gpu_report().cuda13_ok { "gpu" } else { "cpu" })
}

/// Сборка transcribe.cpp для распознавания: выбранная (CPU, GPU — CUDA, Vulkan), а в «Авто» — CUDA на карте, где идёт
/// CUDA 13, Vulkan на любой другой карте (AMD, Intel, NVIDIA старше Turing или со старым драйвером), процессор без
/// карты. На Mac одна сборка — процессорная.
pub fn tcpp_build(mroot: &Path) -> crate::engines::tcpp_asr::Build {
    use crate::engines::tcpp_asr::Build;
    if cfg!(target_os = "macos") {
        return Build::Cpu;
    }
    let sel = load_selection(mroot);
    match pick(&sel, "asr_backend").or_else(|| pick(&sel, "local_backend")) {
        Some("cpu") => Build::Cpu,
        Some("vulkan") => Build::Vulkan,
        Some("gpu") | Some("cuda") => Build::Cuda,
        _ if crate::engines::hw::gpu_report().cuda13_ok => Build::Cuda,
        _ if crate::engines::hw::display_adapter().is_some() => Build::Vulkan,
        _ => Build::Cpu,
    }
}

/// The name of a build, as the engines' folders and the separation crate name it.
pub fn build_name(build: acpp_server::asset::Build) -> &'static str {
    match build {
        acpp_server::asset::Build::Cuda13 => "cuda13",
        acpp_server::asset::Build::Cuda12 => "cuda12",
        acpp_server::asset::Build::Vulkan => "vulkan",
        acpp_server::asset::Build::Cpu => "cpu",
        // a Mac's one build of each engine, Metal and the processor, lives in the processor build's folders
        acpp_server::asset::Build::Metal => "cpu",
    }
}

/// The separation engine's program for the separation device (`sep_backend`, see `acpp::build_for`): the card's CUDA
/// build, Vulkan or the processor's.
pub fn sep_cli(repo_root: &Path, mroot: &Path) -> Result<PathBuf, String> {
    let build = crate::engines::acpp::build_for(server_choice(mroot, "sep_backend"))?;
    Ok(dub_sep::engine_cli_of(repo_root, build_name(build)))
}


/// The components the separation device needs: its build of the separation engine and that build's CUDA runtime.
pub fn sep_components(mroot: &Path) -> Result<Vec<&'static str>, String> {
    let build = crate::engines::acpp::build_for(server_choice(mroot, "sep_backend"))?;
    let engine = match build {
        acpp_server::asset::Build::Cuda13 => "bsroformer-engine",
        acpp_server::asset::Build::Cuda12 => "bsroformer-engine-cuda12",
        acpp_server::asset::Build::Vulkan => "bsroformer-engine-vulkan",
        acpp_server::asset::Build::Cpu | acpp_server::asset::Build::Metal => "bsroformer-engine-cpu",
    };
    Ok(std::iter::once(engine).chain(crate::engines::acpp::runtime_component(build)).collect())
}

/// The device the settings choose for a stage run in audiocpp_server (`asr_backend`, `local_backend`): the stage's own
/// choice, else the common one — `cpu`, `vulkan`, `gpu` or `auto`; [`crate::engines::acpp::build_for`] turns it into
/// the server's build.
pub fn server_choice(mroot: &Path, key: &str) -> &'static str {
    let sel = load_selection(mroot);
    let choice = |k: &str| -> Option<&'static str> {
        match pick(&sel, k) {
            Some("cpu") => Some("cpu"),
            Some("vulkan") => Some("vulkan"),
            Some("gpu") | Some("cuda") => Some("gpu"),
            _ => None,
        }
    };
    choice(key).or_else(|| if key == "local_backend" { None } else { choice("local_backend") }).unwrap_or("auto")
}

/// Глобальный backend локальных стадий (обратная совместимость: пресеты/старые вызовы).
/// Per-stage: `stage_backend(mroot, "<sep|diar|asr>_backend")`.
pub fn local_backend(mroot: &Path) -> &'static str {
    stage_backend(mroot, "local_backend")
}

/// API-ключ OpenRouter: переменная окружения OPENROUTER_API_KEY, иначе хранилище секретов. Нет -> None.
pub fn openrouter_key() -> Option<String> {
    crate::platform::credentials::openrouter_api_key().map(|(key, _)| key)
}

/// Режим прокси из active.json. Прежние версии знали только proxy_on + proxy_url: включённый прокси с адресом —
/// свой, иначе — как в Windows (прежний «выключенный» прокси тоже пускал запросы по переменным окружения).
pub fn proxy_mode(sel: &Value) -> dub_llm::net::ProxyMode {
    use dub_llm::net::ProxyMode;
    if let Some(mode) = pick(sel, "proxy_mode") {
        if let Some(mode) = ProxyMode::parse(mode) {
            return mode;
        }
        tracing::error!("proxy_mode {mode:?} in active.json is not recognized; using the Windows setting");
    }
    if pick(sel, "proxy_on") == Some("1") && pick(sel, "proxy_url").is_some() {
        ProxyMode::Custom
    } else {
        ProxyMode::System
    }
}

/// Тип прокси для адреса без схемы.
pub fn proxy_kind(sel: &Value) -> dub_llm::net::ProxyKind {
    pick(sel, "proxy_kind").and_then(dub_llm::net::ProxyKind::parse).unwrap_or_default()
}

/// Адрес своего прокси, по которому идут запросы: адрес из active.json (без пароля) и пароль из хранилища.
pub(crate) fn proxy_address(sel: &Value, password: Option<&str>) -> Option<String> {
    pick(sel, "proxy_url").map(|url| proxy_with_password(url, password))
}

/// Маршрут прокси из active.json и хранилища секретов: адрес лежит без пароля, пароль подставляется из хранилища.
pub fn proxy_settings(mroot: &Path) -> dub_llm::net::ProxySettings {
    let sel = load_selection(mroot);
    dub_llm::net::ProxySettings {
        mode: proxy_mode(&sel),
        kind: proxy_kind(&sel),
        address: proxy_address(&sel, crate::platform::credentials::proxy_password().as_deref()),
    }
}

/// Сделать настройки прокси маршрутом всех запросов приложения (старт сервера и каждое сохранение формы).
/// Свой адрес, который не читается, — ошибка в лог: запросы идут напрямую, окно показывает причину.
pub fn apply_proxy_route(mroot: &Path) {
    let settings = proxy_settings(mroot);
    if settings.mode == dub_llm::net::ProxyMode::Custom {
        match dub_llm::net::normalize(settings.address.as_deref().unwrap_or_default(), settings.kind) {
            Ok(url) => tracing::info!("proxy: custom, {}", dub_llm::net::masked(url.as_str())),
            Err(e) => tracing::error!("proxy: the custom address is unreadable ({e:#}); requests go direct until it is fixed in the settings"),
        }
    } else {
        tracing::info!("proxy: {}", settings.mode.as_str());
    }
    dub_llm::net::set(settings);
}

/// Разбор `[scheme://][user[:password]@]host…` (схему ureq допускает опустить): (до userinfo, user, password,
/// после `@`).
fn proxy_userinfo(url: &str) -> Option<(&str, &str, Option<&str>, &str)> {
    let start = url.find("://").map_or(0, |scheme| scheme + 3);
    let rest = &url[start..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let at = rest[..authority_end].rfind('@')?;
    let (user, password) = match rest[..at].split_once(':') {
        Some((user, password)) => (user, Some(password)),
        None => (&rest[..at], None),
    };
    Some((&url[..start], user, password, &rest[at + 1..]))
}

/// Отделить пароль от адреса прокси: (адрес без пароля, пароль как есть — %XX раскодированы). Логин остаётся
/// в адресе.
pub fn split_proxy_password(url: &str) -> (String, Option<String>) {
    match proxy_userinfo(url) {
        Some((head, user, Some(password), tail)) => (
            format!("{head}{user}@{tail}"),
            Some(dub_llm::net::decode_userinfo(password)).filter(|p| !p.is_empty()),
        ),
        _ => (url.to_string(), None),
    }
}

/// Есть ли в адресе прокси логин (`user@`), к которому относится пароль.
pub fn proxy_has_user(url: &str) -> bool {
    proxy_userinfo(url).is_some_and(|(_, user, _, _)| !user.is_empty())
}

/// Подставить пароль (как есть, не %XX) в адрес с логином и без пароля; адрес со своим паролем или без логина —
/// как есть. Пароль кодируется %XX: с / ? # @ : адрес иначе читался бы с чужими хостом и портом.
pub fn proxy_with_password(url: &str, password: Option<&str>) -> String {
    match (proxy_userinfo(url), password.filter(|p| !p.is_empty())) {
        (Some((head, user, None, tail)), Some(password)) if !user.is_empty() => {
            format!("{head}{user}:{}@{tail}", dub_llm::net::encode_userinfo(password))
        }
        _ => url.to_string(),
    }
}

/// Кто переводит (stage "llm") или смотрит кадры (stage "vision").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlmBackend {
    /// Своя Gemma через llama-server.
    Local,
    /// Локальный OpenAI-совместимый сервер пользователя (Ollama, LM Studio, vLLM, llama-server).
    Server,
    /// OpenRouter.
    OpenRouter,
    /// The agent connected over MCP: the studio asks it what it would ask its own model, with the same
    /// instructions and answer schema (YuE2 `AssistantProvider::Agent`).
    Agent,
}

impl LlmBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            LlmBackend::Local => "local",
            LlmBackend::Server => "server",
            LlmBackend::OpenRouter => "openrouter",
            LlmBackend::Agent => "agent",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "local" => Some(LlmBackend::Local),
            "server" => Some(LlmBackend::Server),
            "openrouter" => Some(LlmBackend::OpenRouter),
            "agent" => Some(LlmBackend::Agent),
            _ => None,
        }
    }
}

/// Провайдер стадии "llm" | "vision": llm_provider / vision_provider; пока они не заданы — прежние флаги
/// or_llm_on / or_vision_on (с ключом OpenRouter), иначе своя Gemma.
pub fn llm_backend(mroot: &Path, stage: &str) -> LlmBackend {
    let key = if stage == "vision" { "vision_provider" } else { "llm_provider" };
    let sel = load_selection(mroot);
    if let Some(value) = pick(&sel, key) {
        match LlmBackend::parse(value) {
            Some(backend) => return backend,
            None => tracing::error!("{key}={value:?} in active.json is not recognized; using the old or_*_on flags"),
        }
    }
    // Прежний формат: vision шёл тем же провайдером, что перевод (or_vision_on выбирал лишь отдельную модель).
    let legacy_stage = if stage == "vision" { "llm" } else { stage };
    if openrouter_stage_on(mroot, legacy_stage) {
        LlmBackend::OpenRouter
    } else {
        LlmBackend::Local
    }
}

/// Адрес локального OpenAI-совместимого сервера по умолчанию — Ollama; LM Studio (1234), vLLM (8000) и
/// llama-server задаются в настройках.
pub const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:11434";

/// Адрес локального сервера из настроек или адрес по умолчанию.
pub fn server_url(mroot: &Path) -> String {
    pick(&load_selection(mroot), "srv_url").unwrap_or(DEFAULT_SERVER_URL).to_string()
}

/// Модель локального сервера для стадии "llm" | "vision". Пусто — не выбрана.
pub fn server_model(mroot: &Path, stage: &str) -> String {
    let key = if stage == "vision" { "srv_vision" } else { "srv_llm" };
    pick(&load_selection(mroot), key).unwrap_or("").to_string()
}

/// Нужна ли своя Gemma: перевод или vision идут через неё.
pub fn local_gemma_needed(mroot: &Path) -> bool {
    llm_backend(mroot, "llm") == LlmBackend::Local || llm_backend(mroot, "vision") == LlmBackend::Local
}

/// Включён ли облачный путь для стадии `stage` ("llm"|"vision"|"tts"|"asr") по флагу or_*_on.
/// Требует ключ OpenRouter — без ключа облако невозможно. Для "llm"/"vision" это только прежний формат
/// настроек: провайдера стадии решает `llm_backend`.
pub fn openrouter_stage_on(mroot: &Path, stage: &str) -> bool {
    if crate::platform::credentials::openrouter_source().is_none() {
        return false;
    }
    let sel = load_selection(mroot);
    let flag = match stage {
        "llm" => "or_llm_on",
        "vision" => "or_vision_on",
        "tts" => "or_tts_on",
        "asr" => "or_asr_on",
        _ => return false,
    };
    pick(&sel, flag) == Some("1")
}

pub fn tts_provider(mroot: &Path) -> &'static str {
    let sel = load_selection(mroot);
    match pick(&sel, "tts_provider") {
        Some("google") => "google",
        Some("openrouter") => "openrouter",
        Some("local") => "local",
        _ if pick(&sel, "or_tts_on") == Some("1") => "openrouter",
        _ => "local",
    }
}

pub fn cloud_tts_on(mroot: &Path) -> bool {
    tts_provider(mroot) != "local"
}

pub fn tts_model(mroot: &Path) -> String {
    if tts_provider(mroot) == "google" {
        pick(&load_selection(mroot), "google_tts_model")
            .unwrap_or("")
            .to_string()
    } else {
        openrouter_model(mroot, "tts")
    }
}

/// id облачной модели для стадии: "llm" -> or_llm; "vision" -> or_vision, пусто -> or_llm;
/// "tts" -> or_tts_model. НИКАКОГО хардкода id — модель только из выбора юзера (динамический список из
/// API, юзер выбирает сам). Пусто -> вызывающий обязан честно упасть с понятной ошибкой «модель не выбрана».
pub fn openrouter_model(mroot: &Path, stage: &str) -> String {
    let sel = load_selection(mroot);
    match stage {
        "llm" => pick(&sel, "or_llm").unwrap_or("").to_string(),
        "vision" => pick(&sel, "or_vision").or_else(|| pick(&sel, "or_llm")).unwrap_or("").to_string(),
        "tts" => pick(&sel, "or_tts_model").unwrap_or("").to_string(),
        "asr" => pick(&sel, "or_asr").unwrap_or("").to_string(),
        _ => String::new(),
    }
}

/// Включена ли облачная транскрипция (ASR через OpenRouter) — флаг + ключ + выбранная модель.
pub fn openrouter_asr_on(mroot: &Path) -> bool {
    openrouter_stage_on(mroot, "asr") && !openrouter_model(mroot, "asr").trim().is_empty()
}

/// Сколько облачных запросов гнать параллельно (чанки в N потоков). Настройка or_concurrency, дефолт 6,
/// клэмп 1..=16 (OpenRouter держит ~50 конкурентных; 6 — безопасно и быстро, юзер может поднять).
pub fn openrouter_concurrency(mroot: &Path) -> usize {
    sel_num(mroot, "or_concurrency").map(|n| n as usize).unwrap_or(6).clamp(1, 16)
}

/// Голос облачного TTS по умолчанию (or_tts_voice). Без хардкода — пусто, если не задан (при автокастинге
/// голос подбирается по полу спикера; при отсутствии и того, и другого TTS честно падает).
pub fn openrouter_tts_voice(mroot: &Path) -> String {
    pick(&load_selection(mroot), "or_tts_voice").unwrap_or("").to_string()
}

/// Прочитать числовой слот выбора (llama_ubatch/higgs_ref_secs) из active.json. Значение может лежать
/// строкой ("256") или числом — обе формы принимаем. None/пусто -> дефолт у вызывающего.
pub fn sel_num(mroot: &Path, key: &str) -> Option<f64> {
    let v = load_selection(mroot);
    match v.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// The active recogniser: Whisper chosen and CrisperWhisper downloaded — CrisperWhisper in audiocpp_server; Parakeet
/// TDT v3 and Nemotron 3.5 — in audiocpp_server, reading transcribe.cpp's GGUF; Parakeet Ultra on transcribe.cpp. Both servers
/// run the build of the recognition device. Whether the model is downloaded is `asr_util::choice_of`'s to say.
pub fn resolve_asr_choice(repo_root: &Path, mroot: &Path, sel: &Value) -> AsrChoice {
    if pick(sel, "asr_engine") == Some("whisper") && crate::engines::acpp::crisperwhisper_installed(mroot) {
        return AsrChoice::CrisperWhisper {
            repo_root: repo_root.to_path_buf(),
            models_root: mroot.to_path_buf(),
            choice: server_choice(mroot, "asr_backend"),
            build: tcpp_build(mroot),
        };
    }
    let model = crate::engines::tcpp_asr::chosen(pick(sel, "asr_engine").unwrap_or(""), pick(sel, "asr"))
        .or_else(|| crate::engines::tcpp_asr::model("parakeet-v3"))
        .expect("parakeet-v3 is in dub_asr::tcpp::MODELS");
    if crate::engines::acpp::SERVER_ASR.contains(&model.id) {
        return AsrChoice::Server {
            repo_root: repo_root.to_path_buf(),
            models_root: mroot.to_path_buf(),
            choice: server_choice(mroot, "asr_backend"),
            build: tcpp_build(mroot),
            model,
        };
    }
    AsrChoice::Ggml { models_root: mroot.to_path_buf(), build: tcpp_build(mroot), model }
}

/// Построить ASR-движок из выбора (boxed trait-object): analyze не знает деталей резолва. `prompt` — подсказка
/// распознавателю; её понимает только Whisper, Parakeet подсказок не принимает.
/// Higgs TTS: папки higgs-{q8_0,q6_k,q4_k_m}, внутри файл {q}.gguf. Возврат (каталог, квант-строка
/// для audiocpp load_model). Env SPEECH_STUDIO_HIGGS_MODEL (портатив) имеет приоритет.
pub fn resolve_tts(mroot: &Path, sel: &Value) -> (PathBuf, String) {
    if let Ok(env) = std::env::var("SPEECH_STUDIO_HIGGS_MODEL") {
        let d = PathBuf::from(env);
        let q = d
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|n| n.strip_prefix("higgs-"))
            .unwrap_or("q8_0")
            .to_string();
        return (d, q);
    }
    let has = |q: &str| {
        mroot.join(format!("higgs-{q}")).join(format!("{q}.gguf")).is_file()
    };
    let ret = |q: &str| (mroot.join(format!("higgs-{q}")), q.to_string());
    if let Some(q) = pick(sel, "tts") {
        if has(q) {
            return ret(q);
        }
    }
    for q in ["q8_0", "q6_k", "q4_k_m"] {
        if has(q) {
            return ret(q);
        }
    }
    ret("q8_0") // дефолт-fallback (может ещё не быть скачан)
}

/// Папка весов Drama 3 (apiplant/drama-q4) в каталоге моделей и id движка в проекте.
pub use speech_engines::catalog::DRAMA_TTS;

/// Видеопамять, в которую Drama 3 входит целиком: карты «24 ГБ» проходят, 20-гиговые — нет. На меньшей карте эксперты
/// модели (18 ГБ из 21) живут в оперативной памяти, а видеокарта держит кэш нужных сейчас (движок engine-0.1.3+).
pub const DRAMA_FULL_VRAM: u64 = 23 << 30;
/// Карта «6 ГБ»: остальной модели нужно около 4,8 ГБ, кэшу экспертов остаётся немного; карта «4 ГБ» не годится.
pub const DRAMA_MIN_VRAM: u64 = 11 << 29;
/// Наименьший лимит видеопамяти в настройках, ГБ: меньше — кэшу экспертов рядом с остальной моделью места нет.
pub const DRAMA_MIN_LIMIT_GB: u32 = 5;
/// Эксперты в оперативной памяти — 18 ГБ закреплённой памяти: машинам «32 ГБ» хватает, «16 ГБ» — нет.
pub const DRAMA_MIN_RAM: u64 = 28 << 30;

/// Видеопамять для Drama 3 из настроек (`drama_vram_gb`), МБ; 0 — авто: вся модель, если входит в свободную
/// видеопамять, иначе свободная без шестнадцатой доли (256 МБ–1 ГБ). Лимит не меньше полной модели держит её целиком.
pub fn drama_vram_limit_mb(mroot: &Path) -> u32 {
    pick(&load_selection(mroot), "drama_vram_gb").and_then(|v| v.parse::<u32>().ok()).map_or(0, |gb| gb.saturating_mul(1024))
}

/// Веса и движок Drama 3 на месте (последний слой весов и DLL).
pub fn drama_installed(mroot: &Path) -> bool {
    mroot.join(DRAMA_TTS).join("layer39.safetensors").is_file() && drama_dll(mroot).is_file()
}

pub fn drama_dll(mroot: &Path) -> PathBuf {
    mroot.join("drama-engine").join(if cfg!(windows) { "drama_engine.dll" } else { "libdrama_engine.so" })
}

/// Почему Drama 3 на этой машине не пойдёт: None — карта NVIDIA с CUDA 13 не меньше [`DRAMA_MIN_VRAM`], и если модель
/// не входит в видеопамять целиком (карта меньше [`DRAMA_FULL_VRAM`] или такой лимит в настройках), оперативной
/// памяти не меньше [`DRAMA_MIN_RAM`]. `SPEECH_STUDIO_SIMULATE_VRAM_GB` и `SPEECH_STUDIO_SIMULATE_RAM_GB` подменяют
/// объёмы для проверки отказа на другой машине.
pub fn drama_unavailable(mroot: &Path) -> Option<String> {
    let gpu = crate::engines::hw::gpu_report();
    let card = gpu.summary().unwrap_or_else(|| "-".to_string());
    if !gpu.cuda13_ok {
        return Some(t!("drama-needs-cuda", card = card));
    }
    let simulated = |var: &str| std::env::var(var).ok().and_then(|v| v.parse::<u64>().ok()).map(|gb| gb << 30);
    let gb = |bytes: u64| format!("{:.0}", bytes as f64 / (1u64 << 30) as f64);
    let vram = simulated("SPEECH_STUDIO_SIMULATE_VRAM_GB").unwrap_or_else(crate::engines::hw::total_vram);
    if vram < DRAMA_MIN_VRAM {
        return Some(t!("drama-needs-vram", card = card, gb = gb(vram)));
    }
    let limit = drama_vram_limit_mb(mroot) as u64 * (1 << 20);
    if vram < DRAMA_FULL_VRAM || (limit > 0 && limit < DRAMA_FULL_VRAM) {
        let ram = simulated("SPEECH_STUDIO_SIMULATE_RAM_GB").unwrap_or_else(crate::engines::hw::total_ram);
        if ram < DRAMA_MIN_RAM {
            return Some(t!("drama-needs-ram", gb = gb(ram)));
        }
    }
    None
}

/// Roformer сепарация: models/bsroformer/voc_fv6-{Q8_0,Q5_0,Q4_0}.gguf (все в одном каталоге).
/// Env SPEECH_STUDIO_BSROFORMER_MODEL имеет приоритет.
pub fn resolve_sep(mroot: &Path, sel: &Value) -> PathBuf {
    if let Ok(env) = std::env::var("SPEECH_STUDIO_BSROFORMER_MODEL") {
        return PathBuf::from(env);
    }
    let f = |q: &str| mroot.join("bsroformer").join(format!("voc_fv6-{q}.gguf"));
    if let Some(q) = pick(sel, "sep") {
        let p = f(q);
        if p.is_file() {
            return p;
        }
    }
    for q in ["Q8_0", "Q5_0", "Q4_0"] {
        let p = f(q);
        if p.is_file() {
            return p;
        }
    }
    f("Q8_0")
}

/// Gemma MT + vision: папки mt-q8_0/mt-q6_k/mt-q5_0 + mt (q4_0-дефолт). Возврат (модель, mmproj).
/// Каталог годится, только если есть И модель, И mmproj (полускачанный игнорируется). Имя файла не
/// важно — берём любой .gguf (mmproj по подстроке). Env-root уже учтён в mroot.
pub fn resolve_mt(mroot: &Path, sel: &Value) -> (PathBuf, PathBuf) {
    let dir_for = |q: &str| {
        if q == "q4_0" { mroot.join("mt") } else { mroot.join(format!("mt-{q}")) }
    };
    let find = |dir: &Path, want_mmproj: bool| -> Option<PathBuf> {
        let mut hit: Option<PathBuf> = None;
        for e in std::fs::read_dir(dir).ok()?.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("gguf") {
                continue;
            }
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            if name.contains("mmproj") == want_mmproj
                && hit.as_ref().map(|h| p < *h).unwrap_or(true)
            {
                hit = Some(p);
            }
        }
        hit
    };
    let try_dir = |q: &str| {
        let d = dir_for(q);
        match (find(&d, false), find(&d, true)) {
            (Some(m), Some(mm)) => Some((m, mm)),
            _ => None,
        }
    };
    if let Some(q) = pick(sel, "mt") {
        if let Some(r) = try_dir(q) {
            return r;
        }
    }
    for q in ["q8_0", "q6_k", "q5_0", "q4_0"] {
        if let Some(r) = try_dir(q) {
            return r;
        }
    }
    (
        mroot.join("mt").join("gemma-4-12b-it-qat-q4_0.gguf"),
        mroot.join("mt").join("mmproj-gemma-4-12b-it-qat-q4_0.gguf"),
    )
}

#[cfg(test)]
mod faces_backend_tests {
    use super::faces_backend_for;

    /// On a computer with no card that runs a CUDA build, the casting models' «gpu» becomes «cpu» so ONNX Runtime does
    /// not try the CUDA provider and crash; with such a card «gpu» stays, and «cpu»/«vulkan» are left as they are.
    #[test]
    fn gpu_without_a_cuda_card_runs_the_casting_models_on_the_processor() {
        assert_eq!(faces_backend_for("gpu", false), "cpu");
        assert_eq!(faces_backend_for("gpu", true), "gpu");
        assert_eq!(faces_backend_for("cpu", false), "cpu");
        assert_eq!(faces_backend_for("vulkan", false), "vulkan");
    }
}

#[cfg(test)]
mod asr_variant_tests {
    use super::*;


    fn file_of(sel: Value) -> &'static str {
        match resolve_asr_choice(Path::new("."), Path::new("no-models"), &sel) {
            AsrChoice::Ggml { model, .. } | AsrChoice::Server { model, .. } => model.file,
            other => panic!("{}", other.describe()),
        }
    }

    #[test]
    fn a_higgs_model_of_ones_own_is_a_folder_with_one_gguf_and_its_sidecars() {
        let folder = tempfile::tempdir().unwrap();
        let model = folder.path().join("higgs-lora");
        std::fs::create_dir_all(&model).unwrap();
        std::fs::write(model.join("merged-q8_0.gguf"), b"x").unwrap();
        std::fs::write(model.join("config.json"), b"{}").unwrap();
        std::fs::write(model.join("tokenizer.json"), b"{}").unwrap();
        let models = folder.path().join("models");
        std::fs::create_dir_all(&models).unwrap();
        assert!(is_selection_value("higgs_model", &model.display().to_string()));
        assert!(!is_selection_value("higgs_model", "higgs-lora"), "a relative path would point into the server's folder");
        set_selection(&models, "higgs_model", &model.display().to_string()).unwrap();
        assert_eq!(custom_gguf(&model), Some(model.join("merged-q8_0.gguf")));
        assert_eq!(crate::engines::acpp::higgs_gguf(&models).unwrap(), model.join("merged-q8_0.gguf"));
        let identity = higgs_source(&models).unwrap().1;
        let merged = model.join("merged-q8_0.gguf");
        let replacement = model.join("replacement.part");
        std::fs::write(&replacement, b"y").unwrap();
        let modified = merged.metadata().unwrap().modified().unwrap();
        std::fs::File::options().write(true).open(&replacement).unwrap().set_modified(modified).unwrap();
        std::fs::rename(replacement, &merged).unwrap();
        assert_eq!(merged.metadata().unwrap().modified().unwrap(), modified);
        assert_ne!(higgs_source(&models).unwrap().1, identity);
        let identity = higgs_source(&models).unwrap().1;
        std::fs::write(model.join("merged-q8_0.gguf"), b"replacement").unwrap();
        assert_ne!(higgs_source(&models).unwrap().1, identity);
        let identity = higgs_source(&models).unwrap().1;
        std::fs::write(model.join("tokenizer_config.json"), b"replacement").unwrap();
        std::fs::write(model.join("chat_template.jinja"), b"template").unwrap();
        assert_ne!(higgs_source(&models).unwrap().1, identity);
        set_selection(&models, "higgs_model", "none").unwrap();
        assert!(!higgs_source(&models).unwrap().1.starts_with("custom-"));
        assert_eq!(higgs_custom_chosen(&load_selection(&models)), None);
        std::fs::remove_file(model.join("tokenizer.json")).unwrap();
        set_selection(&models, "higgs_model", &model.display().to_string()).unwrap();
        assert_eq!(custom_gguf(&model), None, "no tokenizer, no model");
        assert_eq!(higgs_custom_chosen(&load_selection(&models)), model.to_str(), "but the choice is known");
        assert!(crate::engines::acpp::higgs_gguf(&models).is_err(), "an invalid selection must not use downloaded weights");
        std::fs::write(model.join("tokenizer.json"), b"{}").unwrap();
        std::fs::write(model.join("second.gguf"), b"x").unwrap();
        assert_eq!(custom_gguf(&model), None, "two GGUFs, no one model to speak");
    }
    #[test]
    fn a_voxcpm_lora_adapter_is_taken_only_from_a_real_absolute_folder() {
        let folder = tempfile::tempdir().unwrap();
        let adapters = folder.path().join("adapter");
        std::fs::create_dir_all(&adapters).unwrap();
        std::fs::write(adapters.join("lora_weights.safetensors"), b"x").unwrap();
        std::fs::write(adapters.join("lora_config.json"), b"{}").unwrap();
        assert!(is_selection_value("voxcpm_lora", &adapters.display().to_string()));
        assert!(!is_selection_value("voxcpm_lora", "adapter"), "a relative path would point into the server's own folder");
        assert!(!is_selection_value("voxcpm_lora", &folder.path().join("nothing").display().to_string()));
        assert!(is_selection_value("voxcpm_lora", "none"));
        assert!(is_selection_value("voxcpm_lora_scale", "0.75") && !is_selection_value("voxcpm_lora_scale", "3"));
        let models = folder.path().join("models");
        std::fs::create_dir_all(&models).unwrap();
        set_selection(&models, "voxcpm_lora", &adapters.display().to_string()).unwrap();
        set_selection(&models, "voxcpm_lora_scale", "0.75").unwrap();
        assert_eq!(voxcpm_lora(&models), Some((adapters.clone(), 0.75)));
        assert_eq!(voxcpm_lora_sig(&models), format!("{}@0.75", adapters.display()));
        set_selection(&models, "voxcpm_lora", "none").unwrap();
        assert_eq!(voxcpm_lora(&models), None);
        assert_eq!(voxcpm_lora_chosen(&models), None);
        std::fs::remove_file(adapters.join("lora_config.json")).unwrap();
        set_selection(&models, "voxcpm_lora", &adapters.display().to_string()).unwrap();
        assert_eq!(voxcpm_lora(&models), None, "an adapter without its config is none");
        assert_eq!(voxcpm_lora_chosen(&models), Some(adapters.display().to_string()), "but the person's choice is known");
        let gguf = crate::engines::voxcpm::gguf(&models);
        std::fs::create_dir_all(gguf.parent().unwrap()).unwrap();
        std::fs::write(gguf, b"fixture").unwrap();
        let engine = crate::engines::for_window(&models).into_iter()
            .find(|engine| engine.id == crate::engines::voxcpm::ENGINE).unwrap();
        assert!(engine.unavailable.unwrap().contains(&adapters.display().to_string()));
    }
    #[test]
    fn each_selected_variant_resolves_to_its_model() {
        assert_eq!(file_of(serde_json::json!({})), "parakeet-tdt-0.6b-v3-Q8_0.gguf");
        assert_eq!(file_of(serde_json::json!({ "asr": "int8" })), "parakeet-tdt-0.6b-v3-Q8_0.gguf");
        assert_eq!(file_of(serde_json::json!({ "asr": "ultra-int8" })), "parakeet-ultra-Q8_0.gguf");
        assert_eq!(file_of(serde_json::json!({ "asr_engine": "nemotron" })), "nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf");
    }
}

#[cfg(test)]
mod resolve_live_tests {
    use super::*;

    // Диагностический (марафон QC): резолв ASR на живых путях репо. На CI без models/ — скип.
    #[test]
    fn resolve_asr_choice_on_live_repo() {
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent().unwrap().parent().unwrap();
        let mroot = repo.join("models");
        if !mroot.join("active.json").is_file() {
            eprintln!("skip: нет models/active.json");
            return;
        }
        let sel = load_selection(&mroot);
        let choice = resolve_asr_choice(repo, &mroot, &sel);
        eprintln!("sel = {}", redact_selection(&sel, false, false));
        eprintln!("resolved = {}", choice.describe());
        if pick(&sel, "asr_engine") == Some("whisper") && crate::engines::acpp::crisperwhisper_installed(&mroot) {
            assert!(
                choice.describe().starts_with("CrisperWhisper"),
                "active.json просит whisper (и CrisperWhisper скачан), но резолв дал: {}", choice.describe()
            );
        }
    }
}

#[cfg(test)]
mod secret_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_proxy_password_is_split_off_and_put_back() {
        assert_eq!(
            split_proxy_password("http://alice:p%40ss:w@proxy.lan:3128"),
            ("http://alice@proxy.lan:3128".to_string(), Some("p@ss:w".to_string()))
        );
        assert_eq!(split_proxy_password("http://alice:p@ss@proxy.lan:3128").1.as_deref(), Some("p@ss"), "a raw @ as older versions wrote it");
        assert_eq!(split_proxy_password("socks5://proxy.lan:1080"), ("socks5://proxy.lan:1080".to_string(), None));
        assert_eq!(split_proxy_password("http://alice@proxy.lan:3128"), ("http://alice@proxy.lan:3128".to_string(), None));
        assert_eq!(split_proxy_password("http://alice:@proxy.lan:3128"), ("http://alice@proxy.lan:3128".to_string(), None));
        assert_eq!(proxy_with_password("http://alice@proxy.lan:3128", Some("p@ss:w")), "http://alice:p%40ss%3Aw@proxy.lan:3128");
        assert_eq!(proxy_with_password("http://alice@proxy.lan:3128", Some("pa/ss?#")), "http://alice:pa%2Fss%3F%23@proxy.lan:3128");
        for password in ["p@ss:w", "pa/ss?#", "100%", "пароль"] {
            let (_, back) = split_proxy_password(&proxy_with_password("http://alice@proxy.lan:3128", Some(password),
            ));
            assert_eq!(back.as_deref(), Some(password));
        }
        assert_eq!(proxy_with_password("http://alice:own@proxy.lan:3128", Some("stored")), "http://alice:own@proxy.lan:3128");
        assert_eq!(proxy_with_password("http://proxy.lan:3128", Some("stored")), "http://proxy.lan:3128");
        assert_eq!(proxy_with_password("http://alice@proxy.lan:3128", None), "http://alice@proxy.lan:3128");
        assert!(proxy_has_user("http://alice@proxy.lan:3128") && !proxy_has_user("http://proxy.lan:3128"));
        assert!(!proxy_has_user("http://proxy.lan:3128/path@x"));
        assert_eq!(split_proxy_password("alice:hunter2@proxy.lan:3128"), ("alice@proxy.lan:3128".to_string(), Some("hunter2".to_string())));
    }

    #[test]
    fn the_public_selection_carries_flags_instead_of_secrets() {
        let selection = json!({
            "tts": "q6_k",
            "or_key": "sk-or-v1-secret",
            "proxy_on": "1",
            "proxy_url": "http://alice:hunter2@proxy.lan:3128",
        });
        let public = redact_selection(&selection, true, false);
        let text = public.to_string();
        assert!(!text.contains("sk-or-v1-secret") && !text.contains("hunter2") && !text.contains("\"or_key\""));
        assert_eq!(public["proxy_url"], "http://alice@proxy.lan:3128");
        assert_eq!(public["or_key_set"], true);
        assert_eq!(public["proxy_password_set"], true, "a legacy inline password still counts as set");
        assert_eq!(public["tts"], "q6_k");

        let bare = redact_selection(&json!({ "proxy_url": "socks5://proxy.lan:1080" }), false, false,
        );
        assert_eq!(bare["or_key_set"], false);
        assert_eq!(bare["proxy_password_set"], false);
        assert_eq!(bare["proxy_url"], "socks5://proxy.lan:1080");
    }

    #[test]
    fn secrets_are_not_selection_slots() {
        assert!(!is_selection_key("or_key") && !is_selection_key("proxy_url") && !is_selection_key("srv_key"));
        assert!(is_selection_key("or_llm_on") && is_selection_key("llm_provider") && is_selection_key("srv_url"));
        assert!(!is_selection_key("proxy_on") && !is_selection_key("proxy_mode"), "the proxy changes only through its form");
        assert!(is_selection_value("vision_provider", "server") && !is_selection_value("llm_provider", "ollama"));
        assert!(is_selection_value("tts_keep_loaded", "1") && is_selection_value("tts_keep_loaded", "0"));
        assert!(!is_selection_value("tts_keep_loaded", "2") && !is_selection_value("tts_keep_loaded", ""));
    }
}

#[cfg(test)]
mod provider_tests {
    #[test]
    fn drama_runs_below_24_gb_with_its_experts_in_ram_and_is_refused_without_enough_of_either() {
        let root = scratch("drama-limits");
        let why = |vram: &str, ram: &str| {
            std::env::set_var("SPEECH_STUDIO_SIMULATE_VRAM_GB", vram);
            std::env::set_var("SPEECH_STUDIO_SIMULATE_RAM_GB", ram);
            let why = drama_unavailable(&root);
            std::env::remove_var("SPEECH_STUDIO_SIMULATE_VRAM_GB");
            std::env::remove_var("SPEECH_STUDIO_SIMULATE_RAM_GB");
            why
        };
        if !crate::engines::hw::gpu_report().cuda13_ok {
            assert!(why("16", "64").is_some(), "no CUDA 13 card: refused");
            return;
        }
        assert_eq!(why("16", "64"), None, "16 GB card, 64 GB of RAM: the experts go to RAM");
        assert_eq!(why("24", "8"), None, "24 GB card: the whole model on it, RAM does not matter");
        assert_eq!(why("6", "64"), None, "6 GB card, 64 GB of RAM: a small expert cache");
        let low_vram = why("4", "64").expect("4 GB card: no room for the expert cache");
        assert!(low_vram.contains('4'), "{low_vram}");
        let low_ram = why("16", "16").expect("16 GB card, 16 GB of RAM: the experts do not fit in RAM");
        assert!(low_ram.contains("16"), "{low_ram}");
        set_selection(&root, "drama_vram_gb", "8").unwrap();
        assert_eq!(drama_vram_limit_mb(&root), 8192);
        assert!(why("24", "16").is_some(), "8 GB limit on a 24 GB card puts the experts in RAM: 16 GB of RAM is too little");
        std::fs::remove_dir_all(&root).ok();
    }

    use super::*;
    use dub_llm::net::{ProxyKind, ProxyMode};
    use serde_json::json;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dub-models-{tag}-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn each_stage_has_its_own_provider() {
        let root = scratch("backend");
        assert_eq!(llm_backend(&root, "llm"), LlmBackend::Local);
        set_selection(&root, "llm_provider", "openrouter").unwrap();
        set_selection(&root, "vision_provider", "server").unwrap();
        assert_eq!(llm_backend(&root, "llm"), LlmBackend::OpenRouter);
        assert_eq!(llm_backend(&root, "vision"), LlmBackend::Server);
        assert!(!local_gemma_needed(&root));
        set_selection(&root, "vision_provider", "local").unwrap();
        assert!(local_gemma_needed(&root));
        assert_eq!(server_url(&root), DEFAULT_SERVER_URL);
        set_selection(&root, "srv_url", "http://192.168.1.5:1234/v1").unwrap();
        set_selection(&root, "srv_vision", "qwen2.5-vl").unwrap();
        assert_eq!(server_url(&root), "http://192.168.1.5:1234/v1");
        assert_eq!(server_model(&root, "vision"), "qwen2.5-vl");
        assert_eq!(server_model(&root, "llm"), "");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_old_proxy_switch_reads_as_a_mode() {
        let custom = json!({ "proxy_on": "1", "proxy_url": "http://proxy.lan:3128" });
        assert_eq!(proxy_mode(&custom), ProxyMode::Custom);
        assert_eq!(proxy_mode(&json!({ "proxy_on": "0", "proxy_url": "http://proxy.lan:3128" })), ProxyMode::System);
        assert_eq!(proxy_mode(&json!({ "proxy_on": "1" })), ProxyMode::System, "on without an address was never a route");
        assert_eq!(proxy_mode(&json!({})), ProxyMode::System);
        assert_eq!(proxy_mode(&json!({ "proxy_mode": "off", "proxy_on": "1", "proxy_url": "h:1" })), ProxyMode::Off);
        assert_eq!(proxy_kind(&json!({ "proxy_kind": "socks5" })), ProxyKind::Socks5);
        assert_eq!(proxy_kind(&json!({})), ProxyKind::Http);
    }
}
