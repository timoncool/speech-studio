//! One-call tools: a file or a text in, the result out, without working in the studio. Each finds its project again
//! by a key of its inputs, so a call repeated with the same inputs answers from the finished work; when the work takes
//! longer than `seconds`, the answer is `done: false` with the running job, and the same call later goes on from there.

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use crate::app::openai_api::{local_model, LocalModel};

use super::{call_route, compact_job, finished, object, segment, text, Call, Payload, Tool, WAIT_LONGEST};

pub(super) const PREFIX: &str = "composite:atomic:";
/// How long a call waits for its work by default before answering done false.
const WAIT: u64 = 45;

fn seconds_arg() -> Value {
    json!({ "type": "integer", "description": "how long to wait for the work in this call (default 45, at most 55); longer work answers done false with its job" })
}

fn composite(name: &str) -> Result<Call, String> {
    Ok(Call { method: Method::GET, path: format!("{PREFIX}{name}"), payload: Payload::None })
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "speak_text",
            description: "A text voiced into an audio file in one call: voice is a voice name of voices_list (none: the engine's base voice), engine an id of engines_list (default higgs), lang a code or auto, format wav, flac, mp3, ogg or m4a (default flac). Lines like \"Anna: ...\" give a dialogue with the cast of the voices named after the speakers. The first call makes a Speech project (project_id) and voices it; calling again with the same text and arguments answers with the file at once. The answer names the file on this computer.",
            schema: || object(json!({
                "text":{"type":"string"}, "voice":{"type":"string"},
                "model":model_arg("tts"),
                "engine":{"type":"string","enum":crate::engines::all().iter().map(|e| e.id).collect::<Vec<_>>()},
                "lang":{"type":"string"}, "format":{"type":"string","enum":["wav","flac","mp3","ogg","m4a"]},
                "direction":{"type":"string","description":"how it should sound (tone, pace), for the engines that take it"},
                "seed":{"type":"integer","minimum":0,"maximum":crate::engines::tts_host::SEED_RANGE - 1,"description":"a fixed seed from 0 to 2147483647 inclusive; another seed gives another take of the same text"},
                "temperature":{"type":"number","minimum":0.05,"maximum":2.0,"description":"sampling temperature of the engine (Higgs, Drama 3, Qwen3-TTS); the engine's default when left out"},
                "top_k":{"type":"integer","minimum":1,"maximum":500}, "top_p":{"type":"number","minimum":0.05,"maximum":1.0},
                "max_tokens":{"type":"integer","minimum":0,"maximum":crate::engines::MAX_TOKENS_LIMIT,"description":"token ceiling (at most 2048 for Drama 3 and Qwen3-TTS); 0 sets it by the text's length"},
                "steps":{"type":"integer","minimum":1,"maximum":32,"description":"flow steps of Supertonic"},
                "loudness":{"type":"string","enum":["off","video","podcast","acx"],"description":"loudness preset of the export (default video)"},
                "seconds":seconds_arg()
            }), &["text"]),
            call: |_| composite("speak_text"),
        },
        Tool {
            name: "transcribe_file",
            description: "The transcript of an audio or video file on this computer in one call: who speaks when and what they say. format: text (one line per phrase with its speaker and time, the default), srt, vtt, ass or json (lines with word timings). lang: the spoken language or auto; speakers: 0 to find them (default), 1 for one speaker, 2-8 for that many. The first call makes a Listening project of the file (project_id) and recognises it; calling again with the same file answers from it at once.",
            schema: || object(json!({ "path": { "type": "string" }, "model": model_arg("asr"), "format": { "type": "string", "enum": ["text", "srt", "vtt", "ass", "json"] }, "lang": { "type": "string" }, "speakers": { "type": "integer" }, "seconds": seconds_arg() }), &["path"]),
            call: |_| composite("transcribe_file"),
        },
        Tool {
            name: "verify_speech",
            description: "Check a voiced file against the text it should say, in one call: it is recognised and compared word by word; the answer has the word error rate and each missed, extra and replaced word. Use it on any audio, a take, an export or a recording.",
            schema: || object(json!({ "path": { "type": "string" }, "reference": { "type": "string" }, "lang": { "type": "string" }, "seconds": seconds_arg() }), &["path", "reference"]),
            call: |_| composite("verify_speech"),
        },
        Tool {
            name: "separate_file",
            description: "The voice of an audio or video file apart from music and noise (Mel-Band Roformer) in one call: two FLAC files, vocals and instrumental, on this computer. Calling again with the same file answers with them at once.",
            schema: || object(json!({ "path": { "type": "string" }, "seconds": seconds_arg() }), &["path"]),
            call: |_| composite("separate_file"),
        },
    ]
}

fn model_arg(task: &str) -> Value {
    json!({"type":"string","pattern":"^r1-[a-f0-9]{64}$",
        "description":format!("Installed local {task} route_id from /v1/models, instead of engine")})
}

async fn selected(args: &Value, task: &str) -> Result<Option<LocalModel>, String> {
    let Some(value) = args.get("model") else { return Ok(None) };
    if args.get("engine").is_some() {
        return Err("Specify model or engine, not both".into());
    }
    let id = value.as_str().ok_or("Invalid model")?;
    let caps = ok(Method::GET, "/engine/capabilities".into(), None).await?;
    let routes = caps["engine_capabilities"]["routes"].as_array().ok_or("Missing engine routes")?;
    selected_model(routes, id, task).map(Some)
}

fn selected_model(routes: &[Value], id: &str, task: &str) -> Result<LocalModel, String> {
    #[cfg(speech_profile = "drama_nv")]
    if task == "tts" {
        use crate::engines::profiles;
        let mut matching = routes.iter().filter(|row| row["route_id"] == id);
        if let Some(row) = matching.next().filter(|_| matching.next().is_none()) {
            if profiles::slots::speech_slug(row) == Ok("drama_nv") && profiles::route_id(row) == id {
                return Err(profiles::DRAMA_NV_REASON.into());
            }
        }
    }
    if task == "tts" {
        for row in routes.iter().filter(|row| row["route_id"] == id) {
            crate::engines::profiles::synthesis::check_release(row)?;
        }
    }
    local_model(routes, id, task)
}

pub(super) async fn run(name: &str, args: &Value) -> Result<Value, String> {
    let seconds = args.get("seconds").and_then(Value::as_u64).unwrap_or(WAIT).clamp(1, WAIT_LONGEST);
    let answer = run_until(name, args, Instant::now() + Duration::from_secs(seconds)).await.map_err(super::agent_text)?;
    agent_answer(name, answer)
}

/// The same work with a deadline of the caller's own (the OpenAI-compatible routes wait for the whole result).
pub(crate) async fn run_until(name: &str, args: &Value, until: Instant) -> Result<Value, String> {
    let task = match name {
        "speak_text" => {
            let engine = args.get("engine").and_then(Value::as_str).map(str::trim);
            crate::engines::tts_host::Params::checked_sampling(args, engine)?;
            "tts"
        }
        "transcribe_file" => "asr",
        "verify_speech" => return verify(args, until).await,
        "separate_file" => return separate(args, until).await,
        other => return Err(format!("{other} is not a one-call tool")),
    };
    let model = selected(args, task).await?;
    let mut answer = if task == "tts" {
        speak(args, until, model.as_ref()).await?
    } else {
        transcribe(args, until, model.as_ref()).await?
    };
    if let Some(model) = model {
        if answer["done"] == true && selected(args, task).await?.as_ref().map(|m| &m.identity) != Some(&model.identity) {
            return Err("generation_changed".into());
        }
        answer["model"] = json!(model.selection.route_id);
        answer["engine"] = json!(model.engine);
    }
    Ok(answer)
}

// ---------------------------------------------------------------- routes and jobs

async fn request(method: Method, path: String, body: Option<Value>) -> Result<(StatusCode, Value), String> {
    let payload = body.map_or(Payload::None, Payload::Json);
    let (status, said) = call_route(Call { method, path, payload }).await?;
    Ok((status, serde_json::from_str(&said).unwrap_or(Value::String(said))))
}

fn refusal(asked: &str, status: StatusCode, said: &Value) -> String {
    let said = said.get("detail").and_then(Value::as_str).map_or_else(|| said.as_str().map_or_else(|| said.to_string(), str::to_string), str::to_string);
    format!("{asked}: {status} {said}")
}

async fn ok(method: Method, path: String, body: Option<Value>) -> Result<Value, String> {
    let asked = format!("{method} {}", path.split('?').next().unwrap_or_default());
    match request(method, path, body).await? {
        (status, said) if status.is_success() => Ok(said),
        (status, said) => Err(refusal(&asked, status, &said)),
    }
}

enum Waited {
    Done(Value),
    Failed(Value),
    Running(Value),
}

/// Waits for a job until it ends or the time is up, holding the studio's long poll.
async fn wait(id: &str, until: Instant) -> Result<Waited, String> {
    loop {
        let hold = until.saturating_duration_since(Instant::now()).as_secs().clamp(1, 20);
        let path = format!("/jobs/{}?wait={hold}", segment(id));
        let state = match request(Method::GET, path.clone(), None).await? {
            (StatusCode::NOT_FOUND, _) => return Ok(Waited::Done(Value::Null)),
            (status, said) if !status.is_success() => return Err(refusal(&format!("GET {path}"), status, &said)),
            (_, state) => state,
        };
        if finished(&state) {
            return Ok(if state["status"] == "done" { Waited::Done(state) } else { Waited::Failed(state) });
        }
        if Instant::now() >= until {
            return Ok(Waited::Running(state));
        }
    }
}

fn failure(job: &Value) -> String {
    let why = match &job["error"] {
        Value::String(error) => error.clone(),
        Value::Null => job["status"].as_str().unwrap_or("failed").to_string(),
        error => error.get("text").and_then(Value::as_str).map_or_else(|| error.to_string(), str::to_string),
    };
    format!("{} ({}): {why}", job["kind"].as_str().unwrap_or("the job"), job["status"].as_str().unwrap_or("error"))
}

fn pending(tool: &str, pid: Option<&str>, job: &Value) -> Value {
    let id = job.get("id").or_else(|| job.get("job_id")).and_then(Value::as_str).unwrap_or_default();
    json!({
        "done": false,
        "project_id": pid,
        "job": compact_job(job),
        "next": format!("The work is still going. studio_wait with job_id {id} until it is done, then call {tool} again with the same arguments: it goes on from the finished work."),
    })
}

/// Starts a job by its route and waits: its result when done, the running job when the time is up.
async fn job(route: String, body: Value, until: Instant) -> Result<Result<Value, Value>, String> {
    let started = ok(Method::POST, route, Some(body)).await?;
    let Some(id) = started["job_id"].as_str() else { return Ok(Ok(started)) };
    match wait(id, until).await? {
        Waited::Done(state) => Ok(Ok(state.get("result").cloned().unwrap_or(Value::Null))),
        Waited::Failed(state) => Err(failure(&state)),
        Waited::Running(state) => Ok(Err(state)),
    }
}

/// The job at work on a project, if any.
async fn running_on(pid: &str) -> Result<Option<Value>, String> {
    let listed = ok(Method::GET, format!("/jobs?pid={}", segment(pid)), None).await?;
    Ok(super::job_rows(&listed)?.into_iter().find(|j| j["pid"] == pid && !finished(j)))
}

fn local_path(args: &Value) -> Result<String, String> {
    let path = text(args, "path")?;
    if !std::path::Path::new(&path).is_file() {
        return Err(format!("{path} is not a file on this computer."));
    }
    Ok(path)
}

// ---------------------------------------------------------------- tools

/// The project settings a one-call voicing takes over the engine's defaults, as POST /projects names them.
pub(crate) const ENGINE_SETTINGS: &[&str] = &["temperature", "top_k", "top_p", "max_tokens", "steps", "loudness"];

pub(super) fn reused_export(made: &Value, exports: &Value, format: &str) -> Option<Value> {
    if made["existing"] != true || made["done"] == false || !made["job_id"].is_null() {
        return None;
    }
    let pid = made["project_id"].as_str()?;
    // The export job strips trailing dots from the title, so use the actual file name (#19).
    let dir = exports["dir"].as_str()?;
    let suffix = format!(".{format}");
    let file = exports["files"].as_array()?.iter().filter_map(|f| f["file"].as_str()).find(|name| name.ends_with(&suffix))?;
    Some(json!({ "done": true, "reused": true, "project_id": pid, "file": std::path::Path::new(dir).join(file) }))
}

async fn snapshot(path: &str) -> Result<(Value, u64), String> {
    let response = super::routing::respond(Call {
        method: Method::GET, path: path.into(), payload: Payload::None,
    }).await?;
    let rev = response.headers().get(super::REV_HEADER).and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let reply = super::routing::reply_of(response).await?;
    let project: Value = serde_json::from_slice(&reply.bytes).map_err(|e| e.to_string())?;
    if !reply.status.is_success() {
        return Err(refusal(&format!("GET {path}"), reply.status, &project));
    }
    Ok((project, rev.ok_or("Missing project revision")?))
}

async fn speak(args: &Value, until: Instant, model: Option<&LocalModel>) -> Result<Value, String> {
    let said = text(args, "text")?;
    let format = args.get("format").and_then(Value::as_str).unwrap_or("flac").to_string();
    if !["wav", "flac", "mp3", "ogg", "m4a"].contains(&format.as_str()) {
        return Err(format!("format is wav, flac, mp3, ogg or m4a, not {format}"));
    }
    let field = |n: &str| args.get(n).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let mut keyed = json!({ "text": said, "voice": field("voice"), "engine": field("engine"), "lang": field("lang"), "direction": field("direction") });
    for setting in std::iter::once(&"seed").chain(ENGINE_SETTINGS) {
        if let Some(v) = args.get(*setting).filter(|v| !v.is_null()) {
            keyed[*setting] = v.clone();
        }
    }
    if let Some(model) = model {
        keyed["engine"] = json!(model.engine);
        keyed["profile"] = json!(model.identity);
    }
    let key = blake3::hash(keyed.to_string().as_bytes()).to_hex()[..16].to_string();
    let name: String = said.chars().take(40).collect();
    let mut asked = json!({ "name": name, "text": said, "voice": field("voice"), "engine": field("engine"), "lang": field("lang"), "direction": field("direction"), "seed": keyed["seed"], "key": key });
    for setting in ENGINE_SETTINGS {
        asked[*setting] = keyed[*setting].clone();
    }
    asked["engine"] = keyed["engine"].clone();
    let made = ok(Method::POST, "/projects".into(), Some(asked)).await?;
    let pid = made["project_id"].as_str().ok_or("POST /projects answered no project_id")?.to_string();
    if let Some(model) = model {
        let path = format!("/projects/{}", segment(&pid));
        let (mut project, rev) = snapshot(&path).await?;
        if project["settings"]["engine"] != model.engine {
            return Err("project_changed".into());
        }
        let profile = json!(model.selection);
        if made["existing"] == true {
            if project["settings"]["params"]["model_profile"] != profile {
                return Err("project_changed".into());
            }
        } else {
            project["settings"]["params"]["model_profile"] = profile;
            ok(Method::PUT, format!("{path}?rev={rev}"), Some(project)).await?;
        }
    }
    let exports = ok(Method::GET, format!("/projects/{}/exports", segment(&pid)), None).await?;
    if let Some(answer) = reused_export(&made, &exports, &format) {
        return Ok(answer);
    }
    if let Some(active) = running_on(&pid).await? {
        match wait(active["id"].as_str().unwrap_or_default(), until).await? {
            Waited::Running(state) => return Ok(pending("speak_text", Some(&pid), &state)),
            Waited::Failed(state) => return Err(failure(&state)),
            Waited::Done(_) => {}
        }
    }
    let project = ok(Method::GET, format!("/projects/{}", segment(&pid)), None).await?;
    let unvoiced = project["chapters"].as_array().into_iter().flatten().flat_map(|c| c["blocks"].as_array().into_iter().flatten()).any(|b| b["status"] != "ready");
    if unvoiced {
        if let Err(state) = job(format!("/projects/{}/synth", segment(&pid)), json!({}), until).await? {
            return Ok(pending("speak_text", Some(&pid), &state));
        }
    }
    match job(format!("/projects/{}/export", segment(&pid)), json!({ "format": format }), until).await? {
        Err(state) => Ok(pending("speak_text", Some(&pid), &state)),
        Ok(result) => Ok(json!({ "done": true, "project_id": pid, "file": result["path"], "duration": result["duration"] })),
    }
}

// /listen/from-path shares edits by source path, even between different models.
// Upload a private snapshot instead, keeping its project id for job polling and reuse.
async fn profile_recording(path: &str, identity: &str, lang: &str, speakers: u64) -> Result<Value, String> {
    use std::collections::VecDeque;
    static RECORDINGS: tokio::sync::Mutex<VecDeque<(blake3::Hash, String)>> =
        tokio::sync::Mutex::const_new(VecDeque::new());
    let source = std::path::PathBuf::from(path);
    let name = super::file_name(&source);
    let (snapshot, key) = tokio::task::spawn_blocking({
        let mut hash = blake3::Hasher::new();
        hash.update(json!([path, identity, lang, speakers]).to_string().as_bytes());
        move || -> std::io::Result<_> {
            let mut file = std::fs::File::open(source)?;
            let mut temp = tempfile::NamedTempFile::new()?;
            std::io::copy(&mut file, &mut temp)?;
            hash.update_reader(temp.reopen()?)?;
            Ok((temp, hash.finalize()))
        }
    }).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
    let mut recordings = RECORDINGS.lock().await;
    if let Some((_, pid)) = recordings.iter().find(|(hash, _)| hash == &key) {
        return Ok(json!({"pid":pid,"existing":true}));
    }
    let payload = Payload::Form { fields: Vec::new(), files: vec![("file".into(), snapshot.path().into(), name)] };
    let (status, body) = call_route(Call { method: Method::POST, path: "/listen/upload".into(), payload }).await?;
    if !status.is_success() {
        return Err(refusal("POST /listen/upload", status, &Value::String(body)));
    }
    let made: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let pid = made["pid"].as_str().ok_or("POST /listen/upload answered no pid")?;
    recordings.push_front((key, pid.into()));
    recordings.truncate(300);
    Ok(made)
}

async fn recognised(tool: &str, args: &Value, until: Instant, model: Option<&LocalModel>) -> Result<Result<String, Value>, String> {
    let path = local_path(args)?;
    let lang = args.get("lang").and_then(Value::as_str).unwrap_or("auto");
    let speakers = args.get("speakers").and_then(Value::as_u64).unwrap_or(0);
    let made = match model {
        Some(model) => profile_recording(&path, &model.identity, lang, speakers).await?,
        None => ok(Method::POST, "/listen/from-path".into(), Some(json!({ "path": path }))).await?,
    };
    let pid = made["pid"].as_str().ok_or("POST /listen/from-path answered no pid")?.to_string();
    if let Some(active) = running_on(&pid).await? {
        match wait(active["id"].as_str().unwrap_or_default(), until).await? {
            Waited::Running(state) => return Ok(Err(pending(tool, Some(&pid), &state))),
            Waited::Failed(state) => return Err(failure(&state)),
            Waited::Done(_) => {}
        }
    }
    let path = format!("/listen/{}", segment(&pid));
    let (mut project, update) = if model.is_some() {
        let (project, revision) = snapshot(&path).await?;
        (project, format!("{path}?rev={revision}"))
    } else {
        (ok(Method::GET, path.clone(), None).await?, path)
    };
    let mut wanted = project["settings"]["lang"] == lang && project["settings"]["speakers"] == speakers;
    if let Some(model) = model {
        let profile = json!(model.selection);
        if made["existing"] == true && !project["settings"]["profiles"]["asr"].is_null()
            && (project["settings"]["profiles"]["asr"] != profile || !wanted) {
            return Err("project_changed".into());
        }
        wanted &= project["made"]["profiles"]["asr"] == profile && project["made"]["lang"] == lang;
        project["settings"]["profiles"]["asr"] = profile;
    }
    if project["made"].is_null() || !wanted {
        project["settings"]["lang"] = json!(lang);
        project["settings"]["speakers"] = json!(speakers);
        ok(Method::PUT, update, Some(project)).await?;
        if let Err(state) = job(format!("/listen/{}/transcribe", segment(&pid)), json!({}), until).await? {
            return Ok(Err(pending(tool, Some(&pid), &state)));
        }
    }
    Ok(Ok(pid))
}

async fn transcribe(args: &Value, until: Instant, model: Option<&LocalModel>) -> Result<Value, String> {
    let format = args.get("format").and_then(Value::as_str).unwrap_or("text");
    let file_format = if format == "text" { "txt" } else { format };
    if !["txt", "srt", "vtt", "ass", "json"].contains(&file_format) {
        return Err(format!("format is text, srt, vtt, ass or json, not {format}"));
    }
    let pid = match recognised("transcribe_file", args, until, model).await? {
        Ok(pid) => pid,
        Err(waiting) => return Ok(waiting),
    };
    let project = ok(Method::GET, format!("/listen/{}", segment(&pid)), None).await?;
    let made = &project["made"];
    if let Some(model) = model {
        if made["profiles"]["asr"] != json!(model.selection) || made["profiles"]["asr"] != project["settings"]["profiles"]["asr"] {
            return Err("recognition_changed".into());
        }
    }
    let lines: Vec<_> = project["lines"].as_array().ok_or("Missing transcript lines")?.iter()
        .filter(|l| l["hidden"] != true && l["text"].as_str().is_some_and(|s| !s.trim().is_empty())).collect();
    let timed = !lines.iter().any(|l| l["timing"] == "none");
    if !timed && matches!(file_format, "srt" | "vtt" | "ass") {
        return Err("This transcript has no timestamps".into());
    }
    let mut written = ok(Method::POST, format!("/listen/{}/export", segment(&pid)),
        Some(json!({ "format": file_format, "speakers": true, "times": timed }))).await?;
    if file_format == "json" && model.is_some() {
        let mut export: Value = serde_json::from_str(written["text"].as_str().ok_or("Missing transcript")?)
            .map_err(|e| e.to_string())?;
        let rows = export["lines"].as_array_mut().ok_or("Missing export lines")?;
        if rows.len() != lines.len() {
            return Err("recognition_changed".into());
        }
        for (row, line) in rows.iter_mut().zip(lines) {
            row["timing"] = line["timing"].clone();
            if line["timing"] == "none" {
                row["start"] = Value::Null;
                row["end"] = Value::Null;
            }
            if line["timing"] == "none" || line["timing"] == "segment" {
                row["words"] = json!([]);
            }
        }
        written["text"] = json!(export.to_string());
    }
    let mut result = transcript_result(&pid, format, written)?;
    result["by"] = made["by"].clone();
    result["detected_lang"] = made["detected_lang"].clone();
    Ok(result)
}

fn transcript_result(pid: &str, format: &str, mut written: Value) -> Result<Value, String> {
    if !written["text"].is_string() {
        return Err(format!("POST /listen/{pid}/export answered without a text string"));
    }
    let mut answer = json!({ "done": true, "project_id": pid, "format": format, "cut": false, "file": written["file"] });
    answer["transcript"] = written["text"].take();
    Ok(answer)
}

fn agent_answer(name: &str, answer: Value) -> Result<Value, String> {
    let mut answer = super::redact(answer);
    if name != "transcribe_file" || answer["done"] != true {
        return Ok(answer);
    }
    let Value::String(mut transcript) = std::mem::replace(&mut answer["transcript"], Value::String(String::new())) else {
        return Err("transcribe_file answered without a transcript string".into());
    };
    // MCP keeps structuredContent only if the entire pretty-printed object fits, including JSON escapes.
    let overhead = serde_json::to_vec_pretty(&answer).map_err(|e| e.to_string())?.len();
    let mut remaining = super::LIMIT.checked_sub(overhead).ok_or("transcript metadata exceeds the MCP limit")?;
    for (offset, ch) in transcript.char_indices() {
        let bytes = match ch {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{08}' | '\u{0c}' => 2,
            '\u{00}'..='\u{1f}' => 6,
            _ => ch.len_utf8(),
        };
        if bytes > remaining {
            transcript.truncate(offset);
            transcript.shrink_to_fit();
            answer["cut"] = Value::Bool(true);
            break;
        }
        remaining -= bytes;
    }
    answer["transcript"] = Value::String(transcript);
    Ok(answer)
}

async fn verify(args: &Value, until: Instant) -> Result<Value, String> {
    let reference = text(args, "reference")?;
    let pid = match recognised("verify_speech", args, until, None).await? {
        Ok(pid) => pid,
        Err(waiting) => return Ok(waiting),
    };
    let report = ok(Method::POST, format!("/listen/{}/check", segment(&pid)), Some(json!({ "reference": reference }))).await?;
    let project = ok(Method::GET, format!("/listen/{}", segment(&pid)), None).await?;
    let heard: Vec<&str> = project["lines"].as_array().into_iter().flatten().filter(|l| l["hidden"] != true).filter_map(|l| l["text"].as_str()).collect();
    let errors: Vec<&Value> = report["ops"].as_array().into_iter().flatten().filter(|o| o["op"] != "same").collect();
    Ok(json!({ "done": true, "project_id": pid, "wer": report["wer"], "words": report["words"], "heard": heard.join(" "), "differences": errors }))
}

async fn separate(args: &Value, until: Instant) -> Result<Value, String> {
    let path = local_path(args)?;
    match job("/separate".into(), json!({ "path": path }), until).await? {
        Err(state) => Ok(pending("separate_file", None, &state)),
        Ok(result) if result.is_null() => ok(Method::POST, "/separate".into(), Some(json!({ "path": path }))).await,
        Ok(result) => Ok(result),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(speech_profile = "drama_nv")]
    #[test]
    fn speak_text_and_openai_never_admit_unreleased_drama() {
        let mut rows = vec![crate::components::capabilities::route(
            "audio.cpp", "voxcpm2", "voxcpm2", "tts", acpp_server::Mode::Offline, false,
        )];
        crate::engines::profiles::describe(&mut rows);
        let nv = rows.iter().find(|r| r["model"] == crate::engines::profiles::DRAMA_NV).unwrap();
        let id = nv["route_id"].as_str().unwrap();
        assert_eq!(super::selected_model(&rows, id, "tts").err().as_deref(), Some("missing_release"));
        assert_eq!(super::local_model(&rows, id, "tts").err().as_deref(), Some("unsupported_mode"));
        assert_eq!(super::selected_model(&rows, id, "asr").err().as_deref(), Some("unsupported_mode"));
    }

    use super::*;
    use crate::app::tools::LIMIT;

    #[tokio::test]
    async fn speak_text_checks_sampling_before_project_lookup_and_reuse() {
        use axum::{routing::{get, post}, Json, Router};
        let tool = crate::app::tools::tools().iter().find(|tool| tool.name == "speak_text").unwrap();
        let schema = (tool.schema)();
        let seed = &schema["properties"]["seed"];
        assert_eq!(seed["minimum"], 0);
        assert_eq!(seed["maximum"], 2147483647);
        assert!(seed["description"].as_str().unwrap().contains("2147483647"));

        let router = Router::new()
            .route("/projects", post(|Json(body): Json<Value>| async move {
                assert_eq!(body["seed"], 2147483647);
                assert_eq!(body["max_tokens"], 2048);
                Json(json!({"existing":true,"project_id":"p42"}))
            }))
            .route("/projects/p42/exports", get(|| async {
                Json(json!({"dir":"exports","files":[{"file":"take.flac"}]}))
            }));
        crate::listening::TEST_LISTEN_API.scope(router, async {
            for (field, bad, max) in [
                ("seed", json!(-1), "2147483647"),
                ("seed", json!(2147483648u64), "2147483647"),
                ("temperature", json!(false), "2"),
                ("top_k", json!(-2), "500"),
                ("top_p", json!("0.9"), "1"),
                ("steps", json!(1.5), "32"),
                ("max_tokens", json!(2049), "2048"),
            ] {
                let args = json!({"text":"Hello","engine":"drama3",(field):bad});
                let error = crate::app::tools::run_for_agent(tool, &args).await.err().unwrap();
                assert!(error.contains(field) && error.contains(max), "{error}");
            }
            let args = json!({"text":"Hello","engine":"drama3","seed":2147483647,"max_tokens":2048});
            let result = crate::app::tools::run_for_agent(tool, &args).await.unwrap();
            assert!(matches!(result, crate::app::tools::Answer::Json(v) if v["reused"] == true));
        }).await;
    }

    #[cfg(speech_profile = "zonos_small")]
    #[test]
    fn small_inventory_cannot_start_speak_text_or_transcription() {
        let mut routes = vec![
            json!({"engine":"audio.cpp","task":"tts","planned_backend":"cpu","model":"audio8"}),
            json!({"engine":"audio.cpp","task":"asr","planned_backend":"cpu","model":"crisperwhisper"}),
        ];
        crate::engines::profiles::describe(&mut routes);
        for model in ["zonos3_small_q4_0", "zonos3_small_q8_0"] {
            for task in ["tts", "asr"] {
                let row = routes.iter().find(|row| row["model"] == model && row["task"] == task).unwrap();
                let id = row["route_id"].as_str().unwrap();
                assert_eq!(row["selection_reason"], "missing_release");
                assert!(local_model(&routes, id, task).is_err());
                let other = if task == "tts" { "asr" } else { "tts" };
                assert!(local_model(&routes, id, other).is_err());
            }
        }
    }

    #[test]
    fn pending_creation_cannot_turn_a_matching_file_into_a_completed_export() {
        let exports = json!({"dir": "exports", "files": [{"file": "chapter.flac"}]});
        for made in [
            json!({"existing": true, "project_id": "p42", "done": false}),
            json!({"existing": true, "project_id": "p42", "job_id": "pending"}),
            json!({"existing": true}),
        ] {
            assert!(reused_export(&made, &exports, "flac").is_none(), "{made}");
        }
    }

    #[test]
    fn only_a_matching_export_of_an_existing_project_is_reused() {
        let exports = json!({"dir": "exports", "files": [{"file": "chapter.mp3"}, {"file": "chapter.flac"}]});
        let made = json!({"existing": true, "project_id": "p42", "name": "chapter."});
        let file = std::path::Path::new("exports").join("chapter.flac");
        assert_eq!(reused_export(&made, &exports, "flac").unwrap(), json!({
            "done": true, "reused": true, "project_id": "p42", "file": file
        }));
        assert!(reused_export(&made, &exports, "wav").is_none());
        assert!(reused_export(&made, &json!({"dir": "exports", "files": []}), "flac").is_none());
        assert!(reused_export(&json!({"existing": false, "project_id": "new"}), &exports, "flac").is_none());
    }

    fn check_recipients(format: &str, text: &str) -> Value {
        let file = format!("Запись \"А\".{format}");
        let full = transcript_result("project-1", format, json!({"file": file, "text": text})).unwrap();
        assert_eq!(full["cut"], false);
        assert_eq!(full["transcript"], text);
        let preview = agent_answer("transcribe_file", full.clone()).unwrap();
        let shown = preview["transcript"].as_str().unwrap();
        assert!(text.starts_with(shown) && !shown.contains("ФИНАЛ-4829"));
        assert_eq!(preview["done"], true);
        assert_eq!(preview["cut"], true);
        assert_eq!(preview["project_id"], "project-1");
        assert_eq!(preview["file"], file);
        assert_eq!(preview["format"], format);
        let size = serde_json::to_string_pretty(&preview).unwrap().len();
        assert!((LIMIT - 6..=LIMIT).contains(&size), "{size}");
        full
    }

    #[tokio::test]
    async fn long_exports_reach_all_five_http_formats_but_only_a_preview_reaches_agents() {
        crate::app::openai_api::boundary_tests::check_long_transcriptions(check_recipients).await;
    }

    #[test]
    fn agent_preview_budgets_utf8_and_json_escapes_not_characters() {
        let wide = format!("{}ФИНАЛ-4829", "Я\u{1f399}".repeat(16_000));
        assert!(wide.chars().count() < LIMIT && wide.len() > LIMIT);
        check_recipients("text", &wide);
        let escaped = format!("{}ФИНАЛ-4829", "\"\\\n\r\t\u{08}\u{0c}\u{01}".repeat(6_000));
        assert!(escaped.len() < LIMIT);
        check_recipients("text", &escaped);
    }

    #[test]
    fn agent_preserves_fitting_transcripts_pending_and_other_tools() {
        let small = transcript_result("p", "text", json!({"file": "a.txt", "text": "Фраза\n"})).unwrap();
        assert_eq!(small["cut"], false);
        assert_eq!(small["transcript"], "Фраза\n");
        assert_eq!(agent_answer("transcribe_file", small.clone()).unwrap(), small);
        let mut exact = small;
        let padding = LIMIT - serde_json::to_vec_pretty(&exact).unwrap().len();
        exact["transcript"] = json!(format!("Фраза\n{}", "x".repeat(padding)));
        assert_eq!(agent_answer("transcribe_file", exact.clone()).unwrap(), exact);
        let waiting = json!({"done": false, "job": {"id": "running"}});
        assert_eq!(agent_answer("transcribe_file", waiting.clone()).unwrap(), waiting);
        let other = json!({"done": true, "file": "spoken.wav"});
        assert_eq!(agent_answer("speak_text", other.clone()).unwrap(), other);
        for broken in [json!({}), json!({"text": null})] {
            assert!(transcript_result("p", "text", broken).is_err());
        }
    }
}
