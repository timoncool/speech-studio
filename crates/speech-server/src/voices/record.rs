//! Запись голоса с микрофона (нативный cpal + hound → mono 16-bit WAV). Порт Higgs recorder.rs, но
//! уровень отдаём через атомик (GET /record/level опрашивает), не Tauri-события. WAV идёт в референс
//! клонирования / голос в галерею.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};

struct RecState {
    stop_tx: Sender<()>,
    path: std::path::PathBuf,
    /// A microphone test: a recording that starts takes the microphone from it.
    test: bool,
    since: std::time::Instant,
}

fn recorder() -> &'static Mutex<Option<RecState>> {
    static R: OnceLock<Mutex<Option<RecState>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(None))
}

/// Where the microphone's sound also goes while it records, mono at `rate()`: live recognition listens there.
fn tap_cell() -> &'static Mutex<Option<Sender<Vec<f32>>>> {
    static T: OnceLock<Mutex<Option<Sender<Vec<f32>>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(None))
}

fn rate_cell() -> &'static AtomicU32 {
    static R: OnceLock<AtomicU32> = OnceLock::new();
    R.get_or_init(|| AtomicU32::new(0))
}

/// Sends the recording's sound to `to` as it comes, or stops sending it.
pub fn tap(to: Option<Sender<Vec<f32>>>) {
    *tap_cell().lock().unwrap_or_else(|p| p.into_inner()) = to;
}

/// The sample rate the microphone records at, while it records.
pub fn rate() -> u32 {
    rate_cell().load(Ordering::Relaxed)
}

fn peak_cell() -> &'static AtomicU32 {
    static P: OnceLock<AtomicU32> = OnceLock::new();
    P.get_or_init(|| AtomicU32::new(0))
}

/// Текущий пик 0..1 (для метра уровня).
pub fn level() -> f32 {
    f32::from_bits(peak_cell().load(Ordering::Relaxed))
}

/// Имя микрофона для UI и выбора: FriendlyName устройства (WASAPI).
fn device_name(d: &cpal::Device) -> Option<String> {
    use cpal::traits::DeviceTrait;
    d.description().ok().map(|desc| desc.name().to_string())
}

/// Список микрофонов (первым — системный по умолчанию).
pub fn input_devices() -> Vec<String> {
    use cpal::traits::HostTrait;
    let host = cpal::default_host();
    let def = host.default_input_device().and_then(|d| device_name(&d));
    let mut names = Vec::new();
    if let Some(n) = &def {
        names.push(n.clone());
    }
    if let Ok(devs) = host.input_devices() {
        for d in devs {
            if let Some(n) = device_name(&d) {
                if Some(&n) != def.as_ref() {
                    names.push(n);
                }
            }
        }
    }
    names
}

/// Начать запись в WAV по пути `path`. `device` — имя микрофона (None = системный).
pub fn start(path: &std::path::Path, device: Option<String>) -> Result<(), String> {
    begin(path, device, false)
}

/// A microphone test (`start` for a recording that gives way): it holds the microphone until a real recording starts.
pub fn start_test(path: &std::path::Path, device: Option<String>) -> Result<(), String> {
    begin(path, device, true)
}

fn begin(path: &std::path::Path, device: Option<String>, test: bool) -> Result<(), String> {
    let mut guard = recorder().lock().map_err(|_| "recorder poisoned".to_string())?;
    if let Some(running) = guard.as_ref() {
        // A real recording (a voice recording, or Live listening) is never interrupted. A test recording only holds the
        // microphone until a real recording starts, so any new recording — a real one, or another test — reclaims it:
        // this lets a fresh check take over a check left running by a page reload instead of dead-ending on "busy".
        if !running.test {
            return Err(t!("record-busy"));
        }
        let _ = running.stop_tx.send(());
        *guard = None;
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let path_buf = path.to_path_buf();
    let thread_path = path_buf.clone();
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    if let Ok(file) = std::env::var("SPEECH_STUDIO_MIC_FILE") {
        let (samples, sr) = crate::audio::wavio::read_mono_f32(std::path::Path::new(&file))?;
        tracing::warn!("the microphone is the file {file} (SPEECH_STUDIO_MIC_FILE)");
        let spec = hound::WavSpec { channels: 1, sample_rate: sr, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut writer = hound::WavWriter::create(&thread_path, spec).map_err(|e| t!("record-create-wav", error = e.to_string()))?;
        rate_cell().store(sr, Ordering::Relaxed);
        std::thread::spawn(move || {
            let step = (sr / 10).max(1) as usize;
            let silence = vec![0.0f32; step];
            let mut at = 0;
            while stop_rx.try_recv().is_err() {
                let chunk = if at < samples.len() { &samples[at..(at + step).min(samples.len())] } else { &silence[..] };
                at += step;
                for &v in chunk {
                    let _ = writer.write_sample((v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
                }
                peak_cell().store(chunk.iter().fold(0f32, |m, v| m.max(v.abs())).min(1.0).to_bits(), Ordering::Relaxed);
                if let Some(to) = tap_cell().lock().ok().as_deref().and_then(Option::as_ref) {
                    let _ = to.send(chunk.to_vec());
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let _ = writer.finalize();
        });
        *guard = Some(RecState { stop_tx, path: path_buf, test, since: std::time::Instant::now() });
        return Ok(());
    }

    std::thread::spawn(move || {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        let host = cpal::default_host();
        let wanted = device;
        let device = match &wanted {
            Some(name) => host.input_devices().ok().and_then(|mut it| it.find(|d| device_name(d).is_some_and(|n| &n == name))),
            None => host.default_input_device(),
        };
        let Some(device) = device else {
            let missing = match &wanted {
                Some(name) => t!("record-mic-not-found", name = name.clone()),
                None => t!("record-no-mic"),
            };
            let _ = ready_tx.send(Err(missing));
            return;
        };
        let supported = match device.default_input_config() {
            Ok(c) => c,
            Err(e) => { let _ = ready_tx.send(Err(t!("record-mic-config", error = e.to_string()))); return; }
        };
        let fmt = supported.sample_format();
        let ch = (supported.channels() as usize).max(1);
        let sr = supported.sample_rate();
        let config: cpal::StreamConfig = supported.into();
        let spec = hound::WavSpec { channels: 1, sample_rate: sr, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let writer = match hound::WavWriter::create(&thread_path, spec) {
            Ok(w) => Arc::new(Mutex::new(Some(w))),
            Err(e) => { let _ = ready_tx.send(Err(t!("record-create-wav", error = e.to_string()))); return; }
        };
        let emit_every = (sr / 20).max(1) as usize;
        rate_cell().store(sr, Ordering::Relaxed);

        macro_rules! cb {
            ($ty:ty, $to_f:expr) => {{
                let w = writer.clone();
                let mut peak = 0f32;
                let mut frames = 0usize;
                move |data: &[$ty], _: &cpal::InputCallbackInfo| {
                    let mut heard = Vec::with_capacity(data.len() / ch);
                    if let Ok(mut g) = w.lock() {
                        if let Some(wr) = g.as_mut() {
                            for frame in data.chunks(ch) {
                                let mono = frame.iter().map(|&s| $to_f(s)).sum::<f32>() / ch as f32;
                                peak = peak.max(mono.abs());
                                let _ = wr.write_sample((mono.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
                                heard.push(mono);
                            }
                        }
                    }
                    if let Some(to) = tap_cell().lock().ok().as_deref().and_then(Option::as_ref) {
                        let _ = to.send(heard);
                    }
                    frames += data.len() / ch;
                    if frames >= emit_every {
                        peak_cell().store(peak.min(1.0).to_bits(), Ordering::Relaxed);
                        peak = 0.0;
                        frames = 0;
                    }
                }
            }};
        }
        let err_fn = |e| eprintln!("microphone stream error: {e}");
        let built = match fmt {
            cpal::SampleFormat::F32 => device.build_input_stream(config, cb!(f32, |s: f32| s), err_fn, None),
            cpal::SampleFormat::I16 => device.build_input_stream(config, cb!(i16, |s: i16| s as f32 / i16::MAX as f32), err_fn, None),
            cpal::SampleFormat::U16 => device.build_input_stream(config, cb!(u16, |s: u16| (s as f32 - 32768.0) / 32768.0), err_fn, None),
            other => { let _ = ready_tx.send(Err(t!("record-format-unsupported", format = format!("{other:?}")))); return; }
        };
        let stream = match built {
            Ok(s) => s,
            Err(e) => { let _ = ready_tx.send(Err(t!("record-mic-open", error = e.to_string()))); return; }
        };
        if let Err(e) = stream.play() {
            let _ = ready_tx.send(Err(t!("record-mic-start", error = e.to_string())));
            return;
        }
        let _ = ready_tx.send(Ok(()));
        let _ = stop_rx.recv();
        drop(stream);
        if let Some(w) = writer.lock().ok().and_then(|mut g| g.take()) {
            let _ = w.finalize();
        }
    });

    match ready_rx.recv().map_err(|e| e.to_string())? {
        Ok(()) => { *guard = Some(RecState { stop_tx, path: path_buf, test, since: std::time::Instant::now() }); Ok(()) }
        Err(e) => Err(e),
    }
}

/// The microphone in use now: whether it is a microphone test, and how long it has been on.
pub fn in_use() -> Option<(bool, std::time::Duration)> {
    recorder().lock().ok()?.as_ref().map(|st| (st.test, st.since.elapsed()))
}

/// Остановить запись → путь к готовому WAV.
pub fn stop() -> Result<std::path::PathBuf, String> {
    let mut guard = recorder().lock().map_err(|_| "recorder poisoned".to_string())?;
    let st = guard.take().ok_or_else(|| t!("record-not-recording"))?;
    let _ = st.stop_tx.send(());
    std::thread::sleep(std::time::Duration::from_millis(200));
    peak_cell().store(0, Ordering::Relaxed);
    Ok(st.path)
}

/// Остановить запись, только если пишется именно `path`: чужая запись (проект Listening, разговор Live) идёт дальше.
pub fn stop_only(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let other = recorder().lock().map_err(|_| "recorder poisoned".to_string())?.as_ref().map(|st| st.path != path);
    match other {
        None => Err(t!("record-not-recording")),
        Some(true) => Err(t!("record-test-other")),
        Some(false) => stop(),
    }
}

/// Below −60 dBFS over the whole take: a microphone the system keeps closed or a muted one writes zeros, not an error.
pub const SILENT_PEAK: f32 = 0.001;

/// The loudest sample of a recorded WAV, 0..1.
pub fn peak(path: &std::path::Path) -> Result<f32, String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(r.samples::<i16>().filter_map(Result::ok).fold(0f32, |m, s| m.max((s as f32 / i16::MAX as f32).abs())))
}

// Пак голосов VibeVoice (HF) закреплён коммитом: размер и SHA-256 (lfs.oid) — этой ревизии.
const VOICE_PACK_URL: &str = "https://huggingface.co/datasets/nerualdreming/VibeVoice/resolve/5c884b3cbdc932c39a5167951c4072120e1a0310/voice-pack.zip";
const VOICE_PACK_SIZE: u64 = 104_685_334;
const VOICE_PACK_SHA256: &str = "682e73c189dbe9bc66fc35bc8fb29438641155957a917a7cc914f2f176a65264";

// Датасет доп-голосов (mp3+txt пары) закреплён коммитом: список и файлы одной ревизии. У mp3 (LFS) есть SHA-256,
// у txt (обычные файлы git, по SHA-256 Hugging Face их не описывает) — точный размер.
// Хозяин датасета переписывает историю force-push'ем, и закреплённый коммит пропадает — HF отвечает на него 404.
// Поэтому ревизия спрашивается у HF при первом обращении к каталогу, а этот коммит остаётся запасным.
const VOICES_DATASET: &str = "nerualdreming/russia_voices";
const VOICES_REVISION: &str = "343e91b68909798d799133dadd00a016b2c0cd5d";
/// Больше этого голос датасета не бывает (самый крупный ~10 МБ).
const VOICE_FILE_LIMIT: u64 = 64 * 1024 * 1024;

fn api_host(mirror: bool) -> &'static str { if mirror { crate::setup::HF_MIRROR_HOST } else { "huggingface.co" } }

fn hf_api() -> &'static str { api_host(crate::setup::hf_mirror_on()) }

fn is_voice_pack_url(url: &str) -> bool { url.ends_with("/resolve/5c884b3cbdc932c39a5167951c4072120e1a0310/voice-pack.zip") }

fn hf_client() -> Result<reqwest::blocking::Client, String> {
    dub_llm::net::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| format!("http: {e}"))
}

fn revision_of(dataset: &serde_json::Value) -> Option<String> {
    let sha = dataset.get("sha")?.as_str()?;
    (sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then(|| sha.to_string())
}

/// Ревизия датасета из ответа HF: закреплённый коммит может быть переписан, поэтому ревизия спрашивается у HF.
fn current_revision(client: &reqwest::blocking::Client, api: &str) -> Result<String, String> {
    let url = format!("{api}/api/datasets/{VOICES_DATASET}");
    let resp = client.get(&url).send().and_then(|r| r.error_for_status()).map_err(|e| format!("{url}: {e}"))?;
    let v: serde_json::Value = resp.json().map_err(|e| format!("{url}: {e}"))?;
    revision_of(&v).ok_or_else(|| format!("{url}: no commit in the answer"))
}

/// Файл датасета по ревизии, с которой собран каталог.
fn file_url(path: &str, revision: &str) -> String {
    file_url_at(&format!("https://{}", hf_api()), path, revision)
}

fn file_url_at(api: &str, path: &str, revision: &str) -> String {
    format!("{api}/datasets/{VOICES_DATASET}/resolve/{revision}/{path}")
}

/// Следующая страница списка файлов HF: заголовок `Link: <…>; rel="next"`.
fn next_page(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let link = headers.get("link")?.to_str().ok()?;
    link.split(',').find_map(|part| {
        let (url, rel) = part.split_once(';')?;
        rel.contains("rel=\"next\"").then(|| url.trim().trim_start_matches('<').trim_end_matches('>').to_string())
    })
}

/// Каждый файл датасета -> (размер, SHA-256 для LFS): аудио (mp3/wav) лежит в LFS с SHA-256, txt — обычный файл git,
/// по SHA-256 не описан, только размер.
fn files_of(items: &[serde_json::Value]) -> std::collections::HashMap<&str, (u64, Option<&str>)> {
    let mut files = std::collections::HashMap::new();
    for it in items {
        let Some(path) = it.get("path").and_then(|p| p.as_str()) else { continue };
        if let Some(lfs) = it.get("lfs") {
            if let (Some(sha), Some(size)) = (lfs.get("oid").and_then(|o| o.as_str()), lfs.get("size").and_then(|s| s.as_u64())) {
                files.insert(path, (size, Some(sha)));
                continue;
            }
        }
        if let Some(size) = it.get("size").and_then(|s| s.as_u64()) {
            files.insert(path, (size, None));
        }
    }
    files
}

/// Голоса каталога: строки metadata.jsonl, обогащённые списком файлов датасета — размер и SHA-256 аудио (mp3 или wav)
/// и размер txt рядом. Строка без своего аудиофайла в датасете в каталог не попадает.
#[derive(Debug)]
struct VoiceMetadata {
    file: String,
    name: Option<String>,
    gender: Option<String>,
    age_group: Option<String>,
    language: Option<String>,
    description: Option<String>,
    duration_s: Option<f64>,
    birth_year: Option<u32>,
}

impl VoiceMetadata {
    fn from_json(row: &serde_json::Value) -> Option<Self> {
        let file = row.get("file")?.as_str()?.trim().to_string();
        let text = |key: &str| row.get(key).and_then(|v| v.as_str()).map(str::to_string);
        let number = |key: &str| match row.get(key) {
            Some(serde_json::Value::Number(n)) => n.as_f64(),
            Some(serde_json::Value::String(s)) => s.trim().parse::<f64>().ok(),
            _ => None,
        };
        let birth_year = number("birth_year").and_then(|n| {
            (n.fract() == 0.0 && n >= 0.0 && n <= u32::MAX as f64).then_some(n as u32)
        });
        Some(Self {
            file, name: text("name"), gender: text("gender"), age_group: text("age_group"),
            language: text("language"), description: text("description"),
            duration_s: number("duration_s"), birth_year,
        })
    }
}

fn text_field(value: Option<&str>) -> serde_json::Value {
    value.map(str::trim).filter(|s| !s.is_empty())
        .map_or(serde_json::Value::Null, |s| serde_json::Value::String(s.to_string()))
}

fn lower_field(value: Option<&str>) -> serde_json::Value {
    value.map(str::trim).filter(|s| !s.is_empty())
        .map_or(serde_json::Value::Null, |s| serde_json::Value::String(s.to_ascii_lowercase()))
}

fn voices_of_at(items: &[serde_json::Value], meta: &[VoiceMetadata], api: &str, revision: &str) -> Vec<serde_json::Value> {
    let files = files_of(items);
    let mut voices: Vec<serde_json::Value> = meta.iter().filter_map(|row| {
        let file = row.file.trim();
        if file.contains('/') || file.contains('\\') || file.contains("..") { return None; }
        let (size, sha256) = files.get(file).copied()?;
        let name = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        let txt_size = files.get(format!("{name}.txt").as_str()).map(|(s, _)| *s);
        let display_name = row.name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(name);
        Some(serde_json::json!({
            "name": name, "file": file, "displayName": display_name,
            "gender": lower_field(row.gender.as_deref()),
            "age_group": lower_field(row.age_group.as_deref()),
            "language": lower_field(row.language.as_deref()),
            "description": text_field(row.description.as_deref()),
            "duration_s": row.duration_s.filter(|d| d.is_finite() && *d >= 0.0),
            "birth_year": row.birth_year,
            "url": file_url_at(api, file, revision), "revision": revision,
            "size": size, "sha256": sha256, "txt_size": txt_size,
        }))
    }).collect();
    voices.sort_by(|a, b| a["displayName"].as_str().cmp(&b["displayName"].as_str()));
    voices
}

#[cfg(test)]
fn voices_of(items: &[serde_json::Value], meta: &[VoiceMetadata], revision: &str) -> Vec<serde_json::Value> {
    voices_of_at(items, meta, &format!("https://{}", hf_api()), revision)
}
/// Строки metadata.jsonl датасета (обычный файл git): по строке на голос. Битые строки пропускаются (ревизия
/// закреплена, но лучше отдать остальной каталог, чем уронить весь).
fn fetch_metadata_at(client: &reqwest::blocking::Client, api: &str, revision: &str) -> Result<Vec<VoiceMetadata>, String> {
    let url = file_url_at(api, "metadata.jsonl", revision);
    let text = client
        .get(&url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("{url}: {e}"))?
        .text()
        .map_err(|e| format!("{url}: {e}"))?;
    Ok(metadata_rows(&text))
}

fn metadata_rows(text: &str) -> Vec<VoiceMetadata> {
    text.lines().map(str::trim).filter(|line| !line.is_empty()).filter_map(|line| {
        match serde_json::from_str::<serde_json::Value>(line) {
            Ok(v) => VoiceMetadata::from_json(&v),
            Err(e) => {
                tracing::warn!("voices catalog: a metadata line is not JSON, skipped: {e}");
                None
            }
        }
    }).collect()
}

/// Фильтры каталога голосов (окно и MCP отдают один и тот же отбор): пол, возраст (adult/child), язык (ISO 639-1),
/// длительность в секундах и поиск по имени и описанию. Пустое поле — без ограничения по нему.
#[derive(Default)]
pub struct CatalogFilter {
    pub gender: Option<String>,
    pub age_group: Option<String>,
    pub language: Option<String>,
    pub query: Option<String>,
    pub min_duration: Option<f64>,
    pub max_duration: Option<f64>,
}

/// Отобрать голоса каталога по фильтрам. Регистр для языка/пола/возраста и поиска не важен.
pub fn filter_catalog(voices: &[serde_json::Value], f: &CatalogFilter) -> Vec<serde_json::Value> {
    let eq = |value: Option<&str>, want: &Option<String>| match want {
        Some(w) if !w.trim().is_empty() => value.is_some_and(|v| v.eq_ignore_ascii_case(w.trim())),
        _ => true,
    };
    let query = f.query.as_deref().map(str::trim).filter(|q| !q.is_empty()).map(str::to_lowercase);
    voices
        .iter()
        .filter(|v| {
            eq(v["gender"].as_str(), &f.gender)
                && eq(v["age_group"].as_str(), &f.age_group)
                && eq(v["language"].as_str(), &f.language)
                && f.min_duration.is_none_or(|lo| v["duration_s"].as_f64().is_some_and(|d| d >= lo))
                && f.max_duration.is_none_or(|hi| v["duration_s"].as_f64().is_some_and(|d| d <= hi))
                && query.as_ref().is_none_or(|q| {
                    [v["displayName"].as_str(), v["name"].as_str(), v["description"].as_str()]
                        .into_iter()
                        .flatten()
                        .any(|s| s.to_lowercase().contains(q))
                })
        })
        .cloned()
        .collect()
}

/// Каталог и ревизия, по которой он собран: файлы скачиваются по этой же ревизии, даже если следующий запрос каталога
/// успел увидеть новый коммит.
#[derive(Clone)]
struct CachedCatalog {
    voices: serde_json::Value,
    revision: String,
    fetched_at: std::time::Instant,
    fallback: bool,
}

fn catalog_cache() -> &'static std::sync::Mutex<Option<CachedCatalog>> {
    static CACHE: OnceLock<std::sync::Mutex<Option<CachedCatalog>>> = OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

fn catalog_with_revision() -> Result<(serde_json::Value, String), String> {
    let mut cache = catalog_cache().lock().unwrap_or_else(|e| e.into_inner());
    let started = std::time::Instant::now();
    if let Some(cached) = cache.as_ref() {
        let ttl = if cached.fallback { std::time::Duration::from_secs(30) } else { std::time::Duration::from_secs(600) };
        if started.saturating_duration_since(cached.fetched_at) < ttl {
            return Ok((cached.voices.clone(), cached.revision.clone()));
        }
    }
    let client = dub_llm::net::builder().timeout(std::time::Duration::from_secs(15)).build().map_err(|e| format!("http: {e}"))?;
    let (voices, revision, fallback) = fetch_catalog_at(&client, &format!("https://{}", hf_api()), started)?;
    *cache = Some(CachedCatalog { voices: voices.clone(), revision: revision.clone(), fetched_at: started, fallback });
    Ok((voices, revision))
}

fn fetch_catalog_at(
    client: &reqwest::blocking::Client,
    api: &str,
    started: std::time::Instant,
) -> Result<(serde_json::Value, String, bool), String> {
    let (revision, cause) = match current_revision(client, api) {
        Ok(revision) => (revision, None),
        Err(e) => {
            tracing::warn!("voices: the dataset revision is not asked for ({e}); the pinned commit is tried");
            (VOICES_REVISION.to_string(), Some(e))
        }
    };
    // when the revision lookup failed, the cause goes back to the window with whatever failed next
    let note = |error: String| match &cause {
        Some(cause) => format!("{error}; the dataset revision was not read: {cause}"),
        None => error,
    };
    let mut url = Some(format!("{api}/api/datasets/{VOICES_DATASET}/tree/{revision}?recursive=1"));
    let mut items: Vec<serde_json::Value> = Vec::new();
    while let Some(page) = url.take() {
        if started.elapsed() >= std::time::Duration::from_secs(45) { return Err(note(format!("{page}: catalogue deadline exceeded"))); }
        let resp = client.get(&page).send().and_then(|r| r.error_for_status()).map_err(|e| note(format!("{page}: {e}")))?;
        url = next_page(resp.headers());
        let chunk: Vec<serde_json::Value> = resp.json().map_err(|e| note(t!("voices-not-file-list", page = page.clone(), error = e.to_string())))?;
        items.extend(chunk);
        if items.len() > 100_000 {
            return Err(note(t!("voices-list-endless", page = page.clone())));
        }
    }
    if started.elapsed() >= std::time::Duration::from_secs(45) { return Err(note("catalogue deadline exceeded before metadata read".into())); }
    let meta = fetch_metadata_at(client, api, &revision).map_err(note)?;
    let voices = voices_of_at(&items, &meta, api, &revision);
    if meta.is_empty() || voices.is_empty() {
        return Err(note(t!("voices-not-file-list", page = "metadata.jsonl", error = "catalog contains no usable audio rows".to_string())));
    }
    let v = serde_json::json!({ "revision": revision.clone(), "voices": voices });
    Ok((v, revision, cause.is_some()))
}

fn invalidate_catalog_revision(revision: &str) {
    let mut cache = catalog_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.as_ref().is_some_and(|cached| cached.revision == revision) { *cache = None; }
}

/// Каталог доп-голосов из HF-датасета: по строке metadata.jsonl на голос ({name, file, displayName, gender,
/// age_group, language, description, duration_s, birth_year, url, size, sha256, txt_size}), размер и SHA-256 аудио —
/// из списка файлов датасета. Удачный ответ живёт до конца процесса; неудачный не запоминается.
pub fn catalog() -> Result<serde_json::Value, String> {
    catalog_with_revision().map(|(voices, _)| voices)
}

fn voice_locks() -> &'static Mutex<std::collections::HashMap<String, Arc<Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<std::collections::HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

pub fn with_voice_lock<T>(name: &str, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let lock = voice_locks().lock().unwrap_or_else(|e| e.into_inner()).entry(name.to_string()).or_default().clone();
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    work()
}

fn validate_selected_revision(selected: Option<&str>, current: &str) -> Result<(), String> {
    if let Some(selected) = selected.filter(|revision| !revision.is_empty()) {
        if selected != current { return Err(format!("catalog_revision_changed:{current}")); }
    }
    Ok(())
}

fn fetch_checked(
    client: &reqwest::blocking::Client,
    url: &str,
    dest: &std::path::Path,
    size: u64,
    sha256: Option<&str>,
    progress: &dyn Fn(u64),
) -> Result<(), String> {
    use std::io::{Read, Write};
    // a part belongs to one dataset revision: the same transcript path in another revision is other content, and a part
    // kept across revisions would be mixed with (or published as) the wrong one
    let part = partial_path(dest, url);
    if !is_voice_pack_url(url) { discard_obsolete_partials(dest, &part)?; }
    // a dropped connection is taken up again where it stopped, a few times; the part stays for the next try too
    let mut tries = 0;
    loop {
        tries += 1;
        let on_disk = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        // a part longer than the file is not this file's (an earlier version of it): it is downloaded anew
        if on_disk > size {
            std::fs::remove_file(&part).map_err(|e| format!("{}: {e}", part.display()))?;
        }
        let have = if on_disk > size { 0 } else { on_disk };
        // a part already whole (the last try broke off before it took its name) is checked as it is: asked for the
        // rest, a server answers there is none
        if size > 0 && have == size {
            break;
        }
        let got = (|| -> Result<u64, String> {
            let mut req = client.get(url);
            if have > 0 {
                req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
            }
            let mut resp = req.send().and_then(|r| r.error_for_status()).map_err(|e| format!("{url}: {e}"))?;
            let resumed = have > 0 && resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
            let mut f = if resumed {
                std::fs::OpenOptions::new().append(true).open(&part).map_err(|e| format!("{}: {e}", part.display()))?
            } else {
                std::fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?
            };
            let mut got = if resumed { have } else { 0 };
            let mut buf = [0u8; 1 << 16];
            loop {
                let n = resp.read(&mut buf).map_err(|e| format!("{url}: {e}"))?;
                if n == 0 {
                    break;
                }
                got += n as u64;
                if got > size {
                    let _ = std::fs::remove_file(&part);
                    return Ok(got);
                }
                f.write_all(&buf[..n]).map_err(|e| format!("{}: {e}", part.display()))?;
                progress(got);
            }
            f.flush().map_err(|e| format!("{}: {e}", part.display()))?;
            Ok(got)
        })();
        match got {
            Ok(got) if got == size => break,
            Ok(got) if got > size => return Err(t!("voices-too-large", url = url.to_string(), size = size)),
            Ok(got) if tries >= FETCH_TRIES => return Err(t!("voices-size-mismatch", url = url.to_string(), got = got, size = size)),
            Err(e) if tries >= FETCH_TRIES => return Err(t!("voices-fetch-failed", error = e, tries = tries as i64)),
            _ => {
                tracing::warn!("voices: {url} broke off, taken up again where it stopped (try {tries} of {FETCH_TRIES})");
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        }
    }
    if let Some(want) = sha256 {
        let got = crate::setup::sha256_file(&part, &|| false).map_err(|e| format!("{}: {e}", part.display()))?.unwrap_or_default();
        if got != want {
            let _ = std::fs::remove_file(&part);
            return Err(t!("voices-sha-mismatch", url = url.to_string(), got = got.clone(), want = want.to_string()));
        }
    }
    std::fs::rename(&part, dest).map_err(|e| format!("{}: {e}", dest.display()))
}

fn partial_path(dest: &std::path::Path, url: &str) -> std::path::PathBuf {
    let ext = dest.extension().and_then(|e| e.to_str()).unwrap_or("");
    if is_voice_pack_url(url) { dest.with_extension(format!("{ext}.part")) }
    else {
        let revision = url.split("/resolve/").nth(1).and_then(|rest| rest.split('/').next()).unwrap_or("pinned");
        dest.with_extension(format!("{ext}.{revision}.part"))
    }
}

fn discard_obsolete_partials(dest: &std::path::Path, current: &std::path::Path) -> Result<(), String> {
    let Some(parent) = dest.parent() else { return Ok(()); };
    let stem = dest.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let entries = std::fs::read_dir(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    for item in entries {
        let item = item.map_err(|e| e.to_string())?;
        let path = item.path();
        let file = item.file_name();
        let file = file.to_string_lossy();
        if path != current && file.starts_with(&format!("{stem}.")) && file.ends_with(".part") {
            std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Drop only pre-revision voice partials. Current downloads include a commit in their name; the archive has its own
/// stable resume name and is preserved so an interrupted pack download can continue.
fn sweep_legacy_parts(dir: &std::path::Path) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for item in entries {
        let item = item.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = item.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(stem) = name.strip_suffix(".part") else { continue };
        if stem == "_voice-pack.zip" { continue; }
        let current = stem.rsplit('.').next().is_some_and(|revision| {
            revision == "pinned" || (revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit()))
        });
        let file_type = match item.file_type() {
            Ok(kind) => kind,
            // Another downloader may have completed its cleanup after read_dir returned this entry.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{}: {error}", item.path().display())),
        };
        if file_type.is_file() && !current {
            let path = item.path();
            if let Err(error) = std::fs::remove_file(&path) {
                if error.kind() == std::io::ErrorKind::NotFound {
                    continue;
                }
                // Windows can report ACCESS_DENIED while a concurrent unlink is pending. A read-only or
                // locked legacy partial can also remain until a later sweep without affecting the download.
                if can_defer_legacy_cleanup(&error) {
                    tracing::warn!("{}: deferring cleanup of legacy partial: {error}", path.display());
                    continue;
                }
                return Err(format!("{}: {error}", path.display()));
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn can_defer_legacy_cleanup(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5) | Some(32) | Some(33))
}

#[cfg(not(windows))]
fn can_defer_legacy_cleanup(_: &std::io::Error) -> bool {
    false
}

/// How many times a download that broke off is taken up again before it is given up.
const FETCH_TRIES: u32 = 3;

/// Скачать один голос датасета (mp3 + txt, если он есть) в каталог голосов, сверив с каталогом закреплённой ревизии.
pub fn fetch_voice(
    dir: &std::path::Path,
    name: &str,
    selected_revision: Option<&str>,
    make_card: impl FnOnce(&serde_json::Value) -> Result<crate::voices::library::VoiceCard, String>,
) -> Result<serde_json::Value, String> {
    with_voice_lock(name, || fetch_voice_locked(dir, name, selected_revision, make_card))
}

fn fetch_voice_locked(
    dir: &std::path::Path,
    name: &str,
    selected_revision: Option<&str>,
    make_card: impl FnOnce(&serde_json::Value) -> Result<crate::voices::library::VoiceCard, String>,
) -> Result<serde_json::Value, String> {
    if name.is_empty() || name.contains("..") || name.contains('/') || name.contains('\\') {
        return Err(t!("voices-bad-name"));
    }
    let (catalog, revision) = catalog_with_revision()?;
    validate_selected_revision(selected_revision, &revision)?;
    let entry = catalog["voices"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["name"] == name)
        .cloned()
        .ok_or_else(|| t!("voices-not-in-dataset", name = name.to_string(), dataset = VOICES_DATASET))?;
    let file = entry["file"].as_str().ok_or_else(|| t!("voices-not-in-dataset", name = name.to_string(), dataset = VOICES_DATASET))?;
    let size = entry["size"].as_u64().filter(|s| *s <= VOICE_FILE_LIMIT).ok_or_else(|| t!("voices-bad-size", name = name.to_string()))?;
    // mp3 lives in LFS and carries a SHA-256; the few wav do too; a file without one is checked by size alone
    let sha256 = entry["sha256"].as_str();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    sweep_legacy_parts(dir)?;
    let client = hf_client()?;
    let base = std::path::Path::new(name).file_name().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = std::path::Path::new(file).extension().and_then(|e| e.to_str()).unwrap_or("mp3");
    // the entry carries the URL of the revision its catalog was built from; the text file is asked for by that revision
    let audio = entry["url"].as_str().map(str::to_string).unwrap_or_else(|| file_url(file, &revision));
    let card = make_card(&entry)?;
    let installed_audio = dir.join(format!("{base}.{ext}"));
    let audio_ok = std::fs::metadata(&installed_audio).is_ok_and(|m| m.len() == size)
        && match sha256 { Some(expected) => matches!(crate::setup::sha256_file(&installed_audio, &|| false), Ok(Some(actual)) if actual == expected), None => true };
    let text_ok = match entry["txt_size"].as_u64() {
        Some(n) => std::fs::metadata(dir.join(format!("{base}.txt"))).is_ok_and(|m| m.len() == n),
        None => !dir.join(format!("{base}.txt")).exists(),
    };
    let card_ok = card.source_revision == revision
        && crate::voices::library::read_card(dir, base).is_ok_and(|current| current == card);
    if audio_ok && text_ok && card_ok { return Ok(entry); }
    let stage = dir.join(format!(".{base}.cloud-stage"));
    std::fs::create_dir_all(&stage).map_err(|e| format!("{}: {e}", stage.display()))?;
    let staged_audio = stage.join(format!("{base}.{ext}"));
    if staged_audio.exists() { std::fs::remove_file(&staged_audio).map_err(|e| format!("{}: {e}", staged_audio.display()))?; }
    fetch_checked(&client, &audio, &staged_audio, size, sha256, &|_| {}).map_err(|e| {
        if e.contains("404") { invalidate_catalog_revision(&revision); }
        e
    })?;
    let mut staged = vec![(staged_audio, dir.join(format!("{base}.{ext}")))];
    if let Some(txt) = entry["txt_size"].as_u64() {
        if txt > VOICE_FILE_LIMIT {
            return Err(t!("voices-bad-size", name = format!("{name}.txt")));
        }
        let staged_text = stage.join(format!("{base}.txt"));
        if staged_text.exists() { std::fs::remove_file(&staged_text).map_err(|e| format!("{}: {e}", staged_text.display()))?; }
        fetch_checked(&client, &file_url(&format!("{name}.txt"), &revision), &staged_text, txt, None, &|_| {}).map_err(|e| {
            if e.contains("404") { invalidate_catalog_revision(&revision); }
            e
        })?;
        staged.push((staged_text, dir.join(format!("{base}.txt"))));
    } else {
        discard_obsolete_partials(&stage.join(format!("{base}.txt")), std::path::Path::new(""))?;
    }
    let card_path = stage.join(format!("{base}.json"));
    std::fs::write(&card_path, serde_json::to_vec_pretty(&card).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    staged.push((card_path, dir.join(format!("{base}.json"))));
    for ext in crate::voices::library::AUDIO_EXTS {
        let path = dir.join(format!("{base}.{ext}"));
        if !staged.iter().any(|(_, target)| *target == path) && path.exists() { staged.push((std::path::PathBuf::new(), path)); }
    }
    for ext in ["txt", "words.json"] {
        let path = dir.join(format!("{base}.{ext}"));
        if !staged.iter().any(|(_, target)| *target == path) && path.exists() { staged.push((std::path::PathBuf::new(), path)); }
    }
    publish_voice_files(&stage, &staged)?;
    Ok(entry)
}

fn publish_voice_files(stage: &std::path::Path, staged: &[(std::path::PathBuf, std::path::PathBuf)]) -> Result<(), String> {
    let backup_dir = stage.join(format!("backup-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&backup_dir).map_err(|e| format!("{}: {e}", backup_dir.display()))?;
    let mut backed_up = Vec::new();
    let mut installed = Vec::new();
    for (index, (source, target)) in staged.iter().enumerate() {
        let backup = backup_dir.join(format!("{index}"));
        if target.exists() {
            if let Err(e) = std::fs::rename(target, &backup) {
                let cause = format!("{}: {e}", target.display());
                return Err(match rollback_voice_files(&backed_up, &installed) {
                    Ok(()) => { remove_empty_stage_dir(&backup_dir); cause }
                    Err(rollback) => format!("voice_rollback_failed: {cause}; {rollback}; recovery files are in {}", backup_dir.display()),
                });
            }
            backed_up.push((backup, target.clone()));
        }
        if source.as_os_str().is_empty() { continue; }
        if let Err(e) = std::fs::rename(source, target) {
            let cause = format!("{}: {e}", target.display());
            return Err(match rollback_voice_files(&backed_up, &installed) {
                Ok(()) => { remove_empty_stage_dir(&backup_dir); cause }
                Err(rollback) => format!("voice_rollback_failed: {cause}; {rollback}; recovery files are in {}", backup_dir.display()),
            });
        }
        installed.push(target.clone());
    }
    remove_empty_stage_dir(&backup_dir);
    remove_empty_stage_dir(stage);
    Ok(())
}

fn remove_empty_stage_dir(path: &std::path::Path) {
    if let Err(e) = std::fs::remove_dir(path) {
        if !matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty) {
            tracing::warn!("{}: the empty voice staging directory was kept: {e}", path.display());
        }
    }
}

fn rollback_voice_files(backups: &[(std::path::PathBuf, std::path::PathBuf)], installed: &[std::path::PathBuf]) -> Result<(), String> {
    let mut errors = Vec::new();
    for target in installed {
        if let Err(e) = std::fs::remove_file(target) { errors.push(format!("remove {}: {e}", target.display())); }
    }
    for (backup, target) in backups.iter().rev() {
        if backup.exists() {
            if let Err(e) = std::fs::rename(backup, target) { errors.push(format!("restore {} from {}: {e}", target.display(), backup.display())); }
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

/// Скачать пак голосов (VibeVoice) закреплённой ревизии, сверить SHA-256 и распаковать в `dir` (плоско, .mp3+.txt
/// пары). Прогресс -> cb. Пак, который уже лежит у другой программы timoncool (Dub Studio), берётся у неё без закачки.
pub fn download_pack(dir: &std::path::Path, cb: &dyn Fn(serde_json::Value)) -> Result<serde_json::Value, String> {
    std::fs::create_dir_all(dir).map_err(|e| t!("common-create-dir", path = dir.display().to_string(), error = e.to_string()))?;
    sweep_legacy_parts(dir)?;
    if let Some(app) = take_pack_from_neighbor(dir) {
        let count = pack_files().count();
        let msg = if app.is_empty() { t!("voices-pack-done", count = count) } else { t!("voices-pack-taken", count = count, app = crate::setup::program_name(&app).to_string()) };
        cb(serde_json::json!({ "stage": "voicepack", "msg": msg, "pct": 100 }));
        return Ok(serde_json::json!({ "extracted": count, "taken_from": (!app.is_empty()).then_some(app) }));
    }
    cb(serde_json::json!({ "stage": "voicepack", "msg": t!("voices-pack-downloading"), "pct": 0 }));
    let client = dub_llm::net::builder()
        .timeout(None)
        .build()
        .map_err(|e| format!("http: {e}"))?;
    let zip_path = dir.join("_voice-pack.zip");
    let last = std::sync::Mutex::new(0u64);
    fetch_checked(&client, &crate::setup::mirror_url(VOICE_PACK_URL), &zip_path, VOICE_PACK_SIZE, Some(VOICE_PACK_SHA256), &|got| {
        let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
        if got - *last >= 1 << 20 || got == VOICE_PACK_SIZE {
            *last = got;
            cb(serde_json::json!({ "stage": "voicepack", "msg": t!("voices-pack-downloading"), "pct": (got as f64 / VOICE_PACK_SIZE as f64 * 90.0) }));
        }
    })?;
    cb(serde_json::json!({ "stage": "voicepack", "msg": t!("voices-pack-unpacking"), "pct": 92 }));
    let zf = std::fs::File::open(&zip_path).map_err(|e| t!("voices-open-zip", error = e.to_string()))?;
    let mut zip = zip::ZipArchive::new(zf).map_err(|e| format!("zip: {e}"))?;
    let mut count = 0;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(|e| format!("zip[{i}]: {e}"))?;
        if file.is_dir() { continue; }
        let name = std::path::Path::new(file.name().map_err(|e| format!("zip[{i}]: {e}"))?.as_ref())
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string());
        let Some(name) = name else { continue };
        let out = dir.join(&name);
        let mut o = std::fs::File::create(&out).map_err(|e| t!("voices-create-file", name = name.clone(), error = e.to_string()))?;
        std::io::copy(&mut file, &mut o).map_err(|e| t!("voices-unpack-file", name = name.clone(), error = e.to_string()))?;
        count += 1;
    }
    drop(zip);
    if let Err(e) = std::fs::remove_file(&zip_path) {
        tracing::warn!("{}: the pack archive was not removed after unpacking: {e}", zip_path.display());
    }
    cb(serde_json::json!({ "stage": "voicepack", "msg": t!("voices-pack-done", count = count), "pct": 100 }));
    Ok(serde_json::json!({ "extracted": count }))
}


/// The files of the pack's archive: name, size and SHA-256 of each.
fn pack_files() -> impl Iterator<Item = (&'static str, u64, &'static str)> {
    include_str!("voice_pack.tsv").lines().filter_map(|l| {
        let mut f = l.split('\t');
        Some((f.next()?, f.next()?.parse().ok()?, f.next()?))
    })
}

/// The whole pack linked from the `voices` folder of another program that has every file of it (only the pack's own
/// files, each by its SHA-256: the rest of that folder is the person's voices and is not touched); the program's id,
/// empty when the pack is here already, or None when no program has all of it (a file already here and whole is kept).
fn take_pack_from_neighbor(dir: &std::path::Path) -> Option<String> {
    let whole = |p: &std::path::Path, size: u64, sha256: &str| p.metadata().is_ok_and(|m| m.len() == size) && matches!(crate::setup::sha256_file(p, &|| false), Ok(Some(h)) if h == sha256);
    let missing: Vec<_> = pack_files().filter(|(name, size, sha256)| !whole(&dir.join(name), *size, sha256)).collect();
    if missing.is_empty() {
        return Some(String::new());
    }
    for neighbor in studio_hub_client::neighbors::current() {
        let theirs = neighbor.data_dir.join("voices");
        if !missing.iter().all(|(name, size, _)| theirs.join(name).metadata().is_ok_and(|m| m.len() == *size)) {
            continue;
        }
        let taken = missing.iter().all(|(name, _, sha256)| {
            let placed = studio_hub_client::neighbors::take_file(&theirs.join(name), &dir.join(name), true, |p| whole(p, p.metadata().map_or(0, |m| m.len()), sha256));
            if let Err(e) = &placed {
                tracing::warn!("{name} from {} ({}): {e}", neighbor.app, theirs.display());
            }
            placed.is_ok()
        });
        if taken {
            tracing::info!("[OK] the voice pack taken from {} instead of downloading", neighbor.app);
            return Some(neighbor.app);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_voice_has_only_one_writer_at_a_time() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let workers: Vec<_> = (0..2).map(|_| {
            let active = active.clone();
            let peak = peak.clone();
            std::thread::spawn(move || with_voice_lock("catalog-lock-test", || {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(20));
                active.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            }).unwrap())
        }).collect();
        for worker in workers { worker.join().unwrap(); }
        assert_eq!(peak.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn selected_revision_is_optional_for_old_clients_and_validated_when_sent() {
        assert!(validate_selected_revision(None, "a").is_ok());
        assert!(validate_selected_revision(Some(""), "a").is_ok());
        assert!(validate_selected_revision(Some("a"), "a").is_ok());
        assert_eq!(validate_selected_revision(Some("old"), "new").unwrap_err(), "catalog_revision_changed:new");
    }

    #[test]
    fn a_failed_voice_publication_restores_the_complete_previous_set() {
        let dir = tempfile::tempdir().unwrap();
        let stage = tempfile::tempdir_in(dir.path()).unwrap();
        for (file, body) in [("voice.mp3", b"old audio".as_slice()), ("voice.txt", b"old transcript".as_slice()), ("voice.json", b"old card".as_slice())] {
            std::fs::write(dir.path().join(file), body).unwrap();
        }
        std::fs::write(stage.path().join("stage.mp3"), b"new audio").unwrap();
        std::fs::write(stage.path().join("stage.txt"), b"new transcript").unwrap();
        let publish = vec![
            (stage.path().join("stage.mp3"), dir.path().join("voice.mp3")),
            (stage.path().join("stage.txt"), dir.path().join("voice.txt")),
            (stage.path().join("missing.json"), dir.path().join("voice.json")),
        ];
        assert!(publish_voice_files(stage.path(), &publish).is_err());
        assert_eq!(std::fs::read(dir.path().join("voice.mp3")).unwrap(), b"old audio");
        assert_eq!(std::fs::read(dir.path().join("voice.txt")).unwrap(), b"old transcript");
        assert_eq!(std::fs::read(dir.path().join("voice.json")).unwrap(), b"old card");
    }

    #[test]
    fn a_rollback_failure_is_reported_and_keeps_its_backup() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup-audio");
        let target = dir.path().join("voice.mp3");
        std::fs::write(&backup, b"previous audio").unwrap();
        std::fs::create_dir(&target).unwrap();
        let error = rollback_voice_files(&[(backup.clone(), target)], &[]).unwrap_err();
        assert!(error.contains("restore"));
        assert_eq!(std::fs::read(backup).unwrap(), b"previous audio");
    }

    #[test]
    fn voice_downloads_are_pinned_to_a_commit() {
        // The urls of a process that has not asked HF yet use the pinned commit: no branch name, always a commit.
        for url in [VOICE_PACK_URL.to_string(), file_url("RU_Female_x.mp3", VOICES_REVISION)] {
            assert!(!url.contains("/resolve/main/"), "{url}");
            let rev = url.split("/resolve/").nth(1).and_then(|r| r.split('/').next()).unwrap_or_default();
            assert!(rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()), "{url}");
        }
        assert_eq!(VOICE_PACK_SHA256.len(), 64);
    }

    #[test]
    fn the_unchanged_pack_keeps_its_legacy_resume_file() {
        let dest = std::path::Path::new("_voice-pack.zip");
        assert_eq!(partial_path(dest, VOICE_PACK_URL), std::path::PathBuf::from("_voice-pack.zip.part"));
        let revision = "a".repeat(40);
        assert_eq!(partial_path(dest, &file_url("pack.zip", &revision)), std::path::PathBuf::from(format!("_voice-pack.zip.{revision}.part")));
    }

    #[test]
    fn cloud_downloads_keep_the_current_resume_part_and_drop_obsolete_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("voice.mp3");
        let old = dest.with_extension("mp3.old.part");
        let current = dest.with_extension("mp3.current.part");
        std::fs::write(&old, b"obsolete").unwrap();
        std::fs::write(&current, b"resume me").unwrap();
        discard_obsolete_partials(&dest, &current).unwrap();
        assert!(!old.exists());
        assert_eq!(std::fs::read(current).unwrap(), b"resume me");
    }

    #[test]
    fn hugging_face_mirror_rewrites_only_the_host_and_preserves_pack_resume_identity() {
        assert_eq!(api_host(false), "huggingface.co");
        assert_eq!(api_host(true), crate::setup::HF_MIRROR_HOST);
        let canonical = VOICE_PACK_URL;
        let mirrored = crate::setup::mirror_url(canonical);
        assert!(mirrored.starts_with("https://hf-mirror.com/"));
        assert!(is_voice_pack_url(canonical));
        assert!(is_voice_pack_url(&mirrored));
        assert_eq!(partial_path(std::path::Path::new("_voice-pack.zip"), &mirrored), std::path::PathBuf::from("_voice-pack.zip.part"));
    }
    #[test]
    fn the_dataset_revision_is_the_commit_of_the_answer_never_the_name_of_a_branch() {
        let answer = serde_json::json!({ "id": "nerualdreming/russia_voices", "sha": "343e91b68909798d799133dadd00a016b2c0cd5d" });
        assert_eq!(revision_of(&answer).as_deref(), Some("343e91b68909798d799133dadd00a016b2c0cd5d"));
        assert_eq!(revision_of(&serde_json::json!({ "sha": "main" })), None);
        assert_eq!(revision_of(&serde_json::json!({ "sha": "343e91b" })), None);
        assert_eq!(revision_of(&serde_json::json!({})), None);
        // the pinned commit is the fallback when HF is not asked: it must be a commit, not a branch
        assert!(VOICES_REVISION.len() == 40 && VOICES_REVISION.bytes().all(|b| b.is_ascii_hexdigit()), "{VOICES_REVISION}");
        assert!(file_url("RU_Female_x.mp3", VOICES_REVISION).contains(VOICES_REVISION));
    }

    #[test]
    fn catalog_files_keep_the_revision_returned_by_the_api() {
        use dub_llm::test_http::{serve, Reply};
        let revision = "c".repeat(40);
        let info = serde_json::json!({"id": VOICES_DATASET, "sha": revision}).to_string();
        let tree = serde_json::json!([
            {"type":"file","size":11,"path":"RU_X.mp3"},
            {"type":"file","size":5,"path":"RU_X.txt"}
        ]).to_string();
        let metadata = "{\"file\":\"RU_X.mp3\",\"name\":\"X\",\"gender\":\"female\",\"language\":\"ru\"}\n";
        let server = serve(vec![
            Reply::json(200, &info),
            Reply::json(200, &tree),
            Reply::bytes(200, "text/plain", metadata.as_bytes().to_vec()),
        ]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let base = server.base();
        let (catalog, found_revision, fallback) = fetch_catalog_at(&client, &base, std::time::Instant::now()).unwrap();
        assert_eq!(found_revision, revision);
        assert!(!fallback);
        assert_eq!(catalog["revision"].as_str(), Some(revision.as_str()));
        assert!(catalog["voices"][0]["url"].as_str().unwrap().contains(&format!("/resolve/{revision}/")));
        assert!(server.request(0).contains(&format!("/api/datasets/{VOICES_DATASET}")));
        assert!(server.request(1).contains(&format!("/tree/{revision}?recursive=1")));
        assert!(server.request(2).contains(&format!("/resolve/{revision}/metadata.jsonl")));
    }

    #[test]
    fn a_failed_revision_lookup_uses_the_pinned_catalog_and_keeps_the_lookup_cause() {
        use dub_llm::test_http::{serve, Reply};
        let tree = serde_json::json!([{"type":"file","size":4,"path":"RU_Y.mp3"}]).to_string();
        let metadata = "{\"file\":\"RU_Y.mp3\",\"name\":\"Y\"}\n";
        let server = serve(vec![
            Reply::json(500, "{\"error\":\"unavailable\"}"),
            Reply::json(200, &tree),
            Reply::bytes(200, "text/plain", metadata.as_bytes().to_vec()),
        ]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let (catalog, revision, fallback) = fetch_catalog_at(&client, &server.base(), std::time::Instant::now()).unwrap();
        assert!(fallback);
        assert_eq!(revision, VOICES_REVISION);
        assert_eq!(catalog["revision"].as_str(), Some(VOICES_REVISION));
        assert!(catalog["voices"][0]["url"].as_str().unwrap().contains(VOICES_REVISION));
        assert!(server.request(1).contains(&format!("/tree/{VOICES_REVISION}?recursive=1")));
        assert!(server.request(2).contains(&format!("/resolve/{VOICES_REVISION}/metadata.jsonl")));

        let unavailable = serve(vec![Reply::json(500, "{}"), Reply::json(500, "{}")]);
        let error = fetch_catalog_at(&client, &unavailable.base(), std::time::Instant::now()).unwrap_err();
        assert!(error.contains("the dataset revision was not read"), "{error}");
    }

    #[test]
    fn legacy_partial_sweep_keeps_revisioned_and_pack_resume_files() {
        let dir = tempfile::tempdir().unwrap();
        let revision = "d".repeat(40);
        let active_name = format!("active.mp3.{revision}.part");
        for (name, data) in [
            ("old.mp3.part", b"old".as_slice()),
            (active_name.as_str(), b"active".as_slice()),
            ("pinned.wav.pinned.part", b"pinned".as_slice()),
            ("_voice-pack.zip.part", b"archive resume".as_slice()),
            ("metadata.txt", b"unrelated".as_slice()),
        ] {
            std::fs::write(dir.path().join(name), data).unwrap();
        }
        std::fs::create_dir(dir.path().join("directory.part")).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
        let workers: Vec<_> = (0..2)
            .map(|_| {
                let root = dir.path().to_path_buf();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    sweep_legacy_parts(&root)
                })
            })
            .collect();
        barrier.wait();
        for worker in workers {
            worker.join().unwrap().unwrap();
        }
        assert!(!dir.path().join("old.mp3.part").exists());
        assert!(dir.path().join("directory.part").is_dir());
        assert!(dir.path().join(format!("active.mp3.{revision}.part")).exists());
        assert!(dir.path().join("pinned.wav.pinned.part").exists());
        assert!(dir.path().join("_voice-pack.zip.part").exists());
        assert!(dir.path().join("metadata.txt").exists());
    }

    #[test]
    fn the_catalog_joins_metadata_with_the_file_list_and_follows_its_pages() {
        let items: Vec<serde_json::Value> = serde_json::from_str(r#"[
            {"type":"file","oid":"fd3a","size":6038690,"lfs":{"oid":"d4c4af1c2704a671f9352cd300b80bb92eee4d88b7642b84aa073009140cc710","size":6038690},"path":"RU_Female_abramova_oljga.mp3"},
            {"type":"file","oid":"517a","size":7928,"path":"RU_Female_abramova_oljga.txt"},
            {"type":"file","oid":"aa","size":10,"path":"EN_Male_no_lfs.wav"},
            {"type":"file","oid":"bb","size":5,"lfs":{"oid":"cc","size":5},"path":"RU_Child_x.mp3"}
        ]"#).unwrap();
        let meta = metadata_rows(concat!(
            "{\"file\":\"RU_Female_abramova_oljga.mp3\",\"name\":\"Ольга Абрамова\",\"gender\":\"female\",\"age_group\":\"adult\",\"language\":\"ru\",\"description\":\"диктор\",\"duration_s\":25.8,\"birth_year\":1970}\n",
            "{\"file\":\"EN_Male_no_lfs.wav\",\"name\":\"No Lfs\",\"gender\":\"male\",\"age_group\":\"adult\",\"language\":\"en\",\"duration_s\":9.0}\n",
            "{\"file\":\"RU_Child_x.mp3\",\"name\":\"Kid\",\"gender\":\"female\",\"age_group\":\"child\",\"language\":\"ru\",\"duration_s\":5.0}\n",
            "not json, skipped\n",
            "{\"file\":\"RU_Missing.mp3\",\"name\":\"Gone\",\"gender\":\"male\"}\n",
        ));
        let v = voices_of(&items, &meta, VOICES_REVISION);
        let by = |name: &str| v.iter().find(|x| x["name"] == name).unwrap_or_else(|| panic!("{name} not in {v:?}"));
        assert_eq!(v.len(), 3, "a metadata row whose audio is not in the dataset is dropped: {v:?}");
        let a = by("RU_Female_abramova_oljga");
        assert_eq!((a["size"].as_u64(), a["txt_size"].as_u64(), a["gender"].as_str()), (Some(6038690), Some(7928), Some("female")));
        assert_eq!((a["displayName"].as_str(), a["age_group"].as_str(), a["language"].as_str(), a["duration_s"].as_f64(), a["birth_year"].as_i64()), (Some("Ольга Абрамова"), Some("adult"), Some("ru"), Some(25.8), Some(1970)));
        assert!(a["url"].as_str().unwrap().contains(VOICES_REVISION) && a["url"].as_str().unwrap().ends_with(".mp3"));
        // a wav without a SHA-256 is offered, checked by size, and keeps its extension in the url
        let w = by("EN_Male_no_lfs");
        assert_eq!((w["sha256"].clone(), w["txt_size"].clone(), w["file"].as_str()), (serde_json::Value::Null, serde_json::Value::Null, Some("EN_Male_no_lfs.wav")));
        assert_eq!(by("RU_Child_x")["txt_size"], serde_json::Value::Null);
        let mut h = reqwest::header::HeaderMap::new();
        h.insert("link", "<https://huggingface.co/api/datasets/nerualdreming/russia_voices/tree/x?recursive=1&cursor=abc>; rel=\"next\"".parse().unwrap());
        assert_eq!(next_page(&h).as_deref(), Some("https://huggingface.co/api/datasets/nerualdreming/russia_voices/tree/x?recursive=1&cursor=abc"));
        assert_eq!(next_page(&reqwest::header::HeaderMap::new()), None);
    }

    #[test]
    fn metadata_rows_reject_bad_types_and_normalize_optional_values() {
        let rows = metadata_rows(concat!(
            "{\"file\":\" A.mp3 \",\"name\":\"  Anna  \",\"gender\":4,\"age_group\":null,\"language\":\" RU \",\"description\":\"  Voice  \",\"duration_s\":\"NaN\",\"birth_year\":-1}\n",
            "{\"file\":17,\"name\":\"bad file\"}\n",
            "{\"file\":\"b.mp3\",\"duration_s\":-2,\"birth_year\":\"2001\"}\n",
        ));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].file, "A.mp3");
        assert_eq!(rows[0].name.as_deref(), Some("  Anna  "));
        assert!(rows[0].gender.is_none() && rows[0].age_group.is_none());
        assert_eq!(rows[0].language.as_deref(), Some(" RU "));
        assert!(rows[0].duration_s.unwrap().is_nan());
        assert_eq!(rows[0].birth_year, None);
        assert_eq!(rows[1].duration_s, Some(-2.0));
        assert_eq!(rows[1].birth_year, Some(2001));
    }
    #[test]
    fn the_catalog_filters_by_the_metadata_fields() {
        let meta = metadata_rows(concat!(
            "{\"file\":\"RU_Female_adult.mp3\",\"name\":\"Анна\",\"gender\":\"female\",\"age_group\":\"adult\",\"language\":\"ru\",\"description\":\"спокойный диктор\",\"duration_s\":30.0}\n",
            "{\"file\":\"RU_Female_child.mp3\",\"name\":\"Катя\",\"gender\":\"female\",\"age_group\":\"child\",\"language\":\"ru\",\"description\":\"ребёнок\",\"duration_s\":8.0}\n",
            "{\"file\":\"EN_Male_adult.mp3\",\"name\":\"John\",\"gender\":\"male\",\"age_group\":\"adult\",\"language\":\"en\",\"description\":\"narrator\",\"duration_s\":60.0}\n",
        ));
        let items: Vec<serde_json::Value> = ["RU_Female_adult", "RU_Female_child", "EN_Male_adult"]
            .iter()
            .map(|n| serde_json::json!({"type":"file","size":5,"lfs":{"oid":"aa","size":5},"path":format!("{n}.mp3")}))
            .collect();
        let all = voices_of(&items, &meta, VOICES_REVISION);
        let names = |f: &CatalogFilter| filter_catalog(&all, f).iter().map(|v| v["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(names(&CatalogFilter { gender: Some("female".into()), age_group: Some("child".into()), language: Some("ru".into()), ..Default::default() }), ["RU_Female_child"]);
        assert_eq!(names(&CatalogFilter { min_duration: Some(10.0), ..Default::default() }), ["EN_Male_adult", "RU_Female_adult"]);
        assert_eq!(names(&CatalogFilter { query: Some("narrator".into()), ..Default::default() }), ["EN_Male_adult"]);
        assert_eq!(names(&CatalogFilter { query: Some("катя".into()), ..Default::default() }), ["RU_Female_child"]);
        assert_eq!(names(&CatalogFilter::default()).len(), 3);
    }

    #[test]
    fn a_download_is_checked_before_it_takes_its_name() {
        use dub_llm::test_http::{serve, Reply};
        use sha2::{Digest, Sha256};
        let _lang = crate::i18n::test_language("ru");
        let body = b"voice bytes".to_vec();
        let sha: String = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
        let reply = || Reply::bytes(200, "audio/mpeg", body.clone());
        let server = serve(vec![reply(), reply(), reply(), reply(), reply()]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v.mp3");
        let n = body.len() as u64;
        fetch_checked(&client, &format!("{}/v", server.base()), &dest, n, Some(&sha), &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        let other = dir.path().join("w.mp3");
        assert!(fetch_checked(&client, &format!("{}/v", server.base()), &other, n, Some(&"0".repeat(64)), &|_| {}).unwrap_err().contains("SHA-256"));
        let short = fetch_checked(&client, &format!("{}/v", server.base()), &other, n + 1, None, &|_| {}).unwrap_err();
        assert!(short.contains("закреплено"), "{short}");
        assert!(!other.exists(), "a file that failed its check never appears");
    }

    /// A download that broke off goes on from where it stopped: the part kept is asked for the rest.
    #[test]
    fn a_broken_download_goes_on_from_where_it_stopped() {
        use dub_llm::test_http::{serve, Reply};
        let body = b"voice bytes in two parts".to_vec();
        let server = serve(vec![Reply::bytes(206, "audio/mpeg", body[10..].to_vec())]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v.mp3");
        std::fs::write(dir.path().join("v.mp3.0123456789abcdef0123456789abcdef01234567.part"), &body[..10]).unwrap();
        fetch_checked(&client, &format!("{}/resolve/0123456789abcdef0123456789abcdef01234567/v", server.base()), &dest, body.len() as u64, None, &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
    }

    /// A part already whole on disk takes its name without asking the server anything.
    #[test]
    fn a_whole_part_takes_its_name_without_asking_again() {
        use dub_llm::test_http::serve;
        let body = b"voice bytes, all of them".to_vec();
        let server = serve(vec![]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v.mp3");
        std::fs::write(dir.path().join("v.mp3.0123456789abcdef0123456789abcdef01234567.part"), &body).unwrap();
        fetch_checked(&client, &format!("{}/resolve/0123456789abcdef0123456789abcdef01234567/v", server.base()), &dest, body.len() as u64, None, &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
    }

    #[test]
    fn a_part_of_another_revision_is_not_taken_for_this_one() {
        use dub_llm::test_http::{serve, Reply};
        let body = b"new revision bytes".to_vec();
        let server = serve(vec![Reply::bytes(200, "audio/mpeg", body.clone())]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v.mp3");
        let old_rev = "a".repeat(40);
        let new_rev = "b".repeat(40);
        // the old part has the same length as the new file, so only the revision in its name keeps it from being published
        std::fs::write(dir.path().join(format!("v.mp3.{old_rev}.part")), b"old revision bytes").unwrap();
        fetch_checked(&client, &format!("{}/resolve/{new_rev}/v", server.base()), &dest, body.len() as u64, None, &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
    }

    /// A part longer than the file is another file's: it is dropped and the file downloaded anew, not given the name.
    #[test]
    fn a_part_longer_than_the_file_is_downloaded_anew() {
        use dub_llm::test_http::{serve, Reply};
        let body = b"the voice as it is now".to_vec();
        let server = serve(vec![Reply::bytes(200, "audio/mpeg", body.clone())]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v.mp3");
        std::fs::write(dir.path().join("v.mp3.0123456789abcdef0123456789abcdef01234567.part"), b"an earlier and longer version of this voice").unwrap();
        fetch_checked(&client, &format!("{}/resolve/0123456789abcdef0123456789abcdef01234567/v", server.base()), &dest, body.len() as u64, None, &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
    }


    #[test]
    fn the_pack_lists_every_file_of_its_archive_with_size_and_hash() {
        let files: Vec<_> = pack_files().collect();
        assert_eq!(files.len(), 100);
        assert!(files.iter().all(|(name, size, sha)| !name.is_empty() && *size > 0 && sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())));
        let names: std::collections::HashSet<_> = files.iter().map(|f| f.0).collect();
        assert_eq!(names.len(), files.len());
    }
}
