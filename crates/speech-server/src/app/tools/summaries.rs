//! Compact status, job waiting and result shaping for application tools.

use super::*;

// ---------------------------------------------------------------- jobs

/// A job that ended, one way or the other; any other status is still at work.
pub(super) const FINISHED: &[&str] = &["done", "error", "failed", "cancelled", "abandoned", "interrupted"];

pub(super) fn finished(job: &Value) -> bool {
    job["status"].as_str().is_some_and(|status| FINISHED.contains(&status))
}

/// The rows of GET /jobs: its list, bare or under "jobs".
pub(super) fn job_rows(listed: &Value) -> Result<Vec<Value>, String> {
    listed
        .as_array()
        .or_else(|| listed.get("jobs").and_then(Value::as_array))
        .cloned()
        .ok_or_else(|| "GET /jobs answered no list of jobs".to_string())
}

/// A job as an agent follows it: what it is, where it got, what it made. A
/// result that is a whole project is left to project_get.
pub(super) fn compact_job(job: &Value) -> Value {
    let job = redact_generic(job.clone());
    let result = &job["result"];
    let result = if result.get("segments").is_some() {
        json!("the project, updated: project_get reads it")
    } else {
        result.clone()
    };
    let mut row = json!({
        "id": job.get("id").or_else(|| job.get("job_id")).cloned().unwrap_or(Value::Null),
        "kind": job["kind"], "pid": job["pid"], "status": job["status"],
        "stage": job["stage"], "msg": job["msg"], "pct": job["pct"],
    });
    if !job["position"].is_null() {
        row["position"] = job["position"].clone();
    }
    if !result.is_null() {
        row["result"] = result;
    }
    if !job["error"].is_null() {
        row["error"] = job["error"].clone();
    }
    row
}

/// Where a running job is, in one line.
pub(super) fn describe_job(job: &Value) -> String {
    let job = redact_generic(job.clone());
    let text = |key: &str| job[key].as_str().map(str::to_string).unwrap_or_default();
    let pct = job["pct"].as_f64().map(|pct| format!(" {pct:.0}%")).unwrap_or_default();
    format!(
        "{} {} of project {} ({}{pct})",
        text("status"),
        job["kind"].as_str().unwrap_or("job"),
        text("pid"),
        text("stage")
    )
    .replace(" ()", "")
}

/// The required models still missing and whether the set is ready.
pub(super) fn compact_setup(setup: &Value) -> Value {
    let missing: Vec<Value> = setup["components"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|component| component["installed"] == false && component["requirement"] == "required")
        .map(|component| json!({ "id": component["id"], "name": component["name"], "size": component["size"] }))
        .collect();
    json!({ "ready": setup["ready"], "driver_ok": setup["driverOk"], "download_pending_bytes": setup["downloadPending"], "missing_required": missing })
}

pub(super) fn model_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c))
}

fn model_code(value: &Value) -> Value {
    match value.as_str() {
        Some(code) if !code.is_empty() && code.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_') => value.clone(),
        _ => Value::Null,
    }
}

fn compact_download(job: &Value) -> Value {
    let key = |value: &Value| value.as_str().filter(|s| model_key(s)).map(str::to_owned);
    let ids = job["ids"].as_array().map(|ids| ids.iter().filter_map(key).collect::<Vec<_>>());
    let parts = job["parts"].as_array().map(|parts| parts.iter().map(|part| json!({
        "id":key(&part["id"]), "done":part["done"].as_u64(), "total":part["total"].as_u64()
    })).collect::<Vec<_>>());
    json!({
        "id":key(&job["id"]), "attempt":job["attempt"].as_u64(), "position":job["position"].as_u64(),
        "ids":ids, "requirement":key(&job["requirement"]), "status":model_code(&job["status"]),
        "phase":if job["phase"] == "" { json!("") } else { model_code(&job["phase"]) },
        "downloaded":job["downloaded"].as_u64(), "total":job["total"].as_u64(),
        "speedBps":job["speedBps"].as_u64(), "waitingS":job["waitingS"].as_u64(),
        "parts":parts, "errorCode":model_code(&job["errorCode"])
    })
}

pub(super) fn queue_items(setup: &Value) -> Result<&[Value], String> {
    let queue = setup.get("queue").ok_or("This server does not support addressed model downloads")?;
    let items = queue["items"].as_array().ok_or("Missing model download queue items")?;
    if queue["revision"].as_u64().is_none() || items.iter().any(|job| {
        !job["id"].as_str().is_some_and(model_key)
            || !job["attempt"].as_u64().is_some_and(|n| n > 0)
            || match job["status"].as_str() {
                Some("queued") => !job["position"].as_u64().is_some_and(|n| n > 0),
                Some("downloading" | "completed" | "paused" | "interrupted" | "failed" | "cancelled") => !job["position"].is_null(),
                _ => true,
            }
    }) {
        return Err("Invalid model download queue snapshot".into());
    }
    Ok(items)
}

fn device_summary(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(device_summary).collect()),
        Value::Object(fields) => {
            let mut result = json!({});
            for (key, child) in fields {
                match key.as_str() {
                    "routes" | "targets" | "packages" | "closure" | "dependencies" | "missingRoles" if child.is_array() => {
                        result[key] = device_summary(child);
                    }
                    "planId" if child.is_null() || child.as_str().is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()) => {
                        result[key] = child.clone();
                    }
                    "schema" | "route_id" | "release_id" | "releaseId" | "unitId" | "variant" | "family"
                    | "engine" | "model" | "task" | "mode" | "kind" | "backend" | "build" | "protocol" | "abi"
                    | "requested_backend" | "planned_backend" | "actual_backend" | "running_backend"
                    | "state" | "installed" | "available" | "usable" | "selectable" | "selected" | "running" | "busy" | "held"
                    | "reason" | "targetReason" | "packageReason" | "selection_reason" | "restartRequired"
                    | "revision" | "deviceRevision" | "generation" | "selectedGeneration" | "previousGeneration"
                    | "selectedReleaseId" | "previousReleaseId" | "installedReleaseId" | "runningReleaseId"
                    | "targetId" | "requestedTargetId" | "plannedTargetId" | "confirmedTargetId"
                    | "runningTargetId" | "pendingTargetId" | "previousTargetId"
                    | "requiredBytes" | "availableBytes" | "localBytes" | "downloadBytes"
                        if !child.is_object() && !child.is_array() => result[key] = device_summary(child),
                    _ => {}
                }
            }
            result
        }
        Value::String(s) if s.contains(['/', '\\', ':', '=', '@']) || s.contains("GPU-")
            || s.starts_with("sk-") || uuid::Uuid::parse_str(s).is_ok() => Value::Null,
        _ => value.clone(),
    }
}

fn safe_settings(mut selection: Value) -> Value {
    if let Some(fields) = selection.as_object_mut() {
        fields.retain(|key, value| {
            if !crate::engines::models::is_selection_key(key)
                && !matches!(key.as_str(), "or_key_set" | "google_key_set" | "proxy_password_set" | "proxy_on"
                    | "proxy_mode" | "proxy_kind" | "proxy_url" | "hf_mirror")
            {
                return false;
            }
            if value.is_object() || value.is_array()
                || value.as_str().is_some_and(|s| s.contains(['\\', ':', '@', '=']) || s.starts_with('/')
                    || s.contains("GPU-") || s.starts_with("sk-") || uuid::Uuid::parse_str(s).is_ok())
            {
                *value = Value::Null;
            }
            true
        });
    }
    selection
}

/// Every component in one line: what it is, whether it is there, what it takes.
pub(super) fn compact_models(setup: &Value) -> Value {
    let components: Vec<Value> = setup["components"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|component| {
            json!({
                "id": component["id"], "name": component["name"], "purpose": component["purpose"], "requirement": component["requirement"],
                "installed": component["installed"], "size": component["size"], "on_disk": component["bytesOnDisk"], "vram": component["vram"],
            })
        })
        .collect();
    let mut models = json!({ "ready": setup["ready"], "driver_ok": setup["driverOk"], "download_pending_bytes": setup["downloadPending"], "components": components });
    for key in ["engine_capabilities", "packages"] {
        if let Some(value) = setup.get(key) {
            models[key] = device_summary(value);
        }
    }
    if setup.get("queue").is_some() {
        match queue_items(setup) {
            Ok(items) => models["queue"] = json!({
                "revision":setup["queue"]["revision"], "items":items.iter().map(compact_download).collect::<Vec<_>>()
            }),
            Err(problem) => models["error"] = problem.into(),
        }
    } else if setup["active"].is_object() {
        models["active"] = compact_download(&setup["active"]);
    }
    models
}

// ---------------------------------------------------------------- projects

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Result,
    Batch,
    BatchCall,
    Numerals,
    Literals,
    Annotations,
    Saved,
    Deleted,
    Annotation,
    Plan,
    Review,
    Signal,
    Decision,
    Speech,
    Block,
    Names,
}

fn field_name(key: &str) -> String {
    key.chars().filter(|&c| !matches!(c, '_' | '-' | ' ')).map(|c| c.to_ascii_lowercase()).collect()
}

fn private_field(key: &str) -> bool {
    match key {
        "session" | "sessionid" | "sessiontoken" | "sessionparams" | "sessionparameters" | "sessiondata"
        | "sessionconfig" | "sessionoptions" | "accesstoken" | "authtoken" | "grantsecret"
        | "capability" | "capabilities" | "permission" | "permissions" | "rights"
        | "ipamap" | "ipamapping" | "pronunciationmap" | "managedtake" | "recordingname"
        | "privatevoice" | "recordingbytes" | "audiopayload" | "rawpcm" | "audioblob" => true,
        "performance" | "performances" | "performancejson" | "performanceplan" | "performancenotes" | "performancestatus"
        | "readingrevision" | "readingrevisions" | "readingrevisionsjson" | "managedtakes" => true,
        "ipa" | "ipanotes" | "ipanote" | "ipaoverrides" | "ipatext" | "wordnote" | "wordnotes"
        | "manner" | "mannernote" | "mannernotes" | "stylenote" | "stylenotes"
        | "workplan" | "workingplan" | "renderplan" | "readingplan" | "synthesisplan" | "executionplan" => true,
        "ownref" | "ownreference" | "privaterecording" | "personalrecording" | "ownrecording"
        | "reftext" | "refwords" | "referencetext" | "referencewords" | "recordingtext" | "recordingwords"
        | "refaudio" | "referenceaudio" | "refpath" | "referencepath" | "recordingpath" | "privatepath"
        | "recordingfile" | "referencefile" | "reffile" | "takepath" | "privateaudio" | "rawaudio"
        | "audiopath" | "audiobase64" | "audiob64" | "audiobytes" | "recordingaudio" => true,
        "authorlease" | "editorlease" | "authorrights" | "authorpermissions" | "localpermissions"
        | "batchenabled" | "lineprivateauditionenabled" | "authorauthority" | "authorcredential"
        | "actinglease" | "localauthorization"
        | "localpermission" | "authorconfirmation" | "recordingtranscript" | "privatetranscript"
        | "grants" | "grantid" | "granttoken" | "sessionkey" | "sessionsecret"
        | "listeningproof" | "listenproof" | "playbackproof" | "listeningevidence" | "listenevidence"
        | "auditionproof" | "listenreceipt" | "playbackreceipt" | "applycapability"
        | "applyright" | "applyrights" | "applypermission" | "applyallowed" | "canapply" | "applytoken" => true,
        _ => key.ends_with("grant") || key.ends_with("nonce") || key.starts_with("performancev")
            || key.starts_with("managedtake") || key.starts_with("readingrevision"),
    }
}

pub(super) fn redact_generic(mut value: Value) -> Value {
    project(&mut value, Scope::Result, 0);
    value
}

// Only a complete response (or a successful batch item) can establish a contract.
fn result_scope(tool: Option<&str>, value: &Value) -> Scope {
    let Some(fields) = value.as_object() else { return Scope::Result };
    let matches_tool = |name| tool.is_none_or(|actual| actual == name);
    let only = |keys: &[&str]| fields.keys().all(|key| keys.contains(&key.as_str()) || private_field(&field_name(key)));
    if matches_tool("studio_batch") && only(&["calls"]) && value["calls"].is_array() {
        return Scope::Batch;
    }
    if matches_tool("text_spell_numerals") && only(&["blocks"])
        && value["blocks"].as_array().is_some_and(|items| items.iter().all(|v| v.is_string() || v.is_null()))
    {
        return Scope::Numerals;
    }
    if !value["revision"].is_u64() {
        return Scope::Result;
    }
    if matches_tool("project_director_annotations")
        && value["annotations"].as_array().is_some_and(|items| items.iter().all(|entry| entry["id"].is_string() && entry["plan"].is_object()))
        && value["invalid_ids"].as_array().is_some_and(|ids| ids.iter().all(Value::is_string))
    {
        return Scope::Annotations;
    }
    if matches_tool("project_director_annotation_save") && value["annotation"].is_object() {
        return Scope::Saved;
    }
    if matches_tool("project_director_annotation_delete") && value["id"].is_string()
        && only(&["revision", "id", "changed"])
    {
        return Scope::Deleted;
    }
    if matches_tool("project_director_decision") && value["fingerprint"].as_str().is_some_and(|s| !s.is_empty())
        && only(&["revision", "fingerprint", "decision", "remark", "changed", "snapshot"])
    {
        return Scope::Decision;
    }
    if matches_tool("project_director_review") && value["signals"].is_array() {
        return Scope::Review;
    }
    Scope::Result
}

pub(super) fn redact(mut value: Value) -> Value {
    let scope = result_scope(None, &value);
    project(&mut value, scope, 0);
    value
}

pub(super) fn tool_result_copy(name: &str, mut value: Value) -> Value {
    let scope = result_scope(Some(name), &value);
    project(&mut value, scope, 0);
    value
}

pub(super) fn speech_copy(mut value: Value) -> Value {
    project(&mut value, Scope::Speech, 0);
    value
}

impl crate::speech::SpeechProject {
    pub(crate) fn agent_package_copy(self) -> Result<Self, String> {
        if self.version != Self::default().version {
            return Err("unsupported speech project version for agent export".into());
        }
        let value = speech_copy(serde_json::to_value(self).map_err(|e| e.to_string())?);
        let mut copy: Self = serde_json::from_value(value).map_err(|e| e.to_string())?;
        copy.key.clear();
        copy.cast.clear();
        copy.cast_params.clear();
        copy.director = Default::default();
        copy.settings.params = Default::default();
        for entry in &mut copy.dictionary {
            entry.note.clear();
        }
        copy.settings.voice = None;
        copy.settings.lang_voices.clear();
        copy.settings.cloud_voice.clear();
        copy.settings.cloud_values.clear();
        copy.settings.export_name.clear();
        copy.settings.clip_name.clear();
        copy.tracks.clear();
        if let Some(book) = &mut copy.book {
            book.cover = None;
        }
        for block in copy.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
            block.voice = None;
            block.params = None;
            block.direction.clear();
        }
        Ok(copy)
    }
}

pub(super) fn agent_text(mut text: String) -> String {
    // Route failures arrive as text before shape can project their JSON.
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RouteError {
        code: String,
        detail: String,
    }
    if text.starts_with('{') && text.contains("\"code\"") && text.contains("\"detail\"") {
        if let Ok(RouteError { code, detail }) = serde_json::from_str(&text) {
            if detail.contains(['/', '\\']) || matches!(code.as_str(),
                "busy" | "requirement_blocked" | "requirement_changed" | "invalid_installation"
                | "unknown_requirement" | "invalid_request" | "disk_space" | "nothing_to_download"
                | "unknown_component" | "no_ids" | "internal" | "io" | "panic" | "cancelled"
                | "hash_mismatch" | "size_mismatch" | "rate_limited" | "network" | "http_status" | "extract" | "proxy")
            {
                return json!({"code":model_code(&Value::String(code))}).to_string();
            }
        }
    }
    project_text(&mut text, Scope::Result, 0, false);
    text
}

impl crate::app::journal::Line {
    pub(in crate::app) fn project_content(&mut self) {
        let mut row = json!({
            "source": self.source, "tone": self.tone, "verb": self.verb,
            "kind": self.kind, "target": self.target, "text": self.text
        });
        row.as_object_mut().unwrap().append(&mut self.context);
        project(&mut row, Scope::Result, 0);
        for (key, field) in [
            ("source", &mut self.source), ("tone", &mut self.tone), ("verb", &mut self.verb),
            ("kind", &mut self.kind), ("target", &mut self.target), ("text", &mut self.text),
        ] {
            if let Value::String(clean) = row[key].take() {
                *field = clean;
            } else {
                field.clear();
            }
        }
    }
}

// A legacy envelope can itself contain serialized JSON. Decode before a preview or
// diagnostic can split it. Leave the original formatting alone if nothing was private.
fn project_text(text: &mut String, scope: Scope, depth: usize, envelope: bool) -> bool {
    let trimmed = text.trim_start();
    let start = if trimmed.starts_with(['{', '[', '"']) {
        text.len() - trimmed.len()
    } else if envelope {
        *text = "[private data omitted]".into();
        return true;
    } else if let Some(start) = text.find('{') {
        start
    } else {
        return false;
    };
    // A template token is not a serialized object. Keep looking after it:
    // a real envelope later in the same string must still be sanitized.
    let mut start = start;
    if !envelope {
        while let Some(rest) = text[start..].strip_prefix('{') {
            let Some((key, _)) = rest.split_once('}') else { break };
            if key.is_empty() || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
                break;
            }
            let end = start + key.len() + 2;
            let Some(next) = text[end..].find('{') else { return false };
            start = end + next;
        }
    }
    let body = &text[start..];
    match serde_json::from_str::<Value>(body) {
        Ok(mut decoded) if !envelope || decoded.is_object() || decoded.is_array() => {
            if !project(&mut decoded, scope, depth + 1) {
                return false;
            }
            text.truncate(start);
            text.push_str(&decoded.to_string());
        }
        _ if envelope || body.contains('{') && body.contains('"') => {
            text.truncate(start);
            text.push_str("[private data omitted]");
        }
        _ => return false,
    }
    true
}

fn project(value: &mut Value, scope: Scope, depth: usize) -> bool {
    // Embedded strings start fresh serde parsers; bound their combined nesting too.
    if depth > 128 {
        *value = Value::Null;
        return true;
    }
    let mut changed = false;
    match value {
        Value::Object(fields) => {
            // A character called "Grant" or "IPA" is not a service field.
            if scope == Scope::Names {
                for entry in fields.values_mut() {
                    if !entry.is_string() {
                        changed |= project(entry, Scope::Result, depth + 1);
                    }
                }
                return changed;
            }
            let tag = |key: &str| fields.get(key).and_then(Value::as_str);
            let private = ["kind", "type", "event", "stage", "changed", "verb", "topic"].iter().filter_map(|key| tag(key)).any(|kind| {
                let kind = field_name(kind);
                private_field(&kind) || matches!(kind.as_str(), "recording" | "referenceaudio" | "private" | "managed"
                    | "recordingstatus" | "sessionstatus" | "privatestatus" | "ipastatus" | "ownfragment")
            });
            let recording = matches!(tag("source"), Some("own" | "own-fragment" | "recording" | "private" | "managed"));
            let speech = tag("kind") != Some("listening")
                && (matches!(scope, Scope::Speech | Scope::Block) || tag("kind") == Some("speech") || fields.contains_key("chapters"));
            let block = scope == Scope::Block || speech && fields.contains_key("speaker") && fields.contains_key("text");
            let sensitive = fields.keys().any(|key| private_field(&field_name(key)));
            let service = fields.contains_key("stage") || fields.contains_key("progress") || fields.contains_key("status");
            let scope = match scope {
                Scope::Result | Scope::Speech | Scope::Block | Scope::Names => scope,
                _ if private || recording || service || fields.contains_key("error") || fields.contains_key("detail")
                    || matches!(tag("type").or_else(|| tag("kind")), Some("error" | "failure")) => Scope::Result,
                Scope::Annotation if tag("id").is_none() || !matches!(
                    fields.get("plan").and_then(|plan| plan["kind"].as_str()), Some("note" | "pause" | "tempo" | "reference")
                ) => Scope::Result,
                Scope::Signal if tag("fingerprint").is_none_or(str::is_empty) => Scope::Result,
                Scope::Decision if !matches!(tag("decision"), Some("accept" | "fix" | "dismiss" | "approve")) => Scope::Result,
                _ => scope,
            };
            let batch_result = if scope == Scope::BatchCall && fields.len() == 2 {
                match (tag("name"), fields.get("result")) {
                    (Some(name), Some(result)) if name != "studio_batch" => result_scope(Some(name), result),
                    _ => Scope::Result,
                }
            } else {
                Scope::Result
            };
            let plan_literal = match tag("kind") {
                Some("note") => Some("text"),
                Some("reference") => Some("block_id"),
                _ => None,
            };
            let untrusted = service && !speech && (sensitive || ["kind", "type", "event", "stage", "status"]
                .iter().any(|key| fields.get(*key).is_some_and(|v| v.is_object() || v.is_array())));
            if let Some(key) = fields.remove("or_key") {
                let set = key.as_str().is_some_and(|key| !key.trim().is_empty());
                fields.insert("or_key_set".into(), set.into());
                changed = true;
            }
            fields.retain(|key, child| {
                let name = field_name(key);
                let field = name.as_str();
                if private || recording || untrusted {
                    let public = match field {
                        "status" | "state" => matches!(child.as_str(), Some("ready" | "running" | "queued" | "pending"
                            | "done" | "error" | "failed" | "cancelled" | "abandoned" | "interrupted" | "idle")),
                        "rev" | "studiorev" | "n" => child.is_u64(),
                        "duration" => child.is_number(),
                        "active" => child.is_boolean() || child.is_u64(),
                        "source" => recording,
                        "pid" | "projectid" => child.as_str().is_some_and(crate::platform::workspace::is_pid),
                        "id" | "block" | "blockid" | "takeid" => child.is_u64() || child.as_str().is_some_and(|id| {
                            !id.is_empty() && id.len() <= 64 && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                        }),
                        _ => false,
                    };
                    if !public {
                        changed = true;
                        return false;
                    }
                }
                if private_field(field)
                    || matches!(field, "label" | "stage" | "target" | "path") && (child.is_object() || child.is_array())
                    || field == "progress" && !child.is_number()
                    || service && matches!(field, "audio" | "wav" | "pcm" | "proof" | "token" | "words" | "plan" | "recording")
                    || sensitive && matches!(field, "recording" | "transcript" | "transcripts" | "lease" | "confirmation"
                        | "label" | "stage" | "target" | "error" | "progress" | "path"
                        | "msg" | "detail" | "message" | "audio" | "pcm" | "wav" | "token" | "proof" | "hint")
                    || sensitive && !block && !speech && matches!(field, "text" | "name" | "newname" | "title" | "voice"
                        | "note" | "notes" | "file" | "mapping" | "params" | "prompt" | "data")
                    || service && matches!(field, "note" | "notes" | "mapping" | "hint" | "prompt")
                    || service && field == "error" && child.is_array()
                    || block && field == "note"
                    || matches!(field, "recording" | "recordings") && (child.is_object() || child.is_array())
                    || speech && matches!(field, "plan" | "plans" | "reference" | "recording" | "recordings"
                        | "transcript" | "transcripts" | "lease" | "confirmation"
                        | "audio" | "pcm" | "wav" | "path" | "words" | "rights" | "permissions" | "apply")
                {
                    changed = true;
                    return false;
                }
                let next = match field {
                    "cast" | "castengines" | "castparams" | "castfx" | "characters" | "langvoices" => Scope::Names,
                    "blocks" => Scope::Block,
                    "project" | "chapters" | "legacy" | "legacyjson" | "projectjson" => Scope::Speech,
                    _ if speech || block => Scope::Speech,
                    _ => Scope::Result,
                };
                let next = match (scope, key.as_str()) {
                    (Scope::Batch, "calls") => Scope::BatchCall,
                    (Scope::BatchCall, "result") => batch_result,
                    (Scope::Numerals, "blocks") | (Scope::Annotations, "invalid_ids") => Scope::Literals,
                    (Scope::Annotations, "annotations") | (Scope::Saved, "annotation") => Scope::Annotation,
                    (Scope::Annotation, "plan") => Scope::Plan,
                    (Scope::Review, "signals") => Scope::Signal,
                    (Scope::Signal, "decision") if child.is_object() => Scope::Decision,
                    _ => next,
                };
                if let Value::String(text) = child {
                    // A literal ID or author's prose can contain JSON followed by more text.
                    // Treating it as a broken diagnostic envelope can alias two different IDs.
                    if matches!((scope, key.as_str()),
                        (Scope::Deleted, "id") | (Scope::Annotation, "id" | "chapter" | "start_id" | "end_id")
                        | (Scope::Decision, "remark"))
                        || scope == Scope::Plan && plan_literal == Some(key.as_str())
                    {
                        return true;
                    }
                    if key == "proxy_url" {
                        let (url, _) = crate::engines::models::split_proxy_password(text);
                        changed |= *text != url;
                        *text = url;
                    } else if !(block && field == "text" || matches!(field, "speaker" | "find" | "say")) {
                        changed |= project_text(text, next, depth + 1, field.ends_with("json") || field == "legacy");
                    }
                } else {
                    changed |= project(child, next, depth + 1);
                }
                true
            });
        }
        Value::Array(items) => {
            for item in items {
                let item_scope = match scope {
                    Scope::BatchCall | Scope::Annotation | Scope::Signal if !item.is_object() => Scope::Result,
                    _ => scope,
                };
                changed |= project(item, item_scope, depth + 1);
            }
        }
        Value::String(text) if scope != Scope::Literals => changed |= project_text(text, scope, depth, false),
        _ => {}
    }
    changed
}

/// What an agent is answered: the parts it acts on, unless it asked for
/// every field with response_format detailed.
pub(super) fn shape(name: &str, args: &Value, value: Value) -> Value {
    let detailed = args.get("response_format").and_then(Value::as_str) == Some("detailed");
    match name {
        "url_probe" => compact_probe(value),
        "models_status" => compact_models(&value),
        "models_select" if args.get("id").is_some() => safe_settings(value),
        "models_select" => {
            let mut receipt = device_summary(&value);
            if args["mode"] == "plan" {
                receipt["mode"] = json!("plan");
            }
            receipt
        }
        "settings_get" => json!({
            "settings": safe_settings(value["selection"].clone()),
            "engine_capabilities": device_summary(&value["engine_capabilities"]),
            "choices": {
                "asr_engine": value["asr_engines"],
                "llama_ubatch": value["llama_ubatches"], "higgs_ref_secs": value["higgs_ref_secs_opts"],
                "local_backend": ["auto", "gpu", "vulkan", "cpu"], "tts_backend": ["auto", "gpu", "vulkan", "cpu"], "sep_backend": ["auto", "gpu", "vulkan", "cpu"], "diar_backend": ["auto", "gpu", "vulkan", "cpu"], "asr_backend": ["auto", "gpu", "vulkan", "cpu"],
            },
        }),
        "models_download" | "models_cancel_download" => {
            let mut answer = json!({});
            if let Some(paused) = value["paused"].as_bool() {
                answer["paused"] = paused.into();
            }
            if value["download"].is_object() {
                answer["download"] = compact_download(&value["download"]);
            } else if args.get("id").is_some() || name == "models_download" {
                return json!({"error":"Missing model download attempt"});
            }
            answer
        }
        _ if detailed => value,
        "jobs_list" => match job_rows(&value) {
            Ok(rows) => {
                let mut listed = json!({ "jobs": rows.iter().map(compact_job).collect::<Vec<_>>() });
                if !value["project_job"].is_null() {
                    listed["project_job"] = value["project_job"].clone();
                }
                listed
            }
            Err(problem) => json!({ "error": problem }),
        },
        "job_get" => compact_job(&value),
        "projects_list" => {
            let query = args.get("query").and_then(Value::as_str).unwrap_or_default().to_lowercase();
            let bound = |name: &str, end: bool| match args.get(name).and_then(Value::as_str) {
                Some(text) => moment(text, end).map(Some),
                None => Ok(None),
            };
            let (since, until) = match (bound("since", false), bound("until", true)) {
                (Ok(since), Ok(until)) => (since, until),
                (Err(problem), _) | (_, Err(problem)) => return json!({ "error": problem }),
            };
            let projects = value["projects"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|project| {
                    let edited = project["mtime"].as_i64().unwrap_or_default();
                    (query.is_empty() || project["name"].as_str().unwrap_or_default().to_lowercase().contains(&query))
                        && since.is_none_or(|since| edited >= since)
                        && until.is_none_or(|until| edited <= until)
                });
            Value::Array(projects.collect())
        }
        _ => value,
    }
}

/// A probe as an agent chooses from it, whatever response_format says: the preview picture's base64
/// is the window's, the automatic subtitles are only their languages, and no track names its file
/// formats, which the download picks itself.
pub(super) fn compact_probe(mut value: Value) -> Value {
    if let Value::Object(fields) = &mut value {
        fields.remove("thumbnail_data");
        fields.remove("thumbnail_error");
        if let Some(Value::Array(tracks)) = fields.get_mut("subtitles") {
            for track in tracks.iter_mut() {
                *track = json!({ "lang": track["lang"], "name": track["name"] });
            }
        }
        if let Some(Value::Array(tracks)) = fields.get_mut("auto_subtitles") {
            for track in tracks.iter_mut() {
                *track = track["lang"].take();
            }
        }
    }
    value
}

// ---------------------------------------------------------------- waiting

pub(super) async fn status_summary() -> Value {
    let (jobs, setup, by_link) = tokio::join!(fetch("/jobs"), fetch("/setup/status"), fetch("/url/fetches"));
    let mut summary = json!({});
    if let Some(role) = crate::speech::role_playing() {
        summary["live_role"] = role;
    }
    match jobs.and_then(|jobs| job_rows(&jobs)) {
        Ok(rows) => {
            let (done, working): (Vec<Value>, Vec<Value>) = rows.into_iter().partition(finished);
            summary["jobs"] = Value::Array(working.iter().map(compact_job).collect());
            summary["finished_jobs"] = Value::Array(done.iter().take(5).map(compact_job).collect());
        }
        Err(problem) => summary["jobs_error"] = problem.into(),
    }
    match setup {
        Ok(setup) => {
            if let Err(problem) = append_models(&mut summary, &setup) {
                summary["models_error"] = problem.into();
            }
        }
        Err(_) => summary["models_error"] = "Cannot read model download status".into(),
    }
    match by_link {
        Ok(listed) => {
            let rows = listed["fetches"].as_array().into_iter().flatten().map(fetch_row);
            let (done, working): (Vec<Value>, Vec<Value>) = rows.partition(finished);
            if let Some(jobs) = summary["jobs"].as_array_mut() {
                jobs.extend(working);
            }
            if let Some(ended) = summary["finished_jobs"].as_array_mut() {
                ended.extend(done.into_iter().take(3));
            }
        }
        Err(problem) => summary["url_downloads_error"] = problem.into(),
    }
    redact_generic(summary)
}

/// A download by link runs beside the job queue like the models download: it is shown and waited for as work of
/// kind download, and its result names the project it made.
pub(super) fn fetch_row(fetch: &Value) -> Value {
    let fetch = redact_generic(fetch.clone());
    let status = match fetch["status"].as_str() {
        Some("downloading") => "running",
        Some("completed") => "done",
        Some("failed") => "error",
        Some(other) => other,
        None => "unknown",
    };
    let pct = match (fetch["downloaded"].as_f64(), fetch["total"].as_f64()) {
        (Some(done), Some(total)) if total > 0.0 => Value::from((done / total * 100.0).min(100.0).round()),
        _ => Value::Null,
    };
    let mut row = json!({ "id": fetch["id"], "kind": "download", "pid": fetch["pid"], "status": status, "stage": fetch["phase"], "msg": fetch["title"], "pct": pct, "url": fetch["url"] });
    if fetch["status"] == "completed" {
        row["result"] = json!({ "project_id": fetch["pid"], "subs_imported": fetch["subsImported"] });
    }
    if !fetch["warning"].is_null() {
        row["warning"] = json!({ "code": fetch["warning"], "detail": fetch["warningDetail"] });
    }
    if !fetch["errorCode"].is_null() {
        row["error"] = json!({ "code": fetch["errorCode"], "detail": fetch["error"], "hint": fetch["hint"] });
    }
    row
}

pub(super) fn append_models(summary: &mut Value, setup: &Value) -> Result<(), String> {
    summary["models"] = compact_setup(setup);
    // active mirrors an item on queue-aware servers, even across slot handover.
    let items = if setup.get("queue").is_some() {
        queue_items(setup)?
    } else {
        std::slice::from_ref(&setup["active"])
    };
    if let Some(jobs) = summary["jobs"].as_array_mut() {
        jobs.extend(items.iter().filter_map(download_row));
    }
    Ok(())
}

fn download_row(job: &Value) -> Option<Value> {
    let status = match job["status"].as_str()? {
        "queued" => "queued",
        "downloading" => "running",
        _ => return None,
    };
    let job = compact_download(job);
    let pct = match (job["downloaded"].as_f64(), job["total"].as_f64()) {
        (Some(done), Some(total)) if total > 0.0 => Value::from((done / total * 100.0).min(100.0).round()),
        _ => Value::Null,
    };
    Some(json!({
        "id":job["id"], "attempt":job["attempt"], "position":job["position"], "kind":"download",
        "status":status, "stage":job["phase"], "pct":pct, "components":job["ids"],
        "requirement":job["requirement"], "waiting_seconds":job["waitingS"]
    }))
}

pub(super) fn download_step(setup: &Value, id: &str, attempt: &mut Option<u64>) -> Result<(bool, Value), String> {
    let item = queue_items(setup)?.iter()
        .filter(|item| item["id"] == id && attempt.is_none_or(|n| item["attempt"] == n))
        .max_by_key(|item| item["attempt"].as_u64())
        .ok_or("Unknown or missing model download attempt; check models_status")?;
    *attempt = item["attempt"].as_u64();
    let done = !matches!(item["status"].as_str(), Some("queued" | "downloading"));
    Ok((done, compact_download(item)))
}

/// The kinds of work a status summary still has running or waiting.
pub(super) fn busy(summary: &Value, until: &str) -> Result<Vec<String>, String> {
    if matches!(until, "idle" | "download") {
        if let Some(problem) = summary["models_error"].as_str() {
            return Err(problem.into());
        }
        if summary.get("url_downloads_error").is_some() {
            return Err("Cannot read downloads by link".into());
        }
    }
    if let Some(problem) = summary.get("jobs_error").and_then(Value::as_str) {
        return Err(format!("The studio's jobs cannot be read: {problem}"));
    }
    Ok(summary["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|job| job["kind"].as_str().unwrap_or("unknown").to_string())
        .collect())
}

/// The id of a download by link starts so; a job id is hex and never does.
pub(super) const DOWNLOAD_BY_LINK: &str = "url";

/// How long one wait holds a call: clients give up on a tool call after about
/// a minute, so a wait answers before that and the agent calls it again.
pub(super) const WAIT_DEFAULT: u64 = 30;
pub(super) const WAIT_LONGEST: u64 = 55;

pub(super) fn wait_download(args: &Value) -> Result<Option<&str>, String> {
    let Some(id) = args.get("download_id") else {
        if args.get("attempt").is_some() {
            return Err("attempt requires download_id".into());
        }
        return Ok(None);
    };
    if args.as_object().is_some_and(|fields| fields.keys().any(|key| !matches!(key.as_str(), "seconds" | "download_id" | "attempt")))
        || args.get("attempt").is_some_and(|n| !n.as_u64().is_some_and(|n| n > 0))
    {
        return Err("Use download_id with only a positive attempt and/or seconds".into());
    }
    let id = id.as_str().filter(|id| model_key(id)).ok_or("Invalid download_id")?;
    Ok(Some(id))
}

pub(super) fn wait_answer(done: bool, state: Value, expired: bool) -> Option<Value> {
    if done {
        Some(json!({ "done": true, "state": state }))
    } else if expired {
        Some(json!({ "done": false, "note": "still running or queued; call studio_wait again to keep waiting", "state": state }))
    } else {
        None
    }
}

/// Waits for a job or for one kind of work or everything, a slice at a time.
pub(super) async fn wait_for(args: &Value) -> Result<Value, String> {
    let seconds = args
        .get("seconds")
        .and_then(Value::as_u64)
        .unwrap_or(WAIT_DEFAULT)
        .clamp(2, WAIT_LONGEST);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    let job = args.get("job_id").and_then(Value::as_str).map(str::to_string);
    let download = wait_download(args)?;
    let mut attempt = args.get("attempt").and_then(Value::as_u64);
    let until = args.get("until").and_then(Value::as_str).unwrap_or("idle").to_string();
    loop {
        let (done, now) = match (download, &job) {
            (Some(id), _) => {
                let setup = fetch("/setup/status").await.map_err(|_| "Cannot read model download status")?;
                download_step(&setup, id, &mut attempt)?
            }
            (None, Some(job)) if job.starts_with(DOWNLOAD_BY_LINK) => {
                let state = fetch(&format!("/url/fetches/{}", segment(job))).await.map_err(|why| {
                    format!(
                        "No download by link {job} ({why}): its id is fetch.id of project_create_from_url; url_fetches_list shows them."
                    )
                })?;
                let row = fetch_row(&state);
                (finished(&row), row)
            }
            (None, Some(job)) => {
                let state = fetch(&format!("/jobs/{}", segment(job)))
                    .await
                    .map_err(|why| format!("No job {job} ({why}): use job_id for jobs or fetch.id of a link, download_id for a model attempt, or until for a kind of work."))?;
                if state.get("status").and_then(Value::as_str).is_none() {
                    return Err(format!("The job {job} has no status"));
                }
                (finished(&state), compact_job(&state))
            }
            (None, None) => {
                let summary = status_summary().await;
                let working = busy(&summary, &until)?;
                let done = if until == "idle" {
                    working.is_empty()
                } else {
                    !working.contains(&until)
                };
                (done, summary)
            }
        };
        if let Some(answer) = wait_answer(done, now, tokio::time::Instant::now() >= deadline) {
            return Ok(answer);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Tools whose route waits in the graphics card's queue: while a job runs they
/// would wait behind it for minutes, longer than a client holds a call.
pub(super) const QUEUED_BEHIND_JOBS: &[&str] = &["project_frame"];

pub(super) async fn graphics_card_free() -> Result<(), String> {
    let jobs = fetch("/jobs")
        .await
        .map_err(|why| format!("The studio's jobs cannot be read, so a frame could wait behind a render for minutes: {why}"))?;
    let working: Vec<String> = job_rows(&jobs)?.iter().filter(|job| !finished(job)).map(describe_job).collect();
    if working.is_empty() {
        return Ok(());
    }
    Err(format!(
        "The graphics card is busy: {}. A frame waits behind that work; call studio_wait until idle, then project_frame again.",
        working.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn authored_projection_route_model_and_batch_keep_literals() {
        let id = r#"cue{"n":1}-A"#;
        let other = "cue[private data omitted]";
        let remark = r#"Listen after {"beat":2} before deciding."#;
        let entry = json!({"id":id,"chapter":"ch","start_id":"a","end_id":"b",
            "plan":{"kind":"note","text":r#"Hold {"beat":2} then breathe."#}});
        let mut second = entry.clone();
        second["id"] = json!(other);
        let decision = json!({"decision":"approve","remark":remark});
        let mut calls = Vec::new();
        assert_eq!(annotations("text_spell_numerals")["readOnlyHint"], true);
        for (name, expected) in [
            ("text_spell_numerals", json!({"blocks":[r#"Say {name} "hello""#,r#"Say {name} "hello" two"#,null]})),
            ("text_spell_numerals", json!({"blocks":[r#"Hold {"beat":2} then breathe."#]})),
            ("project_director_annotations", json!({"revision":1,"annotations":[entry,second],"invalid_ids":[id,other]})),
            ("project_director_annotation_save", json!({"revision":1,"annotation":entry})),
            ("project_director_annotation_delete", json!({"revision":1,"id":id})),
            ("project_director_decision", json!({"revision":1,"fingerprint":"abc","decision":"approve","remark":remark})),
            ("project_director_review", json!({"revision":1,"signals":[{"fingerprint":"abc","decision":decision}]})),
        ] {
            let mut raw = expected.clone();
            raw["grants"] = json!(["PRIVATE-grant"]);
            if name == "project_director_annotation_save" {
                raw["annotation"]["session_key"] = json!("PRIVATE-key");
            }
            assert_eq!(redact(raw.clone()), expected);
            let api = Router::new().fallback(move || async move { Json(raw) });
            let answer = route_answer(api, get("/test".into()).unwrap(), name, &json!({}), |_| {}).await.unwrap();
            let Answer::Json(value) = answer.for_model() else { panic!("expected JSON") };
            assert_eq!(value, expected, "{name}");
            calls.push(json!({"name":name,"result":value}));
        }
        let batch = json!({"calls":calls});
        assert_eq!(redact(tool_result_copy("studio_batch", batch.clone())), batch);
    }

    #[tokio::test]
    async fn authored_projection_diagnostics_never_inherit_success_contracts() {
        let secret = r#"failure: {"session_key":"PRIVATE-key"} after"#;
        let fake = json!({"revision":1,"fingerprint":"abc","decision":"approve","remark":secret,
            "id":secret,"invalid_ids":[secret],"plan":{"kind":"note","text":secret},"blocks":[secret]});
        let name = "project_director_decision";
        let diagnostic = json!({"error":{"detail":fake},"detail":fake,"session_key":"PRIVATE-key"});
        assert!(!redact(fake.clone()).to_string().contains("PRIVATE"));
        assert!(!tool_result_copy(name, fake.clone()).to_string().contains("PRIVATE"));
        let mixed = json!({"calls":[
            {"name":name,"result":{"revision":1,"fingerprint":"abc","decision":"fix","remark":"ok","grants":["PRIVATE"]}},
            {"name":name,"error":fake},
            {"name":name,"result":diagnostic},
            {"name":"job_get","result":fake},
            {"name":"text_spell_numerals","result":{"blocks":[secret,{"detail":fake}]}},
            {"name":name,"result":fake,"error":"failed"}
        ]});
        let clean = tool_result_copy("studio_batch", mixed.clone());
        assert_eq!(clean["calls"][0]["result"]["remark"], "ok");
        assert!(!clean.to_string().contains("PRIVATE"));
        assert_eq!(redact(mixed), clean);
        assert_eq!(redact(clean.clone()), clean);
        let spoof = json!({"revision":1,"fingerprint":"abc","decision":"approve","remark":secret});
        let Answer::Window(window) = Answer::Window(spoof.clone()).for_model() else { panic!("expected window") };
        assert!(!window.to_string().contains("PRIVATE"));
        let mut line = crate::app::journal::Line::default();
        line.text = spoof.to_string();
        line.project_content();
        assert!(!line.text.contains("PRIVATE"));
        let api = Router::new().fallback(move || async move { (StatusCode::BAD_REQUEST, Json(spoof)) });
        let error = route_answer(api, get("/test".into()).unwrap(), name, &json!({}), |_| panic!("journaled failure"))
            .await.err().expect("HTTP failure");
        assert!(!error.contains("PRIVATE"));
    }

    #[test]
    fn own_fragment_redaction_hides_private_fields_in_selected_and_nested_takes() {
        let input = json!({
            "kind": "speech",
            "chapters": [{
                "id": "chapter",
                "blocks": [{
                    "id": "block",
                    "speaker": "Narrator",
                    "text": "Public line.",
                    "review": "approved",
                    "approved_take": 7,
                    "takes": [
                        {
                            "n": 7, "source": "own-fragment", "duration": 2.5,
                            "file": "PRIVATE-selected-file", "text": "PRIVATE-selected-text",
                            "cut": [0.25, 2.75],
                            "qc": {"timed": [["PRIVATE-selected-word", 0.5, 0.7]]}
                        },
                        {
                            "n": 8, "source": "own-fragment", "duration": 1.0,
                            "file": "PRIVATE-alternative-file", "text": "PRIVATE-alternative-text",
                            "recordingPath": "PRIVATE-alternative-path"
                        }
                    ]
                }]
            }],
            "history": [[
                {"n": 9, "source": "own-fragment", "duration": 0.5, "file": "PRIVATE-nested-file", "ref_text": "PRIVATE-nested-text"}
            ]]
        });

        let clean = redact(input);
        let serialized = clean.to_string();
        assert!(!serialized.contains("PRIVATE-"), "{serialized}");
        let takes = clean["chapters"][0]["blocks"][0]["takes"].as_array().unwrap();
        assert_eq!(takes[0], json!({"n": 7, "source": "own-fragment", "duration": 2.5}));
        assert_eq!(takes[1], json!({"n": 8, "source": "own-fragment", "duration": 1.0}));
        assert_eq!(clean["history"][0][0], json!({"n": 9, "source": "own-fragment", "duration": 0.5}));
    }
}


#[test]
fn template_token_does_not_hide_an_embedded_private_result() {
    let mut body = String::from(r#"Say {name} "hello" {"source":"own","text":"secret"}"#);
    assert!(project_text(&mut body, Scope::Result, 0, false));
    assert!(!body.contains("secret"));
}
