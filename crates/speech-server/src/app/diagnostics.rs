//! Diagnostics (Higgs-Ultimate, rusvoice doctor): the version, the system, the graphics card against CUDA 13, ffmpeg,
//! every component and whether it is on disk, what the engines' DLLs are missing, and the server's latest log lines -
//! as text to copy, and as a bug-report pack (`<root>/reports/*.zip`: the diagnostics, the activity journal and the log).
//! Keys never get in: they are not in the report, and anything in the log that looks like one is masked.

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::Context;
use tracing_subscriber::Layer;

use crate::AppState;

/// How many of the server's latest log lines are kept for the report.
const LOG_LINES: usize = 400;

static LOG: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// A tracing layer keeping the latest log lines (info and above) for the report.
pub struct RecentLog;

struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}{}", self.0);
        } else {
            self.0.push_str(&format!(" {}={value:?}", field.name()));
        }
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0 = format!("{value}{}", self.0);
        } else {
            self.0.push_str(&format!(" {}={value}", field.name()));
        }
    }
}

impl<S: tracing::Subscriber> Layer<S> for RecentLog {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        let meta = event.metadata();
        if *meta.level() > tracing::Level::INFO {
            return;
        }
        let mut message = Message(String::new());
        event.record(&mut message);
        let line = masked(&format!("{} {:>5} {}: {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), meta.level(), meta.target(), message.0));
        to_file(&line);
        let mut lines = LOG.lock().unwrap_or_else(|p| p.into_inner());
        lines.push_back(line);
        while lines.len() > LOG_LINES {
            lines.pop_front();
        }
    }
}

/// The process's logging: the console (info and above, RUST_LOG overrides) and the latest lines kept for the report.
/// The service binary and the desktop app call it once at start.
pub fn init_logging() {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let started = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,ort=warn".into()))
        .with(tracing_subscriber::fmt::layer())
        .with(RecentLog)
        .try_init();
    if let Err(e) = started {
        eprintln!("[ERROR] logging was set up before: {e}");
    }
}

/// The log on disk, `<root>/logs/speech-studio.log`: a crash leaves no other trace, so every line goes straight to the
/// file (no buffer of ours to lose). Past `LOG_FILE_MAX` the file becomes `speech-studio.old.log`, replacing the older.
pub const LOG_FILE: &str = "speech-studio.log";
pub const LOG_FILE_OLD: &str = "speech-studio.old.log";
const LOG_FILE_MAX: u64 = 8 * 1024 * 1024;

struct LogSink {
    file: std::fs::File,
    written: u64,
}

static SINK: Mutex<Option<LogSink>> = Mutex::new(None);
static LOG_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Starts writing the log to `<root>/logs` and records crashes there: a panic of any thread and, on Windows, an
/// exception nobody handles (an engine DLL running an instruction this processor lacks, a bad access) with its code
/// and the module it came from. The service binary and the desktop app call it once the data folder is known.
pub fn log_to_file(root: &Path) {
    let dir = root.join("logs");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::error!("[ERROR] {}: the log folder was not created, the log stays in memory only: {e}", dir.display());
        return;
    }
    if LOG_DIR.set(dir.clone()).is_err() {
        return;
    }
    match open_sink(&dir, true) {
        Ok(sink) => *SINK.lock().unwrap_or_else(|p| p.into_inner()) = Some(sink),
        Err(e) => {
            tracing::error!("[ERROR] {}: the log file was not opened, the log stays in memory only: {e}", dir.join(LOG_FILE).display());
            return;
        }
    }
    to_file(&startup_line());
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        append_apart(&format!("{} [PANIC] thread {}: {info}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), thread.name().unwrap_or("?")));
        earlier(info);
    }));
    #[cfg(windows)]
    crash::watch();
}

fn startup_line() -> String {
    format!("==== Speech Studio {} started {} (pid {})", super::service::app_version(), chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), std::process::id())
}

/// The log file, the one of the last start moved aside when it has grown past `LOG_FILE_MAX` (`rotate_big`).
fn open_sink(dir: &Path, rotate_big: bool) -> std::io::Result<LogSink> {
    let path = dir.join(LOG_FILE);
    if rotate_big && std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_FILE_MAX) {
        std::fs::rename(&path, dir.join(LOG_FILE_OLD))?;
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
    let written = file.metadata().map(|m| m.len()).unwrap_or(0);
    Ok(LogSink { file, written })
}

/// One line to the log file through a handle of its own: a panicking or crashing thread may hold the log's lock.
fn append_apart(line: &str) {
    let Some(dir) = LOG_DIR.get() else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(LOG_FILE)) {
        let _ = writeln!(f, "{line}");
    }
}

/// One line to the log file, when there is one; past `LOG_FILE_MAX` the file is moved aside and a new one begins.
fn to_file(line: &str) {
    let Some(dir) = LOG_DIR.get() else { return };
    let mut sink = SINK.lock().unwrap_or_else(|p| p.into_inner());
    let Some(s) = sink.as_mut() else { return };
    if s.written > LOG_FILE_MAX {
        *sink = None;
        match open_sink(dir, true) {
            Ok(fresh) => *sink = Some(fresh),
            Err(e) => {
                eprintln!("[ERROR] {}: the log file was not rotated: {e}", dir.join(LOG_FILE).display());
                return;
            }
        }
    }
    let Some(s) = sink.as_mut() else { return };
    let bytes = format!("{line}\n");
    match s.file.write_all(bytes.as_bytes()) {
        Ok(()) => s.written += bytes.len() as u64,
        Err(e) => eprintln!("[ERROR] the log file did not take a line: {e}"),
    }
}

#[cfg(windows)]
mod crash {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, EXCEPTION_ILLEGAL_INSTRUCTION, EXCEPTION_STACK_OVERFLOW, HMODULE};
    use windows_sys::Win32::System::Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};

    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    pub fn watch() {
        // SAFETY: the filter is a plain function that lives as long as the process.
        unsafe { SetUnhandledExceptionFilter(Some(on_crash)) };
    }

    /// The module holding `addr` and the offset in it, as the Windows event log names a crash.
    pub(super) fn module_of(addr: usize) -> (String, usize) {
        let mut module: HMODULE = std::ptr::null_mut();
        // SAFETY: the address is only looked up; the module's refcount is left as it is.
        let found = unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, addr as *const u16, &mut module) } != 0;
        if !found {
            return ("?".to_string(), addr);
        }
        let mut name = [0u16; 520];
        // SAFETY: the buffer's length is passed with it.
        let n = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) } as usize;
        (String::from_utf16_lossy(&name[..n.min(name.len())]), addr - module as usize)
    }

    unsafe extern "system" fn on_crash(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: Windows passes the record of the exception being raised.
        let record = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) };
        let Some(record) = record else { return EXCEPTION_CONTINUE_SEARCH };
        let code = record.ExceptionCode;
        let what = match code {
            EXCEPTION_ILLEGAL_INSTRUCTION => " (an instruction this processor does not have)",
            EXCEPTION_ACCESS_VIOLATION => " (access violation)",
            EXCEPTION_STACK_OVERFLOW => " (stack overflow)",
            _ => "",
        };
        let (module, offset) = module_of(record.ExceptionAddress as usize);
        let line = format!(
            "{} [CRASH] exception 0x{:08x}{what} in {module} at offset 0x{offset:x}, thread {}",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            code as u32,
            std::thread::current().name().unwrap_or("?"),
        );
        super::append_apart(&line);
        EXCEPTION_CONTINUE_SEARCH
    }
}

/// Anything that looks like a key masked: OpenRouter, the studio's own API, Google, fal, Hugging Face, bearer headers.
fn masked(text: &str) -> String {
    static KEYS: OnceLock<regex::Regex> = OnceLock::new();
    let keys = KEYS.get_or_init(|| regex::Regex::new(r"(sk-[A-Za-z0-9_-]{8,}|AIza[0-9A-Za-z_-]{20,}|hf_[A-Za-z0-9]{20,}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}:[0-9a-f]{20,}|(?i:bearer)\s+[A-Za-z0-9._-]{12,})").expect("key pattern"));
    keys.replace_all(text, "[key]").into_owned()
}

fn recent_log() -> Vec<String> {
    LOG.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect()
}

pub(super) fn report_log() -> Option<String> {
    stage_excerpt(&recent_log())
}

fn stage_excerpt(lines: &[String]) -> Option<String> {
    // A tracing event may contain arbitrary multiline user text. Only its structured prefix is trusted.
    static EVENT: OnceLock<regex::Regex> = OnceLock::new();
    let event = EVENT.get_or_init(|| regex::Regex::new(concat!(
        r"^[0-9-]{10} [0-9:]{8}  (?:",
        r"INFO speech_server::jobs: \[([a-z_]+)\] (?:([0-9]{1,2}|100)%$)?|",
        r"WARN speech_server::jobs: \[ERROR\] job [0-9a-f]{12} \(",
        r"(Analyze|Retranslate|Remix|DubAudio|Render|ExportLang|Download|VoicesPack|Frame|Align|Separate|",
        r"DetectText|Shorten|Glossary|VoiceTranscript|VoiceClean|VoiceDesign|VoiceTransfer|Synth|Export|Write|Cast|Enrich|Music)",
        r"\) failed: )"
    )).expect("job log prefix"));
    let mut excerpt = Vec::new();
    for line in lines {
        let Some(fields) = event.captures(line) else { continue };
        if let Some(kind) = fields.get(3) {
            excerpt.push(format!("stage={} error=job_failed", kind.as_str()));
            continue;
        }
        let stage = &fields[1];
        if crate::jobs::JobKind::parse(stage).is_none() && !matches!(stage, "asr" | "tts" | "sep" | "llm" | "diar" | "vision") {
            continue;
        }
        let mut entry = format!("stage={stage}");
        if let Some(percent) = fields.get(2) {
            entry.push_str(&format!(" progress={}%", percent.as_str()));
        }
        excerpt.push(entry);
    }
    excerpt.dedup();
    (!excerpt.is_empty()).then(|| excerpt[excerpt.len().saturating_sub(40)..].join("\n"))
}

/// The diagnostics as data.
pub(super) fn component_summary(sessions: &super::component_sessions::Sessions, downloads: &super::Downloads,
    channel: crate::components::ChannelState) -> Value {
    let mut summary = sessions.diagnostics();
    summary["revision"] = json!(channel.revision);
    summary["digest"] = json!(channel.digest);
    if matches!(channel.check_status, "unavailable" | "rejected" | "conflict" | "stale") {
        summary["channelFailure"] = json!({"stage":"catalogue","reason":channel.check_status,"action":"check_catalogue"});
    }
    match downloads.snapshot() {
        Err(_) => summary["failure"] = json!({"stage":"queue","reason":"invalid_record","action":"verify_installation"}),
        Ok(snapshot) => {
            if let Some(job) = snapshot.queue.items.iter().rev().find(|job| job.error_code.is_some()) {
                let stage = match job.phase.as_str() {
                    stage @ ("verify" | "download" | "extract" | "waiting") => stage,
                    _ => "queue",
                };
                let (reason, action) = match job.error_code.as_deref() {
                    Some("disk_space") => ("disk_space", "free_space"),
                    Some("interrupted") => ("interrupted", "resume"),
                    Some(code @ ("network" | "rate_limited" | "http_status")) => (code, "retry"),
                    Some(code @ ("requirement_changed" | "generation_changed")) => (code, "check_catalogue"),
                    Some(code @ ("hash_mismatch" | "size_mismatch" | "extract" | "io")) => (code, "verify_installation"),
                    _ => ("failed", "verify_installation"),
                };
                summary["failure"] = json!({"stage":stage,"reason":reason,"action":action});
            }
        }
    }
    summary
}

fn report(st: &AppState) -> Value {
    let root = &st.repo_root;
    let gpu = crate::engines::hw::gpu_report();
    let hw = crate::engines::hw::snapshot();
    let setup = super::engine_setup::setup_status(root);
    let components: Vec<Value> = setup.components.iter().map(|c| json!({ "id": c.id, "installed": c.installed, "size": c.size, "on_disk": c.bytes_on_disk })).collect();
    #[cfg(windows)]
    // ffmpeg found on PATH counts as installed (setup's rule), so its own files are not checked
    let installed: Vec<&str> = setup.components.iter().filter(|c| c.installed && !(c.id == "ffmpeg" && crate::setup::external_ffmpeg_on_path(root) && c.bytes_on_disk == 0)).map(|c| c.id.as_str()).collect();
    #[cfg(windows)]
    let dll = match crate::setup::dll_imports::check_components(root, &|id| installed.contains(&id), &mut |_, _| {}) {
        Ok(missing) => json!(missing),
        Err(e) => json!([format!("the check failed: {e}")]),
    };
    #[cfg(not(windows))]
    let dll = json!([]);
    versioned_report(json!({
        "os": format!("{} ({})", sysinfo::System::long_os_version().or_else(|_| sysinfo::System::name()).unwrap_or_else(|_| std::env::consts::OS.to_string()), std::env::consts::ARCH),
        "gpu": gpu,
        "memory": { "vram_total": hw.total_vram, "vram_free": hw.free_vram, "ram_total": hw.total_ram, "ram_used": hw.used_ram },
        "ffmpeg_on_path": crate::setup::external_ffmpeg_on_path(root),
        "models_dir": setup.models_dir,
        "free_bytes": setup.free_bytes,
        "ready": setup.ready,
        "components": components,
        "componentUpdates": component_summary(&st.sessions, &st.downloads, crate::components::state(root)),
        "dll_missing": dll,
        "data_dir": root.to_string_lossy(),
    }))
}

fn versioned_report(mut data: Value) -> Value {
    data["version"] = json!(super::service::app_version());
    data
}

#[cfg(test)]
pub(crate) fn assert_diagnostic_version(expected: &str) {
    let report = versioned_report(json!({}));
    assert_eq!(report["version"], expected);
    assert!(text(&report, &[]).starts_with(&format!("Speech Studio {expected}\n")));
    assert!(startup_line().starts_with(&format!("==== Speech Studio {expected} started ")));
}

/// The diagnostics as text to paste into an issue.
fn text(report: &Value, log: &[String]) -> String {
    let gb = |b: &Value| b.as_u64().map(|b| format!("{:.1} GB", b as f64 / 1e9)).unwrap_or_else(|| "?".into());
    let gib = |b: &Value| b.as_u64().map(|b| format!("{:.1} GB", b as f64 / crate::engines::hw::GIB)).unwrap_or_else(|| "?".into());
    let gpu = &report["gpu"];
    let mut out = String::new();
    out.push_str(&format!("Speech Studio {}\n", report["version"].as_str().unwrap_or_default()));
    out.push_str(&format!("OS: {}\n", report["os"].as_str().unwrap_or_default()));
    out.push_str(&format!(
        "GPU: {} · driver {} · CUDA {} · CC {} · CUDA 13 build: {}\n",
        gpu["name"].as_str().unwrap_or("none"),
        gpu["driverVersion"].as_str().unwrap_or("?"),
        gpu["cudaDriver"].as_str().unwrap_or("?"),
        gpu["compute"].as_str().unwrap_or("?"),
        if gpu["cuda13Ok"] == true { "yes".to_string() } else { format!("no ({})", gpu["reason"].as_str().unwrap_or("?")) },
    ));
    out.push_str(&format!("VRAM: {} free of {} · RAM: {} used of {}\n", gib(&report["memory"]["vram_free"]), gib(&report["memory"]["vram_total"]), gib(&report["memory"]["ram_used"]), gib(&report["memory"]["ram_total"])));
    out.push_str(&format!("ffmpeg on PATH: {}\n", report["ffmpeg_on_path"]));
    out.push_str(&format!("Models: {} · free {} · ready: {}\n", report["models_dir"].as_str().unwrap_or_default(), gb(&report["free_bytes"]), report["ready"]));
    out.push_str("Components:\n");
    if let Some(summary) = report.get("componentUpdates") {
        out.push_str(&format!("  Updates: {summary}\n"));
    }
    for c in report["components"].as_array().into_iter().flatten() {
        out.push_str(&format!("  {} {}\n", if c["installed"] == true { "[OK]" } else { "[--]" }, c["id"].as_str().unwrap_or_default()));
    }
    let missing = report["dll_missing"].as_array().cloned().unwrap_or_default();
    out.push_str(&format!("DLL check: {}\n", if missing.is_empty() { "nothing missing".to_string() } else { missing.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; ") }));
    out.push_str(&format!("\nLatest log ({} lines):\n", log.len()));
    for line in log {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// GET /diagnostics: the report and its text.
pub async fn get(State(st): State<AppState>) -> Response {
    match tokio::task::spawn_blocking(move || report(&st)).await {
        Ok(report) => {
            let log = recent_log();
            Json(json!({ "text": text(&report, &log), "report": report })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

fn pack(root: &Path, report: Value) -> Result<PathBuf, String> {
    let log = recent_log();
    let dir = root.join("reports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(format!("speech-studio-report-{}.zip", chrono::Local::now().format("%Y%m%d-%H%M%S")));
    let file = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut put = |name: &str, body: &[u8]| -> Result<(), String> {
        zip.start_file(name, options).map_err(|e| e.to_string())?;
        zip.write_all(body).map_err(|e| e.to_string())
    };
    put("diagnostics.txt", text(&report, &log).as_bytes())?;
    put("diagnostics.json", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?.as_bytes())?;
    let journal_path = root.join("journal.jsonl");
    match std::fs::read(&journal_path) {
        Ok(data) => {
            let (lines, _) = super::journal::parse_rows(&data);
            let journal = super::journal::encode_lines(&lines)?;
            put("journal.jsonl", masked(&journal).as_bytes())?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => tracing::warn!("journal.jsonl omitted from diagnostics: read failed ({:?})", error.kind()),
    }
    for name in [LOG_FILE_OLD, LOG_FILE] {
        if let Ok(log) = std::fs::read(root.join("logs").join(name)) {
            put(name, masked(&String::from_utf8_lossy(&log)).as_bytes())?;
        }
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(path)
}

/// POST /diagnostics/report: packs the bug report into the data folder and answers its path.
pub async fn make_report(State(st): State<AppState>) -> Response {
    match tokio::task::spawn_blocking(move || pack(&st.repo_root, report(&st))).await {
        Ok(Ok(path)) => Json(json!({ "path": path.to_string_lossy() })).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "report_failed", "detail": e }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// POST /diagnostics/report/reveal {path}: shows a report of the data folder in the file manager.
pub async fn reveal_report(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let dir = st.repo_root.join("reports");
    let asked = PathBuf::from(body.get("path").and_then(Value::as_str).unwrap_or_default());
    let inside = asked.parent().is_some_and(|p| p == dir) && asked.extension().is_some_and(|e| e == "zip") && asked.is_file();
    if !inside {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "no_report", "detail": asked.to_string_lossy() }))).into_response();
    }
    crate::app::reveal_in_explorer(asked.to_string_lossy().into_owned());
    Json(json!({ "ok": true })).into_response()
}

pub async fn reveal_logs(State(st): State<AppState>) -> Response {
    let dir = st.repo_root.join("logs");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "io", "detail": format!("{}: {e}", dir.display()) }))).into_response();
    }
    // open the folder itself; `reveal_in_explorer` would run `explorer /select,<dir>`, which selects the folder in
    // its parent and, on a path with a space, is misparsed into opening Documents instead (#20).
    if let Err(e) = crate::app::open_folder(&dir) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "io", "detail": format!("{}: {e}", dir.display()) }))).into_response();
    }
    Json(json!({ "ok": true })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn crash_address_resolves_to_loaded_system_dll_and_offset() {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

        // GetModuleHandleW borrows the already loaded module without changing its reference count.
        let module = unsafe { GetModuleHandleW(windows_sys::w!("kernel32.dll")) };
        assert!(!module.is_null(), "GetModuleHandleW: {}", std::io::Error::last_os_error());
        let (name, offset) = crash::module_of(module as usize + 1);
        assert!(name.to_ascii_lowercase().ends_with(r"\kernel32.dll"), "{name}");
        assert_eq!(offset, 1);
    }

    #[cfg(windows)]
    #[test]
    fn crash_address_outside_loaded_modules_keeps_the_original_address() {
        let local = 0u8;
        let address = (&raw const local) as usize;
        assert_eq!(crash::module_of(address), ("?".to_string(), address));
    }

    #[test]
    fn public_excerpt_reconstructs_only_job_codes_and_bounded_progress() {
        let prefix = "2026-12-25 12:34:56  INFO speech_server::jobs: ";
        let private = r"Book text Alice project voice.wav \\host\share C:\Users\Bob /home/user 10.0.0.1 https://user:pass@host/?key=secret sk-or-token";
        let lines = [
            format!("{prefix}[tts] {private}\n{prefix}[asr] 15%"),
            format!("{prefix}[Bob] 90%"),
            format!("{prefix}[project] {private}"),
            format!("{prefix}[render] 99%"),
            format!("{prefix}[asr] 101%"),
            format!("{prefix}[llm] 10% {private}"),
            format!("2026-12-25 12:34:56  WARN speech_server::jobs: [ERROR] job abc012345678 (Synth) failed: {private}"),
            format!("2026-12-25 12:34:56  INFO other: [tts] {private}"),
        ];
        assert_eq!(stage_excerpt(&lines).as_deref(), Some("stage=tts\nstage=render progress=99%\nstage=asr\nstage=llm\nstage=Synth error=job_failed"));
        assert!(stage_excerpt(&lines[1..3]).is_none());
    }

    #[test]
    fn keys_are_masked_in_the_log() {
        assert_eq!(masked("key sk-or-v1-abcdef1234567890 used"), "key [key] used");
        assert_eq!(masked("Authorization: Bearer abcdefghijklmnop"), "Authorization: [key]");
        assert_eq!(masked("AIzaSyA1234567890abcdefghijk ok"), "[key] ok");
        assert_eq!(masked("block 12 voiced in 3.2 s"), "block 12 voiced in 3.2 s");
    }

    #[tokio::test]
    async fn finished_job_keeps_masked_fields_in_recent_log_and_report() {
        use crate::jobs::{JobKind, JobMeta, JobQueue};
        use std::io::Read;
        use tracing_subscriber::layer::SubscriberExt;

        const TOKEN: &str = "mock_123-456.789_tail";
        let root = tempfile::tempdir().unwrap();
        let queue = JobQueue::new();
        let (_, result) = queue
            .enqueue_awaitable(JobMeta::new(JobKind::Write, None), Box::new(|_| {
                let subscriber = tracing_subscriber::registry().with(RecentLog);
                tracing::subscriber::with_default(subscriber, || {
                    tracing::info!(authorization = %format_args!("Bearer {TOKEN}"), "Глава {}/12: 98.5%", 7);
                });
                Ok(json!({"finished":true}))
            }))
            .await
            .unwrap();
        let answer = tokio::time::timeout(std::time::Duration::from_secs(5), result).await.unwrap().unwrap();
        assert_eq!(answer.unwrap(), json!({"finished":true}));

        let expected = "Глава 7/12: 98.5% authorization=[key]";
        let log = recent_log();
        assert!(log.iter().any(|line| line.contains(expected)));
        assert!(log.iter().all(|line| !line.contains("mock_123") && !line.contains("789_tail")));
        let archive = pack(root.path(), json!({})).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(archive).unwrap()).unwrap();
        let mut report = String::new();
        zip.by_name("diagnostics.txt").unwrap().read_to_string(&mut report).unwrap();
        assert!(report.contains(expected));
        assert!(!report.contains("mock_123") && !report.contains("789_tail"));
    }

    #[test]
    fn zip_redacts_unmigrated_journal_entries_and_omits_broken_rows() {
        use std::io::Read;

        let root = tempfile::tempdir().unwrap();
        let long = "plainOpaqueValue".repeat(10);
        let data = [
            json!({"id":1,"source":"agent","kind":"key","target":long,"text":"shortSecret"}).to_string(),
            r#"{"target":"brokenSecret""#.to_string(),
            json!({"id":2,"source":"agent","kind":"proxy","target":"socks5://user:proxySecret@host","text":"proxySecret"}).to_string(),
            json!({"id":3,"source":"studio","text":"ordinary text sk-or-v1-abcdef1234567890 (Bearer mock_123-456.789_tail)"}).to_string(),
            json!({"id":4,"source":"agent","kind":"setting","target":"voice_speed"}).to_string(),
        ].join("\n");
        let path = root.path().join("journal.jsonl");
        std::fs::write(&path, &data).unwrap();
        let archive = pack(root.path(), json!({})).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(archive).unwrap()).unwrap();
        let mut journal = String::new();
        zip.by_name("journal.jsonl").unwrap().read_to_string(&mut journal).unwrap();
        for secret in [&long[..80], "shortSecret", "brokenSecret", "proxySecret"] {
            assert!(!journal.contains(secret));
        }
        let rows: Vec<Value> = journal.lines().map(|row| serde_json::from_str(row).unwrap()).collect();
        assert_eq!(rows.len(), 4);
        for row in &rows[..2] {
            assert_eq!(row["target"], "");
            assert_eq!(row["text"], "");
        }
        assert_eq!(rows[2]["text"], "ordinary text [key] ([key])");
        assert_eq!(rows[3]["target"], "voice_speed");
        assert_eq!(std::fs::read_to_string(path).unwrap(), data);
    }

    #[test]
    fn unreadable_journal_does_not_prevent_packing_diagnostics_and_logs() {
        use std::io::Read;

        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("journal.jsonl")).unwrap();
        let logs = root.path().join("logs");
        std::fs::create_dir(&logs).unwrap();
        for name in [LOG_FILE_OLD, LOG_FILE] {
            std::fs::write(logs.join(name), "ordinary log line: Bearer mock_123-456.789_tail").unwrap();
        }
        let report = json!({"version":"test-version"});
        let archive = pack(root.path(), report.clone()).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(archive).unwrap()).unwrap();
        assert!(!zip.file_names().any(|name| name.expect("valid ZIP entry") == "journal.jsonl"));
        let mut read = |name: &str| {
            let mut contents = String::new();
            zip.by_name(name).unwrap().read_to_string(&mut contents).unwrap();
            contents
        };
        assert_eq!(serde_json::from_str::<Value>(&read("diagnostics.json")).unwrap(), report);
        assert!(read("diagnostics.txt").contains("Speech Studio test-version"));
        assert_eq!(read(LOG_FILE_OLD), "ordinary log line: [key]");
        assert_eq!(read(LOG_FILE), "ordinary log line: [key]");
    }

    #[test]
    fn a_log_grown_past_its_limit_is_moved_aside_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(LOG_FILE), vec![b'x'; LOG_FILE_MAX as usize + 1]).unwrap();
        std::fs::write(dir.path().join(LOG_FILE_OLD), b"older").unwrap();
        let sink = open_sink(dir.path(), true).unwrap();
        assert_eq!(sink.written, 0);
        assert_eq!(std::fs::metadata(dir.path().join(LOG_FILE_OLD)).unwrap().len(), LOG_FILE_MAX + 1, "the older one is replaced");
        drop(sink);
        std::fs::write(dir.path().join(LOG_FILE), b"small").unwrap();
        let sink = open_sink(dir.path(), true).unwrap();
        assert_eq!(sink.written, 5, "a small log is kept and appended to");
    }

    #[test]
    fn the_text_names_the_card_and_every_component() {
        let report = json!({ "version": "1.0.0", "os": "Windows 11", "gpu": { "name": "RTX 4090", "driverVersion": "581.29", "cudaDriver": "13.0", "compute": "8.9", "cuda13Ok": true },
            "memory": { "vram_total": 24_000_000_000u64, "vram_free": 20_000_000_000u64, "ram_total": 64_000_000_000u64, "ram_used": 10_000_000_000u64 },
            "ffmpeg_on_path": true, "models_dir": "D:/m", "free_bytes": 100_000_000_000u64, "ready": true,
            "components": [{ "id": "higgs", "installed": true }, { "id": "drama3", "installed": false }], "dll_missing": [] });
        let t = text(&report, &["a log line".into()]);
        assert!(t.contains("RTX 4090") && t.contains("[OK] higgs") && t.contains("[--] drama3") && t.contains("nothing missing") && t.contains("a log line"));
    }
}
