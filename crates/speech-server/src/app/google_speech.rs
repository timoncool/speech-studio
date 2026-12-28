//! Google Gemini TTS как движок проекта (`google_tts.rs` Dub, пачки — `loc-tts` Game Dub): модель и режим — из
//! «Облака», голос — проекта. Задача озвучки заранее собирает свои фразы и получает их звук в кэш папки проекта:
//! обычный режим — параллельными запросами, Batch (вдвое дешевле) — одной пачкой, «авто» — пачкой от одиннадцати фраз.
//! Ключ кэша — модель, голос, текст, указание и номер дубля: перезвучка — новый запрос, повтор после сбоя — уже
//! оплаченный звук. Журнал пачки пишется до отправки: после сбоя пачка находится в Google по своему имени, а не
//! отправляется второй раз. Итог каждой задачи — отчёт в папке проекта (`cloud/google-report.json`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::speech::SpeechPaths;
use serde_json::{json, Value};

const SR: u32 = 24_000;
const BATCH_POLL_SECS: u64 = 30;
/// Сколько фраз «авто» отправляет прямыми запросами: больше — пачкой (правило Game Dub для доводки).
const AUTO_DIRECT_MAX: usize = 10;
/// Пачка, которой нет в списке Google через столько после отправки, не создалась.
const UNLISTED_AFTER_SECS: i64 = 30 * 60;
/// Чтение статуса и результатов повторяется: обрыв сети за часы ожидания не должен ронять задачу.
const READ_ATTEMPTS: u32 = 20;
/// Обычный запрос при 429 и 5xx повторяется столько раз.
const DIRECT_ATTEMPTS: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Standard,
    Batch,
    Auto,
}

pub struct Setup {
    pub model: String,
    pub voice: String,
    pub mode: Mode,
}

/// Фраза задачи: текст, указание и номер дубля блока.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    pub text: String,
    pub style: String,
    pub n: u32,
}

#[cfg(test)]
impl Want {
    pub(crate) fn cache_in_worker(dir: &Path, before_write: impl FnOnce() + Send) -> Result<(), String> {
        let bind = SpeechPaths::dispatch_worker();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let _binding = bind();
                let response = json!({"candidates":[{"content":{"parts":[{"inlineData":{
                    "mimeType":"audio/L16", "data":"AAAA".repeat(80)
                }}]}}]});
                before_write();
                keep(dir, "test", &response).map(drop)
            }).join().unwrap()
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakeOrigin {
    Direct,
    NewBatch,
    RestoredBatch,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObservedTake {
    pub key: String,
    pub want: Option<Want>,
    pub samples: Vec<f32>,
    pub origin: TakeOrigin,
}

/// Модель (проекта, иначе студии), голос проекта и режим студии; без модели или голоса — ошибка с тем, что задать.
pub fn setup(models_root: &Path, model: &str, voice: &str) -> Result<Setup, String> {
    let sel = crate::engines::models::load_selection(models_root);
    let model = match model.trim() {
        "" => sel.get("google_tts_model").and_then(Value::as_str).unwrap_or("").trim().to_string(),
        m => m.to_string(),
    };
    let model = if model.is_empty() { crate::integrations::google_tts::DEFAULT_MODEL.to_string() } else { model };
    let voice = match voice.trim() {
        "" => crate::integrations::cloud_voices::default_voice(&model).ok_or_else(|| t!("google-no-voice"))?,
        v => v,
    };
    let mode = match sel.get("google_tts_mode").and_then(Value::as_str) {
        Some("batch") => Mode::Batch,
        Some("auto") => Mode::Auto,
        _ => Mode::Standard,
    };
    Ok(Setup { model, voice: voice.to_string(), mode })
}

fn client() -> Result<crate::integrations::google_tts::Client, String> {
    let (key, _) = crate::platform::credentials::google_api_key().ok_or_else(|| t!("cloud-no-key", provider = "Google"))?;
    crate::integrations::google_tts::Client::new(key)
}

fn key_of(s: &Setup, text: &str, style: &str, n: u32) -> String {
    blake3::hash(format!("{}|{}|{text}|{style}|{n}", s.model, s.voice).as_bytes()).to_hex()[..20].to_string()
}

fn wants_by_key(s: &Setup, wants: &[Want]) -> HashMap<String, Want> {
    wants
        .iter()
        .map(|w| (key_of(s, &w.text, &w.style, w.n), w.clone()))
        .collect()
}

fn cloud_dir(project_dir: &Path) -> PathBuf {
    project_dir.join("cloud")
}

fn cache(project_dir: &Path, key: &str) -> PathBuf {
    cloud_dir(project_dir).join("google").join(format!("{key}.wav"))
}

/// Фразы, которые задача не получила, с причиной: блок с такой фразой падает с ней, а не идёт другим путём.
fn failed_path(project_dir: &Path) -> PathBuf {
    cloud_dir(project_dir).join("google-failed.json")
}

fn journal_path(project_dir: &Path) -> PathBuf {
    cloud_dir(project_dir).join("google-batch.json")
}

fn report_path(project_dir: &Path) -> PathBuf {
    cloud_dir(project_dir).join("google-report.json")
}

fn history_dir(project_dir: &Path) -> PathBuf {
    cloud_dir(project_dir).join("google-batches")
}

/// Звук ответа Google: PCM L16 24 кГц как есть, другой формат — через ffmpeg.
fn samples_of(mime: &str, bytes: &[u8]) -> Result<Vec<f32>, String> {
    if mime.contains("L16") || mime.contains("pcm") {
        return Ok(bytes.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect());
    }
    let dir = tempfile::Builder::new().prefix("google-").tempdir().map_err(|e| e.to_string())?;
    let (src, wav) = (dir.path().join("in.bin"), dir.path().join("out.wav"));
    std::fs::write(&src, bytes).map_err(|e| e.to_string())?;
    SpeechPaths::check_dispatch()?;
    crate::audio::media::extract_audio(&src, &wav, SR, 1)?;
    crate::audio::wavio::read_mono_f32(&wav).map(|(s, _)| s)
}

fn spend(repo_root: &Path, pid: &str, s: &Setup, usage: &Value, batch: bool) -> Option<f64> {
    let cost = crate::integrations::google_tts::estimate(&s.model, batch, usage).get("usd").and_then(Value::as_f64);
    crate::app::spending::record(repo_root, crate::app::spending::Spent {
        at: chrono::Utc::now().timestamp_millis(),
        day: chrono::Local::now().format("%Y-%m-%d").to_string(),
        project: pid.to_string(),
        provider: if batch { "google-batch" } else { "google" }.into(),
        model: s.model.clone(),
        task: "speech".into(),
        estimate: cost,
        cost: None,
        cost_source: if cost.is_some() { "estimate" } else { "unknown" }.into(),
        origin: crate::app::context::current_actor(),
    });
    cost
}

/// Ответ с целым клипом — в кэш; иначе ошибка с причиной Google (фильтр, обрыв).
fn keep(project_dir: &Path, key: &str, response: &Value) -> Result<Vec<f32>, String> {
    let (mime, bytes) = crate::integrations::google_tts::audio(response)?;
    let samples = samples_of(&mime, &bytes)?;
    let _publication = SpeechPaths::queued_guard()?;
    let path = cache(project_dir, key);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    crate::audio::wavio::write_mono_f32(&path, &samples, SR)?;
    Ok(samples)
}

fn keep_observed(
    project_dir: &Path,
    key: &str,
    want: Option<Want>,
    response: &Value,
    origin: TakeOrigin,
    on_take: &(dyn Fn(ObservedTake) + Send + Sync),
) -> Result<(), String> {
    let samples = keep(project_dir, key, response)?;
    on_take(ObservedTake {
        key: key.to_string(),
        want,
        samples,
        origin,
    });
    Ok(())
}

fn cancelled() -> bool {
    crate::jobs::current().is_some_and(|c| c.is_cancelled())
}

/// Пауза с проверкой отмены каждую секунду.
fn pause(secs: u64) -> Result<(), String> {
    for _ in 0..secs {
        if cancelled() {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

/// Повтор того, что безопасно повторять (статус, скачивание): ждём дольше с каждой неудачей.
fn retried<T>(what: &str, progress: &dyn Fn(Value), mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        SpeechPaths::check_dispatch()?;
        match f() {
            Ok(v) => return Ok(v),
            Err(e) if attempt < READ_ATTEMPTS => {
                let wait = 30 * u64::from(attempt.min(10));
                progress(json!({ "type": "progress", "stage": "speech_synth", "msg": t!("google-retry", what = what.to_string(), attempt = attempt as i64, of = READ_ATTEMPTS as i64, secs = wait as i64, error = e.chars().take(200).collect::<String>()) }));
                pause(wait)?;
            }
            Err(e) => return Err(t!("google-read-failed", what = what.to_string(), attempts = READ_ATTEMPTS as i64, error = explain(&e))),
        }
    }
}

/// Отказ по деньгам или доступу (предоплата кончилась, потолок трат, ключ без прав): следующие запросы не пройдут.
fn account_refused(error: &str) -> bool {
    error.contains(" 402 ") || error.contains(" 403 ") || error.contains("spending cap") || error.contains("prepayment")
}

/// Ответ Google, который пользователь может исправить сам, — фразой с действием; остальное — как прислал Google.
pub fn explain(error: &str) -> String {
    let low = error.to_lowercase();
    let code = [" 402 ", " 403 ", " 429 ", " 400 "].iter().find(|c| error.contains(**c)).map(|c| c.trim()).unwrap_or("");
    let said = if low.contains("prepayment") || code == "402" {
        t!("google-err-prepayment")
    } else if low.contains("spending cap") {
        t!("google-err-cap")
    } else if low.contains("api_key_invalid") || low.contains("api key not valid") {
        t!("google-err-key")
    } else if code == "403" {
        t!("google-err-access")
    } else if code == "429" {
        t!("google-err-rate")
    } else if low.contains("prohibited_content") || low.contains("block reason") || low.contains("\"safety\"") {
        return t!("google-err-filter");
    } else {
        return error.to_string();
    };
    if code.is_empty() { said } else { format!("{said} (Google {code})") }
}

/// Обычный запрос: 429 и 5xx повторяются с паузой, отказ фильтра и прочее — сразу ошибка.
fn direct(c: &crate::integrations::google_tts::Client, s: &Setup, text: &str, style: &str) -> Result<Value, String> {
    let request = crate::integrations::google_tts::request(text, &s.voice, style)?;
    let mut attempt = 0;
    loop {
        attempt += 1;
        SpeechPaths::check_dispatch()?;
        match c.generate(&s.model, &request) {
            Ok(r) => return Ok(r),
            Err(e) if attempt < DIRECT_ATTEMPTS && !account_refused(&e) && (e.contains(" 429 ") || e.contains(" 500 ") || e.contains(" 502 ") || e.contains(" 503 ") || e.contains(" 504 ")) => {
                pause(5 * 3u64.pow(attempt - 1))?;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Фраза Gemini TTS (24 кГц) для блока: из кэша задачи; фраза, которую задача не получила, — ошибка с причиной;
/// фраза вне задачи (проба правила) — обычным запросом.
pub fn phrase(repo_root: &Path, models_root: &Path, project_dir: &Path, pid: &str, s: &Setup, text: &str, style: &str, n: u32) -> Result<(Vec<f32>, Option<f64>), String> {
    let key = key_of(s, text, style, n);
    let path = cache(project_dir, &key);
    if path.is_file() {
        return crate::audio::wavio::read_mono_f32(&path).map(|(x, _)| (x, None));
    }
    let failed: HashMap<String, String> = std::fs::read(failed_path(project_dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if let Some(error) = failed.get(&key) {
        return Err(t!("google-phrase-failed", error = explain(error)));
    }
    crate::app::spending::check_limit(repo_root, models_root, None)?;
    let response = direct(&client()?, s, text, style).map_err(|e| explain(&e))?;
    let samples = keep(project_dir, &key, &response)?;
    let cost = spend(repo_root, pid, s, &response["usageMetadata"], false);
    Ok((samples, cost))
}

/// Звук всех фраз задачи заранее, в кэш: обычными запросами в несколько потоков или пачкой, по режиму. Фразы, которые
/// не получились, записываются с причиной; отчёт задачи — в `cloud/google-report.json`.
pub fn prefetch(repo_root: &Path, models_root: &Path, project_dir: &Path, pid: &str, s: &Setup, wants: &[Want], progress: &dyn Fn(Value)) -> Result<Value, String> {
    prefetch_observed(repo_root, models_root, project_dir, pid, s, wants, progress, &|_| {})
}

/// `prefetch` that reports every provider-paid take with the samples returned by `keep` and its actual origin.
pub fn prefetch_observed(
    repo_root: &Path,
    models_root: &Path,
    project_dir: &Path,
    pid: &str,
    s: &Setup,
    wants: &[Want],
    progress: &dyn Fn(Value),
    on_take: &(dyn Fn(ObservedTake) + Send + Sync),
) -> Result<Value, String> {
    let mut keys: Vec<(String, &Want)> = Vec::new();
    for w in wants {
        let key = key_of(s, &w.text, &w.style, w.n);
        if !cache(project_dir, &key).is_file() && !keys.iter().any(|(k, _)| *k == key) {
            keys.push((key, w));
        }
    }
    let pending = journal_path(project_dir).is_file();
    if keys.is_empty() && !pending {
        return Ok(json!({ "phrases": wants.len(), "cached": wants.len() }));
    }
    let batch = pending || s.mode == Mode::Batch || (s.mode == Mode::Auto && keys.len() > AUTO_DIRECT_MAX);
    let started = Instant::now();
    // Only the key computed from the current setup proves which current Want a provider row belongs to.
    let known = wants_by_key(s, wants);
    let c = client()?;
    let (failed, cost, batch_name) = if batch {
        batch_run_with(&c, repo_root, models_root, project_dir, pid, s, &keys, progress, &known, on_take)?
    } else {
        direct_run_with(&c, repo_root, models_root, project_dir, pid, s, &keys, progress, on_take)?
    };
    let path = failed_path(project_dir);
    let mut all: HashMap<String, String> = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    for (key, _) in &keys {
        all.remove(key);
    }
    all.extend(failed.iter().map(|(k, e)| (k.clone(), e.clone())));
    std::fs::create_dir_all(cloud_dir(project_dir)).map_err(|e| e.to_string())?;
    save(&path, &json!(all))?;
    let report = json!({
        "at": chrono::Utc::now().to_rfc3339(),
        "mode": if batch { "batch" } else { "standard" },
        "setting": format!("{:?}", s.mode).to_lowercase(),
        "model": s.model,
        "voice": s.voice,
        "phrases": wants.len(),
        "requested": keys.len(),
        "cached": wants.len() - keys.len(),
        "ok": keys.len() - failed.len(),
        "failed": failed.iter().map(|(k, e)| json!({ "key": k, "text": keys.iter().find(|(kk, _)| kk == k).map(|(_, w)| w.text.clone()), "error": e })).collect::<Vec<_>>(),
        "cost_estimate_usd": cost,
        "seconds": started.elapsed().as_secs_f64(),
        "batch": batch_name,
    });
    save(&report_path(project_dir), &report)?;
    Ok(report)
}

/// Обычные запросы в `or_concurrency` потоков.
#[allow(clippy::too_many_arguments)]
fn direct_run(c: &crate::integrations::google_tts::Client, repo_root: &Path, models_root: &Path, project_dir: &Path, pid: &str, s: &Setup, keys: &[(String, &Want)], progress: &dyn Fn(Value)) -> Result<(HashMap<String, String>, Option<f64>, Option<String>), String> {
    let on_take = |_: ObservedTake| {};
    direct_run_with(c, repo_root, models_root, project_dir, pid, s, keys, progress, &on_take)
}

#[allow(clippy::too_many_arguments)]
fn direct_run_with(
    c: &crate::integrations::google_tts::Client,
    repo_root: &Path,
    models_root: &Path,
    project_dir: &Path,
    pid: &str,
    s: &Setup,
    keys: &[(String, &Want)],
    progress: &dyn Fn(Value),
    on_take: &(dyn Fn(ObservedTake) + Send + Sync),
) -> Result<(HashMap<String, String>, Option<f64>, Option<String>), String> {
    let request = |w: &Want| direct(c, s, &w.text, &w.style);
    direct_run_requests(repo_root, models_root, project_dir, pid, s, keys, progress, &request, on_take)
}

#[allow(clippy::too_many_arguments)]
fn direct_run_requests(
    repo_root: &Path,
    models_root: &Path,
    project_dir: &Path,
    pid: &str,
    s: &Setup,
    keys: &[(String, &Want)],
    progress: &dyn Fn(Value),
    request: &(dyn Fn(&Want) -> Result<Value, String> + Send + Sync),
    on_take: &(dyn Fn(ObservedTake) + Send + Sync),
) -> Result<(HashMap<String, String>, Option<f64>, Option<String>), String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    crate::app::spending::check_limit(repo_root, models_root, None)?;
    let threads = crate::engines::models::openrouter_concurrency(models_root).min(keys.len()).max(1);
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let failed: Mutex<HashMap<String, String>> = Mutex::new(HashMap::new());
    // первый отказ по деньгам или доступу останавливает остальные запросы: они получат ту же причину
    let refused: Mutex<Option<String>> = Mutex::new(None);
    let cost: Mutex<Option<f64>> = Mutex::new(None);
    let ctl = crate::jobs::current();
    let total = keys.len();
    progress(json!({ "type": "progress", "stage": "speech_synth", "msg": t!("google-direct-sending", n = total as i64, threads = threads as i64) }));
    let (tell, told) = std::sync::mpsc::channel::<usize>();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let (next, done, failed, cost, ctl, tell, refused, request, on_take) = (&next, &done, &failed, &cost, ctl.clone(), tell.clone(), &refused, request, on_take);
            let bind = SpeechPaths::dispatch_worker();
            scope.spawn(move || {
                let _entered = ctl.map(crate::jobs::enter);
                let _binding = bind();
                loop {
                    if cancelled() {
                        break;
                    }
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some((key, w)) = keys.get(i) else { break };
                    let stopped = refused.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    let got = match stopped {
                        Some(reason) => Err(reason),
                        None => SpeechPaths::check_dispatch().and_then(|()| request(w)).and_then(|r| {
                            let kept = keep_observed(project_dir, key, Some((**w).clone()), &r, TakeOrigin::Direct, on_take);
                            // A stopped order can discard a paid response, unlike a malformed reply.
                            if kept.is_err() && SpeechPaths::check_dispatch().is_ok() {
                                return kept;
                            }
                            if let Some(usd) = spend(repo_root, pid, s, &r["usageMetadata"], false) {
                                let mut sum = cost.lock().unwrap_or_else(|p| p.into_inner());
                                *sum = Some(sum.unwrap_or(0.0) + usd);
                            }
                            kept
                        }),
                    };
                    if let Err(e) = got {
                        if SpeechPaths::check_dispatch().is_err() {
                            break;
                        }
                        if account_refused(&e) {
                            refused.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(|| e.clone());
                        }
                        failed.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone(), e);
                    }
                    let _ = tell.send(done.fetch_add(1, Ordering::SeqCst) + 1);
                }
            });
        }
        drop(tell);
        for k in told {
            progress(json!({ "type": "progress", "stage": "speech_synth", "msg": t!("google-direct-progress", done = k as i64, total = total as i64), "pct": (k * 100 / total) as i64 }));
        }
    });
    if cancelled() {
        return Err(crate::jobs::CANCELLED.to_string());
    }
    SpeechPaths::check_dispatch()?;
    Ok((failed.into_inner().unwrap_or_default(), cost.into_inner().unwrap_or_default(), None))
}

trait BatchApi {
    fn upload_requests(&self, requests: &Value) -> Result<String, String>;
    fn batch_create(&self, model: &str, display: &str, file: &str) -> Result<crate::integrations::google_tts::Created, String>;
    fn batch_find(&self, display: &str) -> Result<Vec<String>, String>;
    fn batch_get(&self, name: &str) -> Result<Value, String>;
}

impl BatchApi for crate::integrations::google_tts::Client {
    fn upload_requests(&self, requests: &Value) -> Result<String, String> {
        crate::integrations::google_tts::Client::upload_requests(self, requests)
    }

    fn batch_create(&self, model: &str, display: &str, file: &str) -> Result<crate::integrations::google_tts::Created, String> {
        crate::integrations::google_tts::Client::batch_create(self, model, display, file)
    }

    fn batch_find(&self, display: &str) -> Result<Vec<String>, String> {
        crate::integrations::google_tts::Client::batch_find(self, display)
    }

    fn batch_get(&self, name: &str) -> Result<Value, String> {
        crate::integrations::google_tts::Client::batch_get(self, name)
    }
}

/// Пачка: журнал до отправки, поиск по имени после потерянного ответа, ожидание с повторами чтения, результаты в кэш.
#[allow(clippy::too_many_arguments)]
fn batch_run(c: &crate::integrations::google_tts::Client, repo_root: &Path, models_root: &Path, project_dir: &Path, pid: &str, s: &Setup, keys: &[(String, &Want)], progress: &dyn Fn(Value)) -> Result<(HashMap<String, String>, Option<f64>, Option<String>), String> {
    let known: HashMap<String, Want> = keys.iter().map(|(key, want)| (key.clone(), (**want).clone())).collect();
    let on_take = |_: ObservedTake| {};
    batch_run_with(c, repo_root, models_root, project_dir, pid, s, keys, progress, &known, &on_take)
}

#[allow(clippy::too_many_arguments)]
fn batch_run_with(
    c: &dyn BatchApi,
    repo_root: &Path,
    models_root: &Path,
    project_dir: &Path,
    pid: &str,
    s: &Setup,
    keys: &[(String, &Want)],
    progress: &dyn Fn(Value),
    known: &HashMap<String, Want>,
    on_take: &(dyn Fn(ObservedTake) + Send + Sync),
) -> Result<(HashMap<String, String>, Option<f64>, Option<String>), String> {
    let path = journal_path(project_dir);
    std::fs::create_dir_all(cloud_dir(project_dir)).map_err(|e| e.to_string())?;
    let (restored, mut journal): (bool, Value) = match std::fs::read(&path) {
        Ok(b) => (true, serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", path.display()))?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
            false,
            json!({
                "state": "new",
                "model": s.model,
                "voice": s.voice,
                "display_name": format!("speech-studio-{pid}-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                "keys": keys.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(),
                "texts": keys.iter().map(|(_, w)| w.text.clone()).collect::<Vec<_>>(),
                "created_at": chrono::Utc::now().to_rfc3339(),
            }),
        ),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let origin = if restored { TakeOrigin::RestoredBatch } else { TakeOrigin::NewBatch };
    let display = journal["display_name"].as_str().unwrap_or_default().to_string();
    if journal["name"].is_null() && journal.get("submitted").is_some() {
        // отправка ушла, а ответ потерялся: пачка ищется в Google по своему имени
        match retried("list", progress, || c.batch_find(&display))?.as_slice() {
            [one] => {
                journal["name"] = one.clone().into();
                save(&path, &journal)?;
            }
            [] if journal["submitted_at"].as_i64().is_some_and(|t| chrono::Utc::now().timestamp() - t >= UNLISTED_AFTER_SECS) => {
                journal.as_object_mut().map(|o| o.remove("submitted"));
                save(&path, &journal)?;
            }
            [] => return Err(t!("google-batch-unknown", name = display.clone(), journal = path.display().to_string())),
            many => return Err(t!("google-batch-many", name = display.clone(), n = many.len() as i64, journal = path.display().to_string())),
        }
    }
    if journal["name"].is_null() {
        // ключи задачи берутся из журнала: пачка та же, что начали отправлять
        let wanted: Vec<String> = journal["keys"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        let rows: Vec<Value> = keys
            .iter()
            .filter(|(k, _)| wanted.contains(k))
            .map(|(k, w)| -> Result<Value, String> { Ok(json!({ "metadata": { "key": k }, "request": crate::integrations::google_tts::request(&w.text, &s.voice, &w.style)? })) })
            .collect::<Result<_, _>>()?;
        if rows.is_empty() {
            let _ = std::fs::remove_file(&path);
            return Ok((HashMap::new(), None, None));
        }
        crate::app::spending::check_limit(repo_root, models_root, None)?;
        if journal["input_file"].is_null() {
            progress(json!({ "type": "progress", "stage": "speech_synth", "msg": t!("google-batch-sending", n = rows.len() as i64) }));
            SpeechPaths::check_dispatch()?;
            journal["input_file"] = c.upload_requests(&Value::Array(rows))?.into();
            save(&path, &journal)?;
        }
        if cancelled() {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        journal["submitted"] = true.into();
        journal["submitted_at"] = chrono::Utc::now().timestamp().into();
        save(&path, &journal)?;
        if let Err(error) = SpeechPaths::check_dispatch() {
            // No request left this process. Do not make the next job search for a lost batch.
            std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            return Err(error);
        }
        match c.batch_create(&s.model, &display, journal["input_file"].as_str().unwrap_or_default())? {
            crate::integrations::google_tts::Created::Name(name) => {
                journal["name"] = name.into();
                journal["state"] = "BATCH_STATE_PENDING".into();
                save(&path, &journal)?;
            }
            crate::integrations::google_tts::Created::Rejected(code, e) => {
                journal.as_object_mut().map(|o| o.remove("submitted"));
                if code != 429 {
                    // входной файл живёт в Google 48 ч: после отказа он заливается заново
                    journal.as_object_mut().map(|o| o.remove("input_file"));
                }
                journal["rejected"] = e.clone().into();
                save(&path, &journal)?;
                return Err(if code == 429 { t!("google-batch-queue-full", error = explain(&e)) } else { t!("google-batch-rejected", error = explain(&e)) });
            }
        }
    }
    let name = journal["name"].as_str().ok_or("the batch journal has no name")?.to_string();
    let op = loop {
        if cancelled() {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        let op = retried("status", progress, || c.batch_get(&name))?;
        let stats = op.pointer("/metadata/batchStats").cloned().unwrap_or(Value::Null);
        journal["state"] = op.pointer("/metadata/state").cloned().unwrap_or(Value::Null);
        journal["stats"] = stats.clone();
        journal["google_create_time"] = op.pointer("/metadata/createTime").cloned().unwrap_or(Value::Null);
        journal["google_end_time"] = op.pointer("/metadata/endTime").cloned().unwrap_or(Value::Null);
        save(&path, &journal)?;
        if op["done"] == true {
            break op;
        }
        let count = |k: &str| stats.get(k).and_then(|v| v.as_str().and_then(|t| t.parse::<i64>().ok()).or_else(|| v.as_i64())).unwrap_or(0);
        progress(json!({ "type": "progress", "stage": "speech_synth", "msg": t!("google-batch-waiting", state = journal["state"].as_str().unwrap_or("BATCH_STATE_PENDING").to_string(), done = count("successfulRequestCount") + count("failedRequestCount"), total = count("requestCount")) }));
        pause(BATCH_POLL_SECS)?;
    };
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
    std::fs::create_dir_all(history_dir(project_dir)).map_err(|e| e.to_string())?;
    let rows = op.pointer("/response/inlinedResponses/inlinedResponses").and_then(Value::as_array).cloned();
    let Some(rows) = rows else {
        // истекла (48 ч в очереди), отменена или упала без результатов: журнал уходит в историю, следующая задача
        // отправит те же фразы новой пачкой
        let state = journal["state"].as_str().unwrap_or("unknown").to_lowercase();
        journal["error"] = op.get("error").cloned().unwrap_or(Value::Null);
        save(&history_dir(project_dir).join(format!("{stamp}-{state}.json")), &journal)?;
        let _ = std::fs::remove_file(&path);
        return Err(t!("google-batch-dead", name = name.clone(), state = state, error = op.get("error").map(Value::to_string).unwrap_or_default()));
    };
    let wanted: Vec<String> = journal["keys"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let mut failed: HashMap<String, String> = HashMap::new();
    let mut cost: Option<f64> = None;
    let mut seen: Vec<String> = Vec::new();
    let mut usage = Vec::new();
    for row in &rows {
        let Some(key) = row.pointer("/metadata/key").and_then(Value::as_str) else { continue };
        seen.push(key.to_string());
        let response = row.get("response").cloned().unwrap_or(Value::Null);
        let want = if wanted.iter().any(|wanted_key| wanted_key.as_str() == key) {
            known.get(key).cloned()
        } else {
            None
        };
        match keep_observed(project_dir, key, want, &response, origin, on_take) {
            Ok(()) => usage.push(response["usageMetadata"].clone()),
            Err(e) => {
                SpeechPaths::check_dispatch()?;
                failed.insert(key.to_string(), row.get("error").filter(|e| !e.is_null()).map(Value::to_string).unwrap_or(e));
            }
        }
    }
    // A stopped download resumes from the same journal; account for the rows only once.
    for metadata in usage {
        if let Some(usd) = spend(repo_root, pid, s, &metadata, true) {
            cost = Some(cost.unwrap_or(0.0) + usd);
        }
    }
    for key in wanted.iter().filter(|k| !seen.contains(k)) {
        failed.insert(key.clone(), t!("google-batch-no-row"));
    }
    journal["state"] = "downloaded".into();
    journal["ok"] = (seen.len() - failed.len().min(seen.len())).into();
    journal["failed"] = failed.len().into();
    journal["cost_estimate_usd"] = json!(cost);
    save(&history_dir(project_dir).join(format!("{stamp}-done.json")), &journal)?;
    let _ = std::fs::remove_file(&path);
    Ok((failed, cost, Some(name)))
}

/// Отчёт проекта: идущая пачка, последние задачи Gemini и история пачек.
pub fn report(project_dir: &Path) -> Value {
    let read = |p: &Path| std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let mut batches: Vec<Value> = std::fs::read_dir(history_dir(project_dir)).map(|rd| rd.flatten().filter_map(|e| read(&e.path())).collect()).unwrap_or_default();
    batches.sort_by(|a, b| b["created_at"].as_str().cmp(&a["created_at"].as_str()));
    json!({ "pending": read(&journal_path(project_dir)), "last": read(&report_path(project_dir)), "batches": batches })
}

#[cfg(test)]
mod boundary_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use crate::app::spending;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    fn setup_with(mode: Mode) -> Setup {
        Setup { model: "m".into(), voice: "Kore".into(), mode }
    }

    fn origin_setup(voice: &str, mode: Mode) -> Setup {
        Setup {
            model: "gemini-3.8-flash-lite-tts".into(),
            voice: voice.into(),
            mode,
        }
    }

    fn origin_audio(value: i16) -> Value {
        let bytes: Vec<u8> = std::iter::repeat_n(value, 120)
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        json!({
            "candidates":[{"finishReason":"STOP","content":{"parts":[{"inlineData":{
                "mimeType":"audio/L16;codec=pcm;rate=24000",
                "data":base64::engine::general_purpose::STANDARD.encode(bytes)
            }}]}}],
            "usageMetadata":{"promptTokenCount":8,"candidatesTokenCount":85,
                "candidatesTokensDetails":[{"modality":"AUDIO","tokenCount":85}]}
        })
    }

    fn origin_batch(name: &str, rows: Vec<Value>) -> Value {
        json!({
            "name": name,
            "done": true,
            "metadata": {"state": "BATCH_STATE_SUCCEEDED"},
            "response": {"inlinedResponses": {"inlinedResponses": rows}}
        })
    }

    fn origin_row(key: &str, response: Value) -> Value {
        json!({"metadata": {"key": key}, "response": response})
    }

    #[derive(Clone, Copy)]
    enum FakeCreate {
        Name(&'static str),
        Rejected(u16, &'static str),
        Error(&'static str),
    }

    struct FakeBatch {
        uploads: AtomicUsize,
        creates: AtomicUsize,
        finds: AtomicUsize,
        gets: AtomicUsize,
        expected_name: &'static str,
        found: Vec<String>,
        op: Value,
        create: FakeCreate,
    }

    impl FakeBatch {
        fn new(expected_name: &'static str, op: Value, create: FakeCreate) -> Self {
            Self {
                uploads: AtomicUsize::new(0),
                creates: AtomicUsize::new(0),
                finds: AtomicUsize::new(0),
                gets: AtomicUsize::new(0),
                expected_name,
                found: Vec::new(),
                op,
                create,
            }
        }

        fn counts(&self) -> (usize, usize, usize, usize) {
            (
                self.uploads.load(Ordering::SeqCst),
                self.creates.load(Ordering::SeqCst),
                self.finds.load(Ordering::SeqCst),
                self.gets.load(Ordering::SeqCst),
            )
        }
    }

    impl BatchApi for FakeBatch {
        fn upload_requests(&self, _requests: &Value) -> Result<String, String> {
            self.uploads.fetch_add(1, Ordering::SeqCst);
            Ok("files/uploaded".into())
        }

        fn batch_create(&self, _model: &str, _display: &str, _file: &str) -> Result<crate::integrations::google_tts::Created, String> {
            self.creates.fetch_add(1, Ordering::SeqCst);
            match self.create {
                FakeCreate::Name(name) => Ok(crate::integrations::google_tts::Created::Name(name.into())),
                FakeCreate::Rejected(code, message) => Ok(crate::integrations::google_tts::Created::Rejected(code, message.into())),
                FakeCreate::Error(message) => Err(message.into()),
            }
        }

        fn batch_find(&self, _display: &str) -> Result<Vec<String>, String> {
            self.finds.fetch_add(1, Ordering::SeqCst);
            Ok(self.found.clone())
        }

        fn batch_get(&self, name: &str) -> Result<Value, String> {
            self.gets.fetch_add(1, Ordering::SeqCst);
            assert_eq!(name, self.expected_name);
            Ok(self.op.clone())
        }
    }

    #[test]
    fn setup_needs_a_model_and_a_voice_and_prefers_the_project_model() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(setup(root.path(), "", "Kore").unwrap().model, crate::integrations::google_tts::DEFAULT_MODEL);
        let default_voice = crate::integrations::cloud_voices::default_voice("gemini-3.8-flash-lite-tts").unwrap();
        assert_eq!(setup(root.path(), "gemini-3.8-flash-lite-tts", " ").unwrap().voice, default_voice);
        let s = setup(root.path(), "gemini-3.8-flash-lite-tts", " Kore ").unwrap();
        assert_eq!((s.model.as_str(), s.voice.as_str(), s.mode), ("gemini-3.8-flash-lite-tts", "Kore", Mode::Standard));
    }

    #[test]
    fn cache_key_changes_with_voice_text_style_and_take() {
        let s = setup_with(Mode::Standard);
        let a = key_of(&s, "Привет", "", 1);
        assert_eq!(a, key_of(&s, "Привет", "", 1));
        assert_ne!(a, key_of(&Setup { voice: "Puck".into(), ..setup_with(Mode::Standard) }, "Привет", "", 1));
        assert_ne!(a, key_of(&s, "Привет!", "", 1));
        assert_ne!(a, key_of(&s, "Привет", "шёпотом", 1));
        assert_ne!(a, key_of(&s, "Привет", "", 2), "a new take is a new request");
    }

    #[test]
    fn money_and_access_refusals_stop_the_job_and_are_not_retried() {
        assert!(account_refused("Google 402 Payment Required: prepayment credits are depleted"));
        assert!(account_refused("Google 429 Too Many Requests: monthly spending cap reached"));
        assert!(account_refused("Google 403 Forbidden: permission denied"));
        assert!(!account_refused("Google 429 Too Many Requests: rate limit"));
        assert!(!account_refused("Google TTS unfinished: \"PROHIBITED_CONTENT\""));
        assert!(explain("Google 402 Payment Required: {\"error\":{\"message\":\"Your prepayment credits are depleted\"}}").ends_with("(Google 402)"));
        assert!(!explain("Google 402 Payment Required: {\"error\":{\"message\":\"Your prepayment credits are depleted\"}}").contains("depleted"));
        assert_ne!(explain("Google 429 Too Many Requests: monthly spending cap reached"), explain("Google 429 Too Many Requests: rate limit"));
        assert!(!explain("Google TTS unfinished: \"PROHIBITED_CONTENT\"").contains("PROHIBITED"));
        assert_eq!(explain("Google: connection reset"), "Google: connection reset");
    }

    #[test]
    fn pcm_from_google_reads_as_samples() {
        let bytes: Vec<u8> = [0i16, 16384, -32768].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(samples_of("audio/L16;codec=pcm;rate=24000", &bytes).unwrap(), vec![0.0, 0.5, -1.0]);
    }

    #[test]
    fn a_phrase_the_job_did_not_get_fails_with_its_reason_and_costs_nothing() {
        let _language = crate::i18n::test_language("en");
        let dir = tempfile::tempdir().unwrap();
        let s = setup_with(Mode::Batch);
        let key = key_of(&s, "Привет", "", 1);
        std::fs::create_dir_all(cloud_dir(dir.path())).unwrap();
        save(&failed_path(dir.path()), &json!({ key.clone(): "PROHIBITED_CONTENT" })).unwrap();
        let root = tempfile::tempdir().unwrap();
        let error = phrase(root.path(), root.path(), dir.path(), "p", &s, "Привет", "", 1).unwrap_err();
        assert!(error.contains(&explain("PROHIBITED_CONTENT")) && !error.contains("PROHIBITED_CONTENT"), "{error}");
    }

    #[test]
    fn the_report_lists_the_pending_batch_the_last_job_and_the_history() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(history_dir(dir.path())).unwrap();
        save(&journal_path(dir.path()), &json!({ "name": "batches/a", "state": "BATCH_STATE_RUNNING" })).unwrap();
        save(&report_path(dir.path()), &json!({ "mode": "batch", "ok": 3 })).unwrap();
        save(&history_dir(dir.path()).join("1-done.json"), &json!({ "created_at": "2026-10-15", "state": "downloaded" })).unwrap();
        let r = report(dir.path());
        assert_eq!(r["pending"]["name"], "batches/a");
        assert_eq!(r["last"]["ok"], 3);
        assert_eq!(r["batches"][0]["state"], "downloaded");
    }

    #[test]
    fn cloud_origin_direct_passes_kept_samples_and_original_wants() {
        let root = tempfile::tempdir().unwrap();
        let s = origin_setup("Kore", Mode::Standard);
        let wants = vec![
            Want { text: "one".into(), style: "calm".into(), n: 1 },
            Want { text: "two".into(), style: "loud".into(), n: 2 },
        ];
        let keys: Vec<_> = wants.iter().map(|w| (key_of(&s, &w.text, &w.style, w.n), w)).collect();
        let requests = AtomicUsize::new(0);
        let seen = Mutex::new(Vec::new());
        let request = |w: &Want| -> Result<Value, String> {
            requests.fetch_add(1, Ordering::SeqCst);
            match w.text.as_str() {
                "one" => Ok(origin_audio(8192)),
                "two" => Ok(origin_audio(-8192)),
                other => Err(format!("unexpected request: {other}")),
            }
        };
        let on_take = |take: ObservedTake| seen.lock().unwrap().push(take);
        let (failed, cost, batch) = direct_run_requests(
            root.path(),
            root.path(),
            root.path(),
            "p",
            &s,
            &keys,
            &|_| {},
            &request,
            &on_take,
        )
        .unwrap();
        assert!(failed.is_empty());
        assert!(cost.is_some());
        assert!(batch.is_none());
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        for want in &wants {
            let key = key_of(&s, &want.text, &want.style, want.n);
            let take = seen.iter().find(|take| take.key == key).unwrap();
            assert_eq!(take.origin, TakeOrigin::Direct);
            assert_eq!(take.want.as_ref(), Some(want));
            let expected: f32 = if want.text == "one" { 0.25 } else { -0.25 };
            assert_eq!(take.samples, vec![expected; 120]);
            assert_eq!(
                crate::audio::wavio::read_mono_f32(&cache(root.path(), &key)).unwrap().0,
                take.samples
            );
        }
    }

    #[test]
    fn cloud_origin_direct_errors_do_not_emit_takes() {
        for bad_response in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let s = origin_setup("Kore", Mode::Standard);
            let want = Want { text: "one".into(), style: "calm".into(), n: 1 };
            let key = key_of(&s, &want.text, &want.style, want.n);
            let keys = vec![(key.clone(), &want)];
            let requests = AtomicUsize::new(0);
            let seen = Mutex::new(Vec::new());
            let request = |_: &Want| -> Result<Value, String> {
                requests.fetch_add(1, Ordering::SeqCst);
                if bad_response {
                    Ok(json!({}))
                } else {
                    Err("Google 500 upstream".into())
                }
            };
            let on_take = |take: ObservedTake| seen.lock().unwrap().push(take);
            let (failed, cost, batch) = direct_run_requests(
                root.path(),
                root.path(),
                root.path(),
                "p",
                &s,
                &keys,
                &|_| {},
                &request,
                &on_take,
            )
            .unwrap();
            assert_eq!(failed.len(), 1);
            assert!(failed.contains_key(&key));
            assert!(cost.is_none());
            assert!(batch.is_none());
            assert_eq!(requests.load(Ordering::SeqCst), 1);
            assert!(seen.lock().unwrap().is_empty());
            assert!(!cache(root.path(), &key).exists());
            assert!(spending::spent(root.path()).is_empty());
        }
    }

    #[test]
    fn cloud_origin_new_batch_passes_kept_samples_and_want() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let s = origin_setup("Kore", Mode::Batch);
        let want = Want { text: "one".into(), style: "calm".into(), n: 1 };
        let key = key_of(&s, &want.text, &want.style, want.n);
        let keys = vec![(key.clone(), &want)];
        let known = wants_by_key(&s, std::slice::from_ref(&want));
        let op = origin_batch("batches/new", vec![origin_row(&key, origin_audio(8192))]);
        let api = FakeBatch::new("batches/new", op, FakeCreate::Name("batches/new"));
        let seen = Mutex::new(Vec::new());
        let on_take = |take: ObservedTake| seen.lock().unwrap().push(take);
        let (failed, cost, batch) = batch_run_with(
            &api,
            root.path(),
            root.path(),
            &project,
            "p",
            &s,
            &keys,
            &|_| {},
            &known,
            &on_take,
        )
        .unwrap();
        assert!(failed.is_empty());
        assert!(cost.is_some());
        assert_eq!(batch.as_deref(), Some("batches/new"));
        assert_eq!(api.counts(), (1, 1, 0, 1));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].key, key);
        assert_eq!(seen[0].want.as_ref(), Some(&want));
        assert_eq!(seen[0].origin, TakeOrigin::NewBatch);
        assert_eq!(seen[0].samples, vec![0.25; 120]);
        assert_eq!(
            crate::audio::wavio::read_mono_f32(&cache(&project, &key)).unwrap().0,
            seen[0].samples
        );
        assert!(!journal_path(&project).exists());
        assert_eq!(spending::spent(root.path()).len(), 1);
    }

    #[test]
    fn cloud_origin_restored_journal_does_not_submit_or_borrow_current_want() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let old_setup = origin_setup("Kore", Mode::Batch);
        let now_setup = origin_setup("Puck", Mode::Batch);
        let old_want = Want { text: "one".into(), style: "calm".into(), n: 1 };
        let now_want = old_want.clone();
        let old_key = key_of(&old_setup, &old_want.text, &old_want.style, old_want.n);
        let now_key = key_of(&now_setup, &now_want.text, &now_want.style, now_want.n);
        assert_ne!(old_key, now_key);
        std::fs::create_dir_all(cloud_dir(&project)).unwrap();
        save(
            &journal_path(&project),
            &json!({
                "state": "new",
                "model": old_setup.model.clone(),
                "voice": old_setup.voice.clone(),
                "display_name": "recover-me",
                "keys": [old_key.clone()],
                "texts": [old_want.text.clone()],
                "created_at": "2026-10-21",
                "name": "batches/paid"
            }),
        )
        .unwrap();
        let op = origin_batch(
            "batches/paid",
            vec![origin_row(&old_key, origin_audio(8192))],
        );
        let api = FakeBatch::new("batches/paid", op, FakeCreate::Error("must not submit"));
        let known = wants_by_key(&now_setup, std::slice::from_ref(&now_want));
        let keys = vec![(now_key, &now_want)];
        let seen = Mutex::new(Vec::new());
        let on_take = |take: ObservedTake| seen.lock().unwrap().push(take);
        let (failed, _, batch) = batch_run_with(
            &api,
            root.path(),
            root.path(),
            &project,
            "p",
            &now_setup,
            &keys,
            &|_| {},
            &known,
            &on_take,
        )
        .unwrap();
        assert!(failed.is_empty());
        assert_eq!(batch.as_deref(), Some("batches/paid"));
        assert_eq!(api.counts(), (0, 0, 0, 1));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].key, old_key);
        assert_eq!(seen[0].want, None);
        assert_eq!(seen[0].origin, TakeOrigin::RestoredBatch);
        assert_eq!(seen[0].samples, vec![0.25; 120]);
        assert!(cache(&project, &old_key).is_file());
    }

    #[test]
    fn cloud_origin_restored_lost_answer_is_found_without_submit() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let s = origin_setup("Kore", Mode::Batch);
        let want = Want { text: "one".into(), style: "calm".into(), n: 1 };
        let key = key_of(&s, &want.text, &want.style, want.n);
        std::fs::create_dir_all(cloud_dir(&project)).unwrap();
        save(
            &journal_path(&project),
            &json!({
                "state": "new",
                "model": s.model.clone(),
                "voice": s.voice.clone(),
                "display_name": "recover-me",
                "keys": [key.clone()],
                "texts": [want.text.clone()],
                "created_at": "2026-10-21",
                "input_file": "files/uploaded",
                "submitted": true,
                "submitted_at": chrono::Utc::now().timestamp()
            }),
        )
        .unwrap();
        let op = origin_batch("batches/paid", vec![origin_row(&key, origin_audio(-8192))]);
        let mut api = FakeBatch::new("batches/paid", op, FakeCreate::Error("must not submit"));
        api.found = vec!["batches/paid".into()];
        let known = wants_by_key(&s, std::slice::from_ref(&want));
        let keys = vec![(key.clone(), &want)];
        let seen = Mutex::new(Vec::new());
        let on_take = |take: ObservedTake| seen.lock().unwrap().push(take);
        let (failed, _, batch) = batch_run_with(
            &api,
            root.path(),
            root.path(),
            &project,
            "p",
            &s,
            &keys,
            &|_| {},
            &known,
            &on_take,
        )
        .unwrap();
        assert!(failed.is_empty());
        assert_eq!(batch.as_deref(), Some("batches/paid"));
        assert_eq!(api.counts(), (0, 0, 1, 1));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].key, key);
        assert_eq!(seen[0].want.as_ref(), Some(&want));
        assert_eq!(seen[0].origin, TakeOrigin::RestoredBatch);
        assert_eq!(seen[0].samples, vec![-0.25; 120]);
        assert!(!journal_path(&project).exists());
    }

    #[test]
    fn cloud_origin_batch_only_attributes_known_successful_rows() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let s = origin_setup("Kore", Mode::Batch);
        let wants = vec![
            Want { text: "one".into(), style: "calm".into(), n: 1 },
            Want { text: "two".into(), style: "calm".into(), n: 2 },
            Want { text: "three".into(), style: "calm".into(), n: 3 },
        ];
        let keys: Vec<_> = wants.iter().map(|w| (key_of(&s, &w.text, &w.style, w.n), w)).collect();
        let unsent = Want { text: "old".into(), style: "unknown".into(), n: 9 };
        let unknown_key = key_of(&s, &unsent.text, &unsent.style, unsent.n);
        let mut known = wants_by_key(&s, &wants);
        known.insert(unknown_key.clone(), unsent);
        assert!(known.contains_key(&unknown_key));
        let rows = vec![
            origin_row(&keys[0].0, origin_audio(8192)),
            json!({"metadata": {"key": keys[1].0.clone()}, "error": {"message": "blocked"}}),
            origin_row(&unknown_key, origin_audio(-8192)),
        ];
        let op = origin_batch("batches/new", rows);
        let api = FakeBatch::new("batches/new", op, FakeCreate::Name("batches/new"));
        let seen = Mutex::new(Vec::new());
        let on_take = |take: ObservedTake| seen.lock().unwrap().push(take);
        let (failed, _, batch) = batch_run_with(
            &api,
            root.path(),
            root.path(),
            &project,
            "p",
            &s,
            &keys,
            &|_| {},
            &known,
            &on_take,
        )
        .unwrap();
        assert_eq!(batch.as_deref(), Some("batches/new"));
        assert_eq!(api.counts(), (1, 1, 0, 1));
        assert_eq!(failed.len(), 2);
        assert!(failed.contains_key(&keys[1].0));
        assert!(failed.contains_key(&keys[2].0));
        assert!(!failed.contains_key(&keys[0].0));
        assert!(!failed.contains_key(&unknown_key));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let known_take = seen.iter().find(|take| take.key == keys[0].0).unwrap();
        assert_eq!(known_take.want.as_ref(), Some(&wants[0]));
        assert_eq!(known_take.samples, vec![0.25; 120]);
        assert_eq!(known_take.origin, TakeOrigin::NewBatch);
        let unknown_take = seen.iter().find(|take| take.key == unknown_key).unwrap();
        assert_eq!(unknown_take.want, None);
        assert_eq!(unknown_take.samples, vec![-0.25; 120]);
        assert_eq!(unknown_take.origin, TakeOrigin::NewBatch);
        assert!(!cache(&project, &keys[1].0).exists());
        assert!(!cache(&project, &keys[2].0).exists());
    }

    #[test]
    fn cloud_origin_batch_refusals_and_lost_answers_emit_no_takes() {
        for reply in [
            FakeCreate::Rejected(400, "refused"),
            FakeCreate::Error("answer lost"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let project = root.path().join("project");
            let s = origin_setup("Kore", Mode::Batch);
            let want = Want { text: "one".into(), style: "calm".into(), n: 1 };
            let key = key_of(&s, &want.text, &want.style, want.n);
            let keys = vec![(key, &want)];
            let known = wants_by_key(&s, std::slice::from_ref(&want));
            let api = FakeBatch::new("batches/unused", Value::Null, reply);
            let seen = Mutex::new(Vec::new());
            let on_take = |take: ObservedTake| seen.lock().unwrap().push(take);
            let error = batch_run_with(
                &api,
                root.path(),
                root.path(),
                &project,
                "p",
                &s,
                &keys,
                &|_| {},
                &known,
                &on_take,
            )
            .unwrap_err();
            assert!(!error.is_empty());
            assert_eq!(api.counts(), (1, 1, 0, 0));
            assert!(seen.lock().unwrap().is_empty());
            assert!(spending::spent(root.path()).is_empty());
        }
    }

    #[test]
    fn cloud_origin_cached_audio_is_not_a_purchase() {
        let root = tempfile::tempdir().unwrap();
        let s = origin_setup("Kore", Mode::Standard);
        let want = Want { text: "one".into(), style: "calm".into(), n: 1 };
        let key = key_of(&s, &want.text, &want.style, want.n);
        let path = cache(root.path(), &key);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::audio::wavio::write_mono_f32(&path, &[0.25, -0.25], SR).unwrap();
        let seen = Mutex::new(Vec::new());
        let on_take = |take: ObservedTake| seen.lock().unwrap().push(take);
        let report = prefetch_observed(
            root.path(),
            root.path(),
            root.path(),
            "p",
            &s,
            std::slice::from_ref(&want),
            &|_| {},
            &on_take,
        )
        .unwrap();
        assert_eq!(report, json!({"phrases": 1, "cached": 1}));
        assert!(seen.lock().unwrap().is_empty());
        assert!(spending::spent(root.path()).is_empty());
    }
}

fn save(path: &Path, value: &Value) -> Result<(), String> {
    dub_core::atomic::write(
        path,
        serde_json::to_vec_pretty(value)
            .map_err(|e| e.to_string())?
            .as_slice(),
    )
    .map_err(|e| e.to_string())
}
