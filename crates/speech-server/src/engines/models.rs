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
pub(crate) mod custom_higgs;
pub use custom_higgs::higgs_source;
mod voxcpm;
pub(crate) use voxcpm::{voxcpm_source, VoxSource};

use serde_json::Value;
use std::path::{Path, PathBuf};
use crate::components::capabilities::targets::{target_id, visible_cards, VisibleCard};
use std::io::{Error, ErrorKind};

#[cfg(test)]
mod device_tests;

pub(crate) const BACKENDS: [&str; 8] = [
    "local_backend", "tts_backend", "asr_backend", "sep_backend", "diar_backend",
    "langid_backend", "vad_backend", "align_backend",
];

pub(crate) struct Launch {
    pub root: PathBuf,
    pub library: PathBuf,
    pub mask: Option<std::ffi::OsString>,
    pub order: Option<std::ffi::OsString>,
}

pub(crate) static LAUNCH: std::sync::OnceLock<Launch> = std::sync::OnceLock::new();

impl Launch {
    pub(crate) fn unchanged(&self) -> bool {
        self.mask == std::env::var_os("CUDA_VISIBLE_DEVICES")
            && self.order == std::env::var_os("CUDA_DEVICE_ORDER")
    }
}

pub(crate) fn backend(sel: &Value, key: &str) -> &'static str {
    if matches!(key, "langid_backend" | "vad_backend") && sel.get(key).is_none() {
        return backend(sel, "asr_backend");
    }
    match pick(sel, key).or_else(|| pick(sel, "local_backend")) {
        Some("gpu" | "cuda") => "gpu",
        Some("vulkan") => "vulkan",
        Some("cpu") => "cpu",
        _ => "auto",
    }
}

fn invalid_device(reason: &'static str) -> Error {
    Error::new(ErrorKind::InvalidData, reason)
}

pub(crate) fn audio_stage(task: &str) -> &'static str {
    match task {
        "asr" => "asr_backend",
        "langid" | "cls" => "langid_backend",
        "vad" => "vad_backend",
        "align" => "align_backend",
        "diar" => "diar_backend",
        _ => "tts_backend",
    }
}

pub(crate) fn stage_binding(root: &Path, key: &str) -> std::io::Result<Value> {
    let selection = try_load_selection(root)?;
    if matches!(key, "langid_backend" | "vad_backend") && selection.get(key).is_some()
        && pick(&selection, key).is_none_or(|mode| !is_selection_value(key, mode))
    {
        return Err(invalid_device("invalid_backend"));
    }
    let mode = backend(&selection, key);
    let inherited = matches!(key, "langid_backend" | "vad_backend") && selection.get(key).is_none();
    let saved = &selection["device_selection"][if inherited { "asr_backend" } else { key }];
    if matches!(key, "asr_backend" | "diar_backend") && matches!(mode, "gpu" | "auto")
        && saved.is_null() && selection.get("gpu_index").is_some_and(|index| index != "auto") {
        return Err(invalid_device("identity_unknown"));
    }
    Ok(serde_json::json!([mode, saved]))
}

pub(crate) fn migrate_devices(sel: &mut Value, cards: &[VisibleCard]) -> std::io::Result<()> {
    for key in BACKENDS {
        if let Some(value) = sel.get(key) {
            if !value.as_str().is_some_and(|s| is_selection_value(key, s)) {
                return Err(invalid_device("invalid_backend"));
            }
        }
    }
    let index = match sel.get("gpu_index") {
        None => None,
        Some(Value::String(s)) if s == "auto" => None,
        Some(value) => {
            let index = value.as_u64().or_else(|| value.as_str()?.parse().ok())
                .filter(|i| *i < 64).ok_or_else(|| invalid_device("invalid_gpu_index"))?;
            Some(index as u32)
        }
    };
    let mut saved = match sel.get("device_selection") {
        None => serde_json::json!({}),
        Some(value) if value.is_object() => value.clone(),
        _ => return Err(invalid_device("invalid_device_selection")),
    };
    // Never reinterpret a saved PCI ordinal after a board replacement.
    if let Some(index) = index {
        if saved["index"] != index {
            let mut matches = cards.iter().filter(|card| card.backend == "gpu" && card.legacy == Some(index));
            let card = matches.next().ok_or_else(|| invalid_device("device_missing"))?;
            if matches.next().is_some() || cards.iter().filter(|c| c.id == card.id).count() != 1 {
                return Err(invalid_device("identity_unknown"));
            }
            if !card.supported {
                return Err(invalid_device("backend_unavailable"));
            }
            saved["index"] = index.into();
            saved["cuda"] = card.id.clone().into();
        } else if !saved["cuda"].is_string() {
            return Err(invalid_device("invalid_device_selection"));
        }
    } else {
        saved["index"] = Value::Null;
        saved["cuda"] = Value::Null;
    }
    for key in BACKENDS {
        let choice = backend(sel, key);
        if matches!(key, "langid_backend" | "vad_backend" | "align_backend") && sel.get(key).is_none() {
            continue;
        }
        let inherited = key != "local_backend" && sel.get(key).is_none();
        let target = match choice {
            _ if inherited => saved["local_backend"]["target"].clone(),
            "cpu" => target_id("cpu", ()).into(),
            "gpu" | "auto" if index.is_some() => saved["cuda"].clone(),
            "auto" => target_id("auto", ()).into(),
            _ if saved[key]["backend"] == choice && saved[key]["target"].is_string()
                && saved[key]["indexed"] != true => saved[key]["target"].clone(),
            _ => {
                let mut matching = cards.iter().filter(|c| c.backend == choice && c.slot == 0);
                match matching.next() {
                    Some(card) if matching.next().is_none() && card.supported => card.id.clone().into(),
                    _ => Value::Null,
                }
            }
        };
        if !saved[key].is_null() && !saved[key].is_object() {
            return Err(invalid_device("invalid_device_selection"));
        }
        saved[key]["backend"] = choice.into();
        saved[key]["target"] = target;
        saved[key]["inherited"] = inherited.into();
        saved[key]["indexed"] = (index.is_some() && matches!(choice, "auto" | "gpu")).into();
    }
    sel["device_selection"] = saved;
    Ok(())
}

pub(crate) fn check_target(saved: &Value, cards: &[VisibleCard]) -> Result<(), &'static str> {
    if check_audio_target(saved, cards)?.is_some_and(|card| card.slot != 0) {
        return Err("device_selection_unsupported");
    }
    Ok(())
}

/// Only a launcher that isolates the returned CUDA card may use a nonzero slot.
pub(crate) fn check_audio_target<'a>(saved: &Value, cards: &'a [VisibleCard])
    -> Result<Option<&'a VisibleCard>, &'static str>
{
    let backend = saved["backend"].as_str().ok_or("invalid_backend")?;
    let target = saved["target"].as_str().ok_or("device_missing")?;
    if backend == "cpu" && target == target_id("cpu", ())
        || backend == "auto" && target == target_id("auto", ()) {
        return Ok(None);
    }
    let mut matching = cards.iter().filter(|card| card.id == target);
    let card = matching.next().ok_or("device_missing")?;
    if matching.next().is_some() {
        return Err("identity_unknown");
    }
    if !card.supported || !(card.backend == backend || backend == "auto" && card.backend == "gpu") {
        return Err("backend_unavailable");
    }
    if card.slot != 0 && card.backend != "gpu" {
        return Err("device_selection_unsupported");
    }
    Ok(Some(card))
}

pub(crate) fn migrate_library(root: &Path, cards: &[VisibleCard]) -> std::io::Result<()> {
    let _held = selection_writes();
    let mut selection = try_load_selection_live(root)?;
    let previous = selection.clone();
    migrate_devices(&mut selection, cards)?;
    if selection != previous {
        persist(root, &selection)?;
    }
    Ok(())
}

/// Прочитать сохранённый выбор вариантов (models/active.json). Нет файла/битый → пусто (=авто).
pub fn load_selection(mroot: &Path) -> Value {
    try_load_selection(mroot).unwrap_or_else(|_| Value::Object(Default::default()))
}

thread_local! {
    static SELECTION_SNAPSHOT: std::cell::RefCell<Option<(PathBuf, Value)>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn with_selection<T>(root: &Path, selection: &Value, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<(PathBuf, Value)>);
    impl Drop for Restore {
        fn drop(&mut self) { SELECTION_SNAPSHOT.replace(self.0.take()); }
    }
    let _restore = Restore(SELECTION_SNAPSHOT.replace(Some((root.to_owned(), selection.clone()))));
    run()
}

pub(crate) fn same_selection_except_dictation_language(a: &Value, b: &Value) -> bool {
    let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else { return false };
    let key = "tinyasr_dictation_lang";
    a.len() - usize::from(a.contains_key(key)) == b.len() - usize::from(b.contains_key(key))
        && a.iter().filter(|(name, _)| name.as_str() != key)
            .all(|(name, value)| b.get(name) == Some(value))
}

/// A missing selection has defaults; an unreadable one must not route a conversation to the cloud.
pub(crate) fn try_load_selection(mroot: &Path) -> std::io::Result<Value> {
    if let Some(selection) = SELECTION_SNAPSHOT.with_borrow(|snapshot| snapshot.as_ref()
        .filter(|(root, _)| root.as_path() == mroot).map(|(_, value)| value.clone())) {
        return Ok(selection);
    }
    try_load_selection_live(mroot)
}

fn try_load_selection_live(mroot: &Path) -> std::io::Result<Value> {
    use std::io::{Error, ErrorKind};
    let text = match std::fs::read_to_string(mroot.join("active.json")) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Value::Object(Default::default())),
        Err(e) => return Err(e),
    };
    let selection: Value = serde_json::from_str(&text)?;
    if !selection.is_object() {
        return Err(Error::new(ErrorKind::InvalidData, "expected a selection object"));
    }
    Ok(selection)
}

/// The chosen Qwen3-TTS talker quantisation; the first of `qwen_tts::QUANTS` when none is chosen.
pub fn qwen_quant(mroot: &Path) -> String {
    if let Some(quant) = super::qwen_runtime::catalogue_quant(mroot) {
        return quant;
    }
    load_selection(mroot)
        .get("qwen_tts_quant")
        .and_then(|v| v.as_str())
        .filter(|v| crate::engines::qwen_tts::QUANTS.iter().any(|(q, _, _)| q == v))
        .unwrap_or(crate::engines::qwen_tts::QUANTS[0].0)
        .to_string()
}

/// Записать/обновить один слот выбора (engine -> variant) атомарно.
pub fn set_selection(mroot: &Path, engine: &str, variant: &str) -> std::io::Result<()> {
    if engine == "higgs_model" {
        return custom_higgs::select(mroot, engine, variant, || false);
    }
    set_slots(mroot, &[(engine, variant)])
}

pub(super) fn set_slots(mroot: &Path, slots: &[(&str, &str)]) -> std::io::Result<()> {
    let device = slots.iter().any(|(k, _)| BACKENDS.contains(k) || *k == "gpu_index");
    let cards = if device {
        if let Some(launch) = LAUNCH.get().filter(|l| l.library == mroot) {
            if !launch.unchanged() {
                return Err(invalid_device("visibility_changed"));
            }
            visible_cards(&crate::engines::hw::refresh_local_inventory())
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let _held = selection_writes();
    let mut v = try_load_selection_live(mroot)?;
    for &(key, value) in slots {
        if key == crate::speech::floor_settings::TURN_THRESHOLD_KEY && !is_selection_value(key, value) {
            return Err(Error::new(ErrorKind::InvalidInput, "invalid_live_turn_threshold"));
        }
        v[key] = value.into();
        if key == "or_tts_on" {
            v["tts_provider"] = (if value == "1" { "openrouter" } else { "local" }).into();
        }
    }
    if device {
        migrate_devices(&mut v, &cards)?;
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
    persist(mroot, selection)?;
    if LAUNCH.get().is_some_and(|launch| launch.library == mroot) {
        apply_faces_backend(mroot);
    }
    Ok(())
}

fn persist(mroot: &Path, selection: &Value) -> std::io::Result<()> {
    std::fs::create_dir_all(mroot)?;
    let tmp = mroot.join("active.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(selection)?)?;
    std::fs::rename(&tmp, mroot.join("active.json"))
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
    slots.retain(|key, value| {
        (is_selection_key(key) || matches!(key.as_str(), "proxy_url" | "proxy_on" | "proxy_mode" | "proxy_kind" | "hf_mirror"))
            && !value.is_object() && !value.is_array()
            && !value.as_str().is_some_and(|s| s.starts_with(['/', '\\']) || s.as_bytes().get(1) == Some(&b':'))
    });
    if slots.get("gpu_index").is_some_and(|v| !v.as_str().is_some_and(|s| is_selection_value("gpu_index", s))
        && !v.as_u64().is_some_and(|n| n < 64)) {
        slots.remove("gpu_index");
    }
    slots.remove("or_key");
    slots.remove("google_key");
    slots.remove("srv_key");
    slots.remove("higgs_model_error");
    if slots.contains_key("srv_url") && assistant_server_url(selection).is_none() {
        slots.remove("srv_url");
    }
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
    let mut v = try_load_selection_live(mroot)?;
    let obj = v.as_object_mut().expect("load_selection returns object");
    if obj.get(engine).and_then(Value::as_str) != Some(variant) {
        return Ok(());
    }
    obj.remove(engine);
    if BACKENDS.contains(&engine) || engine == "gpu_index" {
        migrate_devices(&mut v, &[])?;
    }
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
        "mat3_openrail" | "tts" | "higgs_model" | "asr" | "mt" | "sep" | "asr_engine" | "tinyasr_pack" | "tinyasr_dictation_lang"
            // Backend КАЖДОЙ локальной стадии независимо (auto|gpu|cpu): любой движок на любой инстанс.
            // gpu = CUDA, cpu = без NVIDIA. sep=сепарация(BSRoformer CUDA/CPU-сборка), diar=диаризация
            // (Nemotron 3 Diarization в audiocpp_server), asr=локальный ASR (GGUF и CrisperWhisper в audiocpp_server).
            | "local_backend" | "sep_backend" | "diar_backend" | "asr_backend"
            | "langid_backend" | "vad_backend" | "align_backend"
            | "tts_backend"     // voicing engines in audiocpp_server (Higgs): auto|gpu|vulkan|cpu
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
            | "assistant"       // openrouter | server | agent
            | "assistant_model" // модель OpenRouter ассистента
            | "assistant_server_model"
            | "tts_idle_unload_min" // через сколько минут простоя выгружать модель озвучки (0 — никогда)
            | "ruaccent_version" | "ruaccent_dictionary"
            | "tts_keep_loaded" // "1" — держать модель озвучки в памяти, даже когда распознавание, разделение или режиссёр просят места
            | "live_interrupt"  // кто обрывает речь студии, когда человек говорит поверх: always | agent | never
            | "live_interrupt_ms" // сколько ждать решения агента, мс, прежде чем студия замолчит сама
            | "live_echo_guard" // как Live не слышит саму студию: gate | duplex | text
            | "live_turn"       // как Live слышит конец фразы: timer (пауза) | smart_turn (пауза и Smart Turn)
            | crate::speech::floor_settings::TURN_THRESHOLD_KEY
            | "fish_audio_backend" | "fish_audio_codec_window" | "fish_audio_cache"
            | "qwen_tts_quant"  // квант Qwen3-TTS CustomVoice: Q4_K_M или Q8_0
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
        "tinyasr_dictation_lang" => value == "auto" ||
            crate::app::component_sessions::tinyasr::PACKS.iter().any(|(unit, _, _)|
                crate::app::component_sessions::tinyasr::languages_for(unit).contains(&value)),
        "tinyasr_pack" => value == "auto" ||
            crate::app::component_sessions::tinyasr::PACKS.iter().any(|(unit, _, _)| *unit == value),
        "mat3_openrail" => matches!(value, "0" | "1"),

        key if BACKENDS.contains(&key) => matches!(value, "auto" | "cpu" | "gpu" | "cuda" | "vulkan"),
        "higgs_model" => value == "none" || custom_higgs::local(value),
        "tts" => matches!(value, "q8_0" | "q6_k" | "q4_k_m"),
        "mt" => GEMMA.iter().any(|model| model.quant == value),
        "llm_provider" | "vision_provider" => LlmBackend::parse(value).is_some(),
        "tts_provider" => matches!(value, "local" | "openrouter" | "google"),
        "google_tts_mode" => matches!(value, "standard" | "batch" | "auto"),
        "assistant" => matches!(value, "openrouter" | "server" | "agent"),
        "assistant_server_model" => !value.trim().is_empty(),
        "cloud_ok_speech" | "cloud_ok_listening" | "cloud_ok_director" | "cloud_ok_assistant" | "clone_terms_ok" => matches!(value, "0" | "1"),
        "tts_idle_unload_min" => matches!(value, "0" | "5" | "15" | "30" | "60"),
        "ruaccent_version" => matches!(value, "v1" | "v2" | "medium" | "large"),
        "ruaccent_dictionary" | "tts_keep_loaded" => matches!(value, "0" | "1"),
        "qwen_tts_quant" => crate::engines::qwen_tts::QUANTS.iter().any(|(q, _, _)| *q == value),
        "fish_audio_backend" => matches!(value, "auto" | "gpu"),
        "fish_audio_codec_window" => matches!(value, "0" | "32" | "64"),
        "fish_audio_cache" => matches!(value, "0" | "1"),
        "voice_clean" => matches!(value, "0" | "1"),
        "gpu_index" => value == "auto" || value.parse::<u32>().is_ok_and(|i| i < 64),
        "drama_vram_gb" => value.parse::<u32>().is_ok_and(|gb| gb == 0 || (DRAMA_MIN_LIMIT_GB..=256).contains(&gb)),
        "cloud_daily_limit_usd" => value.parse::<f64>().is_ok_and(|v| (0.0..=10_000.0).contains(&v)),
        "google_tts_model" => crate::integrations::google_tts::is_model_id(value),
        _ => crate::speech::floor_settings::is_value(key, value).unwrap_or(true),
    }
}

/// Only an absent stage inherits the common backend. Explicit Auto is a policy of its own.
pub fn stage_backend(mroot: &Path, key: &str) -> &'static str {
    match server_choice(mroot, key) {
        "auto" if crate::engines::hw::gpu_report().cuda13_ok => "gpu",
        "auto" => "cpu",
        choice => choice,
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

/// Legacy layout regression only. Actual jobs select the model, program and runtime together.
#[cfg(test)]
pub fn sep_cli(repo_root: &Path, mroot: &Path) -> Result<PathBuf, String> {
    let selection = try_load_selection(mroot).map_err(|error| error.to_string())?;
    let choice = backend(&selection, "sep_backend");
    if let Some(launch) = LAUNCH.get().filter(|l| l.library == mroot) {
        let saved = &selection["device_selection"]["sep_backend"];
        if !saved.is_null() {
            if saved["backend"] != choice || !launch.unchanged() {
                return Err("selection_changed".into());
            }
            if matches!(choice, "gpu" | "vulkan") || saved["indexed"] == true {
                check_target(saved, &visible_cards(&crate::engines::hw::refresh_local_inventory()))?;
            }
        } else if selection.get("gpu_index").is_some_and(|v| v != "auto") && matches!(choice, "gpu" | "auto") {
            return Err("identity_unknown".into());
        }
    }
    let build = crate::engines::acpp::build_for(choice)?;
    if crate::jobs::current_components().is_some() {
        selected_sep(mroot, &selection).map_err(|error| format!("BS-Roformer: {error:#}"))?;
    }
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
    backend(&load_selection(mroot), key)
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
    server_url_from(&load_selection(mroot)).to_string()
}

fn server_url_from(selection: &Value) -> &str {
    pick(selection, "srv_url").unwrap_or(DEFAULT_SERVER_URL)
}

pub(crate) fn assistant_server_url(selection: &Value) -> Option<&str> {
    if selection.get("srv_url").is_some() && pick(selection, "srv_url").is_none() {
        return None;
    }
    let address = server_url_from(selection);
    let url = reqwest::Url::parse(address).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
        .then_some(address)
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
    selection_number(&load_selection(mroot), key)
}

pub(crate) fn selection_number(v: &Value, key: &str) -> Option<f64> {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// The ASR server and the language helper have independent device selections.
pub fn resolve_asr_choice(repo_root: &Path, mroot: &Path, sel: &Value) -> AsrChoice {
    if pick(sel, "asr_engine") == Some("whisper") && crate::engines::acpp::crisperwhisper_installed(mroot) {
        return AsrChoice::CrisperWhisper {
            repo_root: repo_root.to_path_buf(),
            models_root: mroot.to_path_buf(),
            choice: backend(sel, "asr_backend"),
            langid_choice: backend(sel, "langid_backend"),
        };
    }
    let model = crate::engines::recognition::chosen(pick(sel, "asr_engine").unwrap_or(""), pick(sel, "asr"))
        .or_else(|| crate::engines::recognition::model("parakeet-v3"))
        .expect("parakeet-v3 is in dub_asr::recognition::MODELS");
    AsrChoice::Server {
        repo_root: repo_root.to_path_buf(),
        models_root: mroot.to_path_buf(),
        choice: backend(sel, "asr_backend"),
        langid_choice: backend(sel, "langid_backend"),
        model,
    }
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

pub(crate) fn tts_generation(
    unit: &str, member: &str,
) -> Result<Option<(PathBuf, std::sync::Arc<crate::app::component_sessions::Lease>)>, String> {
    let Some(snapshot) = crate::jobs::current_components() else { return Ok(None) };
    pinned_tts_generation(&snapshot, unit, member)
}

pub(crate) fn pinned_tts_generation(
    snapshot: &crate::app::component_sessions::JobSnapshot, unit: &str, member: &str,
) -> Result<Option<(PathBuf, std::sync::Arc<crate::app::component_sessions::Lease>)>, String> {
    let lease = match snapshot.acquire(unit) {
        Ok(lease) => lease,
        Err(error) if error.to_string() == "not_selected" => return Ok(None),
        Err(error) => return Err(format!("{unit}: {error:#}")),
    };
    let path = lease.lookup(&format!("models/{member}")).map_err(|e| format!("{unit}: {e:#}"))?;
    let root = path.ancestors().nth(Path::new(member).components().count())
        .ok_or_else(|| format!("{unit}: invalid generation path"))?;
    Ok(Some((root.to_owned(), lease)))
}

pub fn drama_installed(mroot: &Path) -> bool {
    let weights = mroot.join(DRAMA_TTS);
    drama_dll(mroot).is_file()
        && [".gitattributes", "LICENSE", "NOTICE", "README.md", "codec.safetensors",
            "drama.json", "globals.safetensors", "tokenizer.json", "tower.safetensors"]
            .iter().all(|name| weights.join(name).is_file())
        && (0..40).all(|layer| weights.join(format!("layer{layer:02}.safetensors")).is_file())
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

pub(crate) const SEP_WEIGHTS: [(&str, &str, &str); 3] = [
    ("Q8_0", "roformer", "bsroformer/voc_fv6-Q8_0.gguf"),
    ("Q5_0", "roformer-q5", "bsroformer/voc_fv6-Q5_0.gguf"),
    ("Q4_0", "roformer-q4", "bsroformer/voc_fv6-Q4_0.gguf"),
];

/// Env SPEECH_STUDIO_BSROFORMER_MODEL имеет приоритет.
pub fn resolve_sep(mroot: &Path, sel: &Value) -> PathBuf {
    selected_sep(mroot, sel).unwrap_or_else(|error| {
        tracing::error!("BS-Roformer: {error:#}");
        PathBuf::new()
    })
}

fn selected_sep(mroot: &Path, sel: &Value) -> anyhow::Result<PathBuf> {
    let snapshot = crate::jobs::current_components();
    resolve_sep_in(mroot, sel, snapshot.as_ref(), std::env::var_os("SPEECH_STUDIO_BSROFORMER_MODEL"))
}

pub(crate) fn resolve_sep_in(mroot: &Path, sel: &Value, snapshot: Option<&JobSnapshot>,
    external: Option<std::ffi::OsString>) -> anyhow::Result<PathBuf> {
    if let Some(path) = external {
        return Ok(path.into());
    }
    sep_weights(mroot, sel, |unit, path| {
        let Some(snapshot) = snapshot else { return Ok(None) };
        match snapshot.acquire(unit) {
            Ok(lease) => lease.lookup(&format!("models/{path}")).map(Some),
            Err(error) if error.to_string() == "not_selected" => Ok(None),
            Err(error) => Err(error),
        }
    })
}

pub(crate) fn sep_weights(
    mroot: &Path, sel: &Value,
    mut managed: impl FnMut(&str, &str) -> anyhow::Result<Option<PathBuf>>,
) -> anyhow::Result<PathBuf> {
    let mut weights = SEP_WEIGHTS;
    weights.sort_by_key(|(quant, _, _)| Some(*quant) != pick(sel, "sep"));
    for (_, unit, path) in weights {
        if let Some(verified) = managed(unit, path)? {
            return Ok(verified);
        }
        let legacy = mroot.join(path);
        if legacy.is_file() { return Ok(legacy); }
    }
    Ok(mroot.join(SEP_WEIGHTS[0].2))
}

pub(crate) struct Gemma {
    pub unit: &'static str,
    pub projector: &'static str,
    pub quant: &'static str,
    pub abi: &'static str,
    pub weights: &'static str,
    pub mmproj: &'static str,
}

pub(crate) const GEMMA: &[Gemma] = &[
    Gemma {
        unit: "gemma", projector: "gemma-mmproj", quant: "q4_0", abi: "gguf-2b318d6ebebf",
        weights: "mt/gemma-4-12b-it-qat-q4_0.gguf",
        mmproj: "mt/mmproj-gemma-4-12b-it-qat-q4_0.gguf",
    },
    Gemma {
        unit: "gemma-q5_0", projector: "gemma-q5_0-mmproj", quant: "q5_0", abi: "gguf-d997c805aafe",
        weights: "mt-q5_0/gemma-4-12b-it-Q5_K_M.gguf",
        mmproj: "mt-q5_0/mmproj-F16.gguf",
    },
    Gemma {
        unit: "gemma-q6_k", projector: "gemma-q6_k-mmproj", quant: "q6_k", abi: "gguf-d997c805aafe",
        weights: "mt-q6_k/gemma-4-12b-it-Q6_K.gguf",
        mmproj: "mt-q6_k/mmproj-F16.gguf",
    },
    Gemma {
        unit: "gemma-q8_0", projector: "gemma-q8_0-mmproj", quant: "q8_0", abi: "gguf-d997c805aafe",
        weights: "mt-q8_0/gemma-4-12b-it-Q8_0.gguf",
        mmproj: "mt-q8_0/mmproj-F16.gguf",
    },
];

use crate::app::component_sessions::JobSnapshot;

pub(crate) fn analysis_path(root: &Path, snapshot: Option<&JobSnapshot>, unit: &str, path: &str)
    -> anyhow::Result<PathBuf>
{
    if let Some(snapshot) = snapshot {
        match snapshot.acquire(unit) {
            Ok(lease) => return lease.lookup(&format!("models/{path}")),
            Err(error) if error.to_string() == "not_selected" => {}
            Err(error) => return Err(error),
        }
    }
    Ok(root.join(path))
}

pub(crate) fn gemma_paths(root: &Path, sel: &Value, snapshot: Option<&JobSnapshot>, vision: bool)
    -> anyhow::Result<(PathBuf, PathBuf)>
{
    let selected = sel.get("mt");
    for model in GEMMA.iter().rev() {
        if selected.is_some_and(|q| q != model.quant) {
            continue;
        }
        let weights = analysis_path(root, snapshot, model.unit, model.weights)?;
        if selected.is_none() && model.quant != "q4_0" && !weights.is_file() {
            continue;
        }
        let projector = if vision {
            analysis_path(root, snapshot, model.projector, model.mmproj)?
        } else {
            root.join(model.mmproj)
        };
        return Ok((weights, projector));
    }
    anyhow::bail!("invalid Gemma quantization in active.json")
}

pub fn resolve_mt(mroot: &Path, sel: &Value) -> (PathBuf, PathBuf) {
    gemma_paths(mroot, sel, crate::jobs::current_components().as_ref(), false)
        .unwrap_or_else(|error| {
            tracing::error!("Gemma: {error:#}");
            (PathBuf::new(), PathBuf::new())
        })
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
            AsrChoice::Server { model, .. } => model.file,
            other => panic!("{}", other.describe()),
        }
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
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn voxcpm_missing_never_uses_other_models() {
        let root = tempfile::tempdir().unwrap();
        let path = speech_engines::voxcpm::gguf(root.path());
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        std::fs::write(path.with_file_name("other.gguf"), b"GGUFdata").unwrap();
        let missing = voxcpm_source(root.path()).unwrap_err();
        assert_eq!(missing, t!("render-voxcpm-model-missing", path = path.display().to_string()));
        assert!(missing.contains("voxcpm2-q8_0.gguf"));
        std::fs::create_dir(&path).unwrap();
        assert_ne!(voxcpm_source(root.path()).unwrap_err(), missing);
        std::fs::remove_dir(&path).unwrap();
        for bytes in ["", "not a GGUF"] {
            std::fs::write(&path, bytes).unwrap();
            assert_ne!(voxcpm_source(root.path()).unwrap_err(), missing);
        }
    }

    #[test]
    fn voxcpm_content_not_path_size_or_mtime_identifies_snapshot() {
        use std::fs::{self, File};
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut data = vec![0; 512 * 1024];
        data[..4].copy_from_slice(b"GGUF");
        for dir in [root.path(), other.path()] {
            fs::create_dir(speech_engines::voxcpm::dir(dir)).unwrap();
            fs::write(speech_engines::voxcpm::gguf(dir), &data).unwrap();
        }
        let first: VoxSource = voxcpm_source(root.path()).unwrap();
        assert_eq!(first.gguf, root.path().join("voxcpm2/voxcpm2-q8_0.gguf"));
        assert_eq!(first.key, voxcpm_source(other.path()).unwrap().key);
        assert_eq!(first, voxcpm_source(root.path()).unwrap());
        first.verify().unwrap();
        let modified = fs::metadata(&first.gguf).unwrap().modified().unwrap();
        for byte in [1, 0] {
            data[320_000] = byte;
            fs::write(&first.gguf, &data).unwrap();
            File::options().write(true).open(&first.gguf).unwrap().set_modified(modified).unwrap();
            assert_eq!(fs::metadata(&first.gguf).unwrap().modified().unwrap(), modified);
            let next = voxcpm_source(root.path()).unwrap();
            assert_eq!(first.key == next.key, byte == 0);
            assert_eq!(first.verify().is_ok(), byte == 0);
        }
        fs::remove_file(&first.gguf).unwrap();
        assert!(first.verify().is_err());
    }

    #[test]
    fn fish_settings_are_closed_sets() {
        for (key, allowed) in [
            ("fish_audio_backend", &["auto", "gpu"][..]),
            ("fish_audio_codec_window", &["0", "32", "64"][..]),
            ("fish_audio_cache", &["0", "1"][..]),
        ] {
            assert!(is_selection_key(key));
            for value in ["auto", "gpu", "cpu", "cuda", "vulkan", "0", "1", "32", "64", "2", ""] {
                assert_eq!(is_selection_value(key, value), allowed.contains(&value));
            }
        }
    }

    #[test]
    fn higgs_builtin_quants_keep_their_keys() {
        let root = tempfile::tempdir().unwrap();
        for quant in ["q8_0", "q6_k"] {
            let dir = root.path().join(format!("higgs-{quant}"));
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join(format!("{quant}.gguf"));
            std::fs::write(&path, b"GGUF").unwrap();
            set_selection(root.path(), "tts", quant).unwrap();
            assert_eq!(higgs_source(root.path()).unwrap(), (path, quant.to_string()));
        }
    }

    #[test]
    fn higgs_invalid_selection_never_discovers_other_weights() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(is_selection_key("higgs_model"));
        assert!(!is_selection_key("higgs_model_error"));
        assert!(is_selection_value("higgs_model", "none"));
        for path in ["", ".", "../weights", "//host/share", r"\\?\C:\weights", r"\\.\C:\weights", r"\\host\share"] {
            assert!(!is_selection_value("higgs_model", path));
        }
        for selection in ["{", "null", r#"{"higgs_model":123}"#, r#"{"higgs_model":"relative"}"#] {
            std::fs::write(root.join("active.json"), selection).unwrap();
            assert!(higgs_source(root).is_err());
        }
        std::fs::write(root.join("active.json"), "{").unwrap();
        assert!(set_selection(root, "higgs_model", "none").is_err());
        assert_eq!(std::fs::read_to_string(root.join("active.json")).unwrap(), "{");
    }

    #[test]
    fn assistant_server_selection() {
        assert!(is_selection_key("assistant"));
        for provider in ["server", "agent", "openrouter"] {
            assert!(is_selection_value("assistant", provider));
        }
        for invalid in ["", "local", "ollama", "SERVER"] {
            assert!(!is_selection_value("assistant", invalid));
        }
        assert!(is_selection_key("assistant_server_model"));
        assert!(is_selection_value("assistant_server_model", "chat:7b"));
        assert!(!is_selection_value("assistant_server_model", " "));
        assert!(!is_selection_key("srv_key"));
    }

    #[test]
    fn separate_assistant_models() {
        let root = tempfile::tempdir().unwrap();
        let selection = json!({
            "assistant":"server", "assistant_model":"cloud/chat", "assistant_server_model":"chat:7b",
            "llm_provider":"server", "srv_llm":"director", "srv_url":"http://localhost:1234/v1/"
        });
        std::fs::write(root.path().join("active.json"), selection.to_string()).unwrap();
        let saved = try_load_selection(root.path()).unwrap();
        assert_eq!(saved["assistant_server_model"], "chat:7b");
        assert_eq!(saved["assistant_model"], "cloud/chat");
        assert_eq!(llm_backend(root.path(), "llm"), LlmBackend::Server);
        assert_eq!(server_model(root.path(), "llm"), "director");
        assert_eq!(server_url(root.path()), "http://localhost:1234/v1/");
        assert_eq!(dub_llm::server_base(assistant_server_url(&saved).unwrap()), "http://localhost:1234");
    }

    #[test]
    fn server_url_privacy() {
        let mut selection = json!({"assistant":"server","srv_key":"synthetic-secret","or_key":"cloud-secret"});
        for url in ["http://localhost:1234/v1", "http://localhost:5678"] {
            selection["srv_url"] = json!(url);
            let public = redact_selection(&selection, false, false);
            assert_eq!(public["srv_url"], url);
            assert!(!public.to_string().contains("secret"));
        }
        for url in ["http://user:secret@localhost", "http://localhost?key=secret", "http://localhost/#secret", " "] {
            selection["srv_url"] = json!(url);
            assert!(assistant_server_url(&selection).is_none());
            assert!(!redact_selection(&selection, false, false).to_string().contains("secret"));
        }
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
