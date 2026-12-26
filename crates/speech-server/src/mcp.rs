//! MCP protocol adapter over the application's shared tools.

use std::io::{self, Write};

use axum::extract::RawQuery;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

mod profiles;

use crate::app::agent::{
    annotations, app_version, cut, guides, name_agent, resource, run_for_agent, seen, tools, Answer, LANGUAGES_URI, LIMIT, SKILL, SKILL_URI,
};

const STUDIO: &str = "Speech Studio";
const SERVER_NAME: &str = "speech-studio";
pub(crate) const TRANSPORT_LIMIT: usize = 64 * 1024 * 1024;
const CUT_MARKER: &str = "\n... (cut: see structuredContent)";
const MINIMAL_PREVIEW: &str = "... (cut)";

/// The protocol revisions the studio speaks: the stateless one, where every
/// request carries its version, and the handshake ones older clients open
/// with `initialize`.
const MODERN: &[&str] = &["2026-07-28"];
const LEGACY: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
/// How long a client may keep the tool list, the prompts and the resources:
/// they change only with the studio, but an update should show within minutes.
const LIST_TTL_MS: u64 = 300_000;
const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_VERSION: i64 = -32022;

fn server_info() -> Value {
    json!({ "name": SERVER_NAME, "title": STUDIO, "version": app_version() })
}

fn supported_versions() -> Vec<&'static str> {
    MODERN.iter().chain(LEGACY).copied().collect()
}

struct JsonBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl JsonBuffer {
    fn new(limit: usize) -> Self {
        Self { bytes: Vec::new(), limit }
    }

    fn encode(&mut self, value: &Value) -> serde_json::Result<()> {
        self.bytes.clear();
        serde_json::to_writer(self, value)
    }
}

impl Write for JsonBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let count = data.len().min(self.limit - self.bytes.len());
        // A closing quote after a large string must not double an almost-full buffer.
        if self.bytes.capacity() > self.limit / 2 && self.bytes.len() + count > self.bytes.capacity() {
            self.bytes.reserve_exact(self.limit - self.bytes.len());
        }
        self.bytes.extend_from_slice(&data[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn exceeds_limit(error: &serde_json::Error) -> bool {
    error.io_error_kind() == Some(io::ErrorKind::WriteZero)
}

fn rpc_response(status: StatusCode, mut envelope: Value) -> Response {
    let mut wire = JsonBuffer::new(TRANSPORT_LIMIT);
    let mut encoded = wire.encode(&envelope);
    if encoded.as_ref().is_err_and(exceeds_limit) && envelope["result"].get("structuredContent").is_some() {
        // Only the preview is expendable; the structured value is never split.
        envelope["result"]["content"][0]["text"] = MINIMAL_PREVIEW.into();
        encoded = wire.encode(&envelope);
    }
    if let Err(error) = encoded {
        let message = if exceeds_limit(&error) {
            "MCP response exceeds the 64 MiB transport limit. Request a smaller part.".into()
        } else {
            format!("Cannot encode MCP response: {error}")
        };
        let mut failure = json!({ "jsonrpc": "2.0", "error": { "code": -32603, "message": message } });
        failure["id"] = envelope["id"].take();
        drop(envelope);
        if wire.encode(&failure).is_err() {
            failure["id"] = Value::Null;
            return (status, Json(failure)).into_response();
        }
    }
    (status, [(header::CONTENT_TYPE, "application/json")], wire.bytes).into_response()
}

/// A complete result, signed with the server's identity.
fn rpc(id: Value, mut result: Value) -> Response {
    if let Some(fields) = result.as_object_mut() {
        fields.entry("resultType").or_insert_with(|| "complete".into());
        let meta = fields.entry("_meta").or_insert_with(|| json!({}));
        meta["io.modelcontextprotocol/serverInfo"] = server_info();
    }
    let mut envelope = json!({ "jsonrpc": "2.0" });
    envelope["id"] = id;
    envelope["result"] = result;
    rpc_response(StatusCode::OK, envelope)
}

fn rpc_error(id: Value, code: i64, message: String) -> Response {
    rpc_failure(StatusCode::OK, id, code, message, None)
}

fn rpc_failure(status: StatusCode, id: Value, code: i64, message: String, data: Option<Value>) -> Response {
    let mut envelope = json!({ "jsonrpc": "2.0", "error": { "code": code } });
    envelope["id"] = id;
    envelope["error"]["message"] = message.into();
    if let Some(data) = data {
        envelope["error"]["data"] = data;
    }
    rpc_response(status, envelope)
}

/// A header value, with the Base64 sentinel form decoded.
fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    use base64::Engine;
    let raw = headers.get(name)?.to_str().ok()?;
    match raw.strip_prefix("=?base64?").and_then(|inner| inner.strip_suffix("?=")) {
        Some(encoded) => base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok()),
        None => Some(raw.to_string()),
    }
}

/// Why a stateless request is refused, if it is: a version the studio does
/// not speak, or headers that do not say what its body says.
fn refused(headers: &HeaderMap, method: &str, params: &Value, version: &str) -> Option<(i64, String, Option<Value>)> {
    if !MODERN.contains(&version) {
        return Some((
            UNSUPPORTED_VERSION,
            "Unsupported protocol version".into(),
            Some(json!({ "supported": supported_versions(), "requested": version })),
        ));
    }
    let mismatch = |what: String| Some((HEADER_MISMATCH, format!("Header mismatch: {what}"), None));
    match header_value(headers, "mcp-protocol-version") {
        Some(value) if value == version => {}
        Some(value) => {
            return mismatch(format!(
                "MCP-Protocol-Version header value '{value}' does not match body value '{version}'"
            ))
        }
        None => return mismatch("the MCP-Protocol-Version header is missing".into()),
    }
    match header_value(headers, "mcp-method") {
        Some(value) if value == method => {}
        Some(value) => return mismatch(format!("Mcp-Method header value '{value}' does not match body value '{method}'")),
        None => return mismatch("the Mcp-Method header is missing".into()),
    }
    let named = match method {
        "tools/call" | "prompts/get" => params.get("name"),
        "resources/read" => params.get("uri"),
        _ => return None,
    }
    .and_then(Value::as_str)
    .unwrap_or_default();
    match header_value(headers, "mcp-name") {
        Some(value) if value == named => None,
        Some(value) => mismatch(format!("Mcp-Name header value '{value}' does not match body value '{named}'")),
        None => mismatch("the Mcp-Name header is missing".into()),
    }
}

/// A tool's answer: a text preview and the complete structured data.
fn tool_result(id: Value, text: String, structured: Option<Value>, error: bool) -> Response {
    let mut result = json!({ "content": [{ "type": "text" }], "isError": error });
    result["content"][0]["text"] = text.into();
    if let Some(structured) = structured.filter(|value| value.is_object() || value.is_array()) {
        result["structuredContent"] = structured;
    }
    rpc(id, result)
}

fn tool_json(id: Value, value: Value) -> Response {
    let structured = value.is_object() || value.is_array();
    // Scalar text goes through cut, which needs one complete character beyond LIMIT.
    let mut preview = JsonBuffer::new(if structured { LIMIT } else { LIMIT + 4 });
    let mut truncated = false;
    if let Err(error) = serde_json::to_writer_pretty(&mut preview, &value) {
        if !exceeds_limit(&error) {
            return rpc_error(id, -32603, format!("Cannot encode tool preview: {error}"));
        }
        truncated = true;
        if structured {
            preview.bytes.truncate(LIMIT - CUT_MARKER.len());
        }
        if let Err(error) = std::str::from_utf8(&preview.bytes) {
            preview.bytes.truncate(error.valid_up_to());
        }
    }
    let mut text = String::from_utf8(preview.bytes).expect("JSON preview ends on a UTF-8 boundary");
    if !structured {
        return tool_result(id, cut(text), None, false);
    }
    if truncated {
        text.push_str(CUT_MARKER);
    }
    tool_result(id, text, Some(value), false)
}

/// The window's answer as a tool's: a picture it took as an image the agent sees, text as text,
/// and anything else as structured content.
fn window_reply(id: Value, result: Value) -> Response {
    let mut content = Vec::new();
    if let Some(image) = result.get("image").and_then(Value::as_str) {
        let mime = result.get("mime").and_then(Value::as_str).unwrap_or("image/png");
        content.push(json!({ "type": "image", "data": image, "mimeType": mime }));
    }
    let text = match result.get("text").and_then(Value::as_str) {
        Some(text) => text.to_string(),
        None if result.is_null() || result.get("image").is_some() => "Done.".into(),
        None => serde_json::to_string_pretty(&result).unwrap_or_default(),
    };
    content.push(json!({ "type": "text", "text": cut(text) }));
    let mut answer = json!({ "content": content, "isError": false });
    if result.get("image").is_none() && result.get("text").is_none() && (result.is_object() || result.is_array()) {
        answer["structuredContent"] = result;
    }
    rpc(id, answer)
}

/// The name a tool shows the user: its words, the first capitalised.
fn tool_title(name: &str) -> String {
    let words = name.replace('_', " ");
    let mut letters = words.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

pub async fn handle(headers: HeaderMap, body: axum::body::Bytes) -> Response {
    handle_request(None, headers, body).await
}

pub(crate) async fn handle_http(RawQuery(query): RawQuery, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    match query {
        None => handle(headers, body).await,
        Some(query) => handle_request(Some(&query), headers, body).await,
    }
}

async fn handle_request(query: Option<&str>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    // origin_guard (на всём роутере) уже сверил Host и источник; второй проверки здесь нет, чтобы локальный
    // агент со своим Origin и телом application/json доходил до MCP.
    let Ok(mut message) = serde_json::from_slice::<Value>(&body) else {
        return rpc_failure(StatusCode::BAD_REQUEST, Value::Null, -32700, "Parse error".into(), None);
    };
    drop(body);
    let id = message.get_mut("id").map(Value::take);
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return rpc_failure(
            StatusCode::BAD_REQUEST,
            Value::Null,
            -32600,
            "Invalid request: one JSON-RPC request or notification per POST".into(),
            None,
        );
    };
    let profile = match profiles::select(query) {
        Ok(profile) => profile,
        Err(problem) => return rpc_failure(StatusCode::BAD_REQUEST, id.unwrap_or(Value::Null), -32602, problem.into(), None),
    };
    // a notification is only acknowledged
    let Some(id) = id else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = &message["params"];
    // A request of the stateless revision says its version in _meta and is
    // checked against its headers; one without it is of the handshake era.
    if let Some(version) = params.get("_meta").and_then(|meta| meta.get(META_VERSION)).and_then(Value::as_str) {
        if let Some((code, text, data)) = refused(&headers, method, params, version) {
            return rpc_failure(StatusCode::BAD_REQUEST, id, code, text, data);
        }
    }
    if method != "tools/call" {
        seen(method);
    }
    match method {
        "initialize" => {
            if let Some(name) = params
                .pointer("/clientInfo/name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty())
            {
                name_agent(name);
            }
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
            let protocol = LEGACY.iter().find(|version| **version == asked).copied().unwrap_or(LEGACY[0]);
            rpc(
                id,
                json!({
                    "protocolVersion": protocol,
                    "capabilities": { "tools": {}, "resources": {}, "prompts": {} },
                    "serverInfo": server_info(),
                    "instructions": profile.instructions(),
                }),
            )
        }
        "server/discover" => rpc(
            id,
            profile.cacheable(json!({
                "supportedVersions": supported_versions(),
                "capabilities": { "tools": {}, "resources": {}, "prompts": {} },
                "instructions": profile.instructions(),
            })),
        ),
        "ping" => rpc(id, json!({})),
        "resources/list" => {
            let mut list = vec![
                json!({ "uri": SKILL_URI, "name": "studio skill", "title": "How to drive the studio", "description": "How to drive Speech Studio: every tool by area, the ground rules, step-by-step recipes.", "mimeType": "text/markdown" }),
                json!({ "uri": LANGUAGES_URI, "name": "languages", "title": "Languages", "description": "The language codes a project is voiced or recognised in: lang.", "mimeType": "application/json" }),
            ];
            list.extend(profile.resources());
            rpc(id, profile.cacheable(json!({ "resources": list })))
        }
        "resources/templates/list" => rpc(id, profile.cacheable(json!({ "resourceTemplates": [] }))),
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or_default();
            match profile.read(uri) {
                Some((mime, text)) => rpc(
                    id,
                    profile.cacheable(json!({ "contents": [{ "uri": uri, "mimeType": mime, "text": text }] })),
                ),
                None => rpc_error(id, -32002, format!("Resource not found: {uri}")),
            }
        }
        "prompts/list" => {
            let mut list = vec![
                json!({ "name": "studio", "title": "Studio skill", "description": "Load the studio's skill: the tools, the ground rules and the recipes." }),
            ];
            list.extend(guides::prompts().into_iter().filter(|prompt| profile.has_prompt(prompt["name"].as_str().expect("prompt name"))));
            rpc(id, profile.cacheable(json!({ "prompts": list })))
        }
        "prompts/get" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
            let arguments = &params["arguments"];
            let text = match name {
                "studio" => Some(profile.skill()),
                other if profile.has_prompt(other) => guides::prompt(other, arguments),
                _ => None,
            };
            match text {
                Some(text) => rpc(
                    id,
                    json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": text } }] }),
                ),
                None => rpc_error(id, -32602, format!("Unknown prompt: {name}")),
            }
        }
        "tools/list" => {
            rpc(id, profile.cacheable(json!({ "tools": profile.list() })))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
            seen(name);
            let empty = json!({});
            let args = params.get("arguments").unwrap_or(&empty);
            let Some(tool) = tools().iter().find(|tool| tool.name == name && profile.includes(name)) else {
                return rpc_error(id, -32602, format!("Unknown tool: {name}; tools/list names them all."));
            };
            let answer = run_for_agent(tool, args).await;
            drop(message);
            match answer {
                Ok(Answer::Json(value)) => tool_json(id, value),
                Ok(Answer::Text(text)) => tool_result(id, text, None, false),
                Ok(Answer::Image { data, mime, text }) => rpc(
                    id,
                    json!({ "content": [{ "type": "image", "data": data, "mimeType": mime }, { "type": "text", "text": text }], "isError": false }),
                ),
                Ok(Answer::Window(result)) => window_reply(id, result),
                Err(problem) => tool_result(id, problem, None, true),
            }
        }
        _ => rpc_failure(StatusCode::NOT_FOUND, id, -32601, format!("Method not found: {method}"), None),
    }
}

/// What an agent is told when it connects.
const INSTRUCTIONS: &str = "You drive Speech Studio on this computer: it voices text (Speech) and recognises speech and checks a voicing (Listening). Every tool runs the same code as a control of the studio, through the routes its window calls, and every change to projects, recordings, voices, models, keys and settings is written into its activity journal. Start with studio_status. Long work - voicing, export, recognition, downloads and link fetches - is a job: start it, then studio_wait with its job_id instead of polling. Look ids up instead of guessing them: voices_list, models_status, projects_list, url_fetches_list. Files on this computer are passed by path, and a sound a tool answers comes back as a file path. Before writing text for an engine read studio_guide: tags (each engine reads its own), podcast, audiobook. To work in front of the user, use the ui_* tools (ui_navigate opens speech or listening), editor_* for the open project and player_* to play it to the user; they need the window open, the rest works without it. studio_batch runs several tools in one call. The whole guide is the resource studio://skill (prompt 'studio'); prompts write_podcast and make_audiobook start those tasks.";

#[cfg(test)]
pub(crate) static LARGE_BODY_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// The installed in-process API and the window bridge live for the entire process.
#[cfg(test)]
pub(crate) fn isolated_test(name: &str) -> bool {
    const CHILD: &str = "SPEECH_TOOL_TEST_CHILD";
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, name)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body, Bytes};
    use axum::http::Request;
    use axum::routing::post;
    use axum::Router;
    use tower::ServiceExt;

    fn mcp_router() -> Router {
        Router::new().route("/mcp", post(handle_http).layer(axum::extract::DefaultBodyLimit::max(TRANSPORT_LIMIT)))
    }

    #[tokio::test]
    async fn project_and_window_privacy_precedes_both_mcp_representations() {
        if !isolated_test("mcp::tests::project_and_window_privacy_precedes_both_mcp_representations") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let dir = state.workspace.join("wire");
        std::fs::create_dir_all(&dir).unwrap();
        let mut book = serde_json::to_value(crate::speech::from_text("Grant", "IPA is a word.", "Reader")).unwrap();
        let block = &mut book["chapters"][0]["blocks"][0];
        block["word_notes"] = json!([{"quote":"IPA","note":"closed-word","marker":"blue"}]);
        block["own_ref"] = json!({"text":"closed-transcript","file":"closed-path.wav","whole":true});
        let legacy = json!({
            "readingRevisions":[{"future":"closed-history"}],"performance":{"unknown":"closed-performance"},
            "_managed_takes":["closed-managed"],"nested":[{"session_key":"closed-session","nonce":"closed-nonce",
            "apply_grant":"closed-grant","listening_proof":"closed-proof","wordNotes":["closed-note"],
            "manner_note":"closed-manner","ipa":"closed-ipa","workingPlan":"closed-plan",
            "reference_text":"closed-reference","refWords":"closed-words","audio_path":"closed-audio"}],
            "id":"public-id","status":"ready"
        });
        book["settings"]["cloud_values"] = json!({"legacy_json":legacy.to_string()});
        let file = dir.join("project.json");
        let original = serde_json::to_vec(&book).unwrap();
        std::fs::write(&file, &original).unwrap();
        let app = crate::build_router(state);
        let local = |path: &str| Request::get(path).header(header::HOST, "127.0.0.1").body(Body::empty()).unwrap();
        let response = app.clone().oneshot(local("/projects/wire")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let raw = std::str::from_utf8(&bytes).unwrap();
        for marker in ["closed-word", "closed-transcript", "closed-path", "closed-performance", "closed-history"] {
            assert!(raw.contains(marker), "{marker}");
        }
        for detailed in [false, true] {
            let mut args = json!({"pid":"wire","caller":"window"});
            if detailed {
                args["response_format"] = "detailed".into();
            }
            let params = json!({"name":"project_get","arguments":args});
            let answer = profile_request("/mcp?profile=audiobook", "tools/call", params, detailed, StatusCode::OK).await;
            assert!(!answer.to_string().contains("closed-"), "{answer}");
            let result = &answer["result"];
            let copy = &result["structuredContent"];
            assert_eq!(copy["_studio_rev"], 0);
            assert_eq!(copy["name"], "Grant");
            assert_eq!(copy["chapters"][0]["blocks"][0]["text"], "IPA is a word.");
            assert_eq!(serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(), *copy);
            assert!(copy.to_string().contains("public-id"));
        }
        let batch = request("tools/call", json!({"name":"studio_batch","arguments":{"calls":[
            {"name":"project_get","arguments":{"pid":"wire"}},
            {"name":"project_update","arguments":{"pid":"wire","base_rev":4,"project":book}}
        ]}})).await;
        assert!(!batch.to_string().contains("closed-"));
        let calls = &batch["result"]["structuredContent"]["calls"];
        assert_eq!(calls[0]["result"]["_studio_rev"], 0);
        assert!(calls[1]["error"].as_str().unwrap().contains("project_changed"));
        assert_eq!(std::fs::read(&file).unwrap(), original);

        let saved = request("tools/call", json!({"name":"project_update","arguments":{
            "pid":"wire","base_rev":0,"project":book
        }})).await;
        assert!(!saved.to_string().contains("closed-"), "{saved}");
        assert_eq!(saved["result"]["structuredContent"]["_studio_rev"], 1, "{saved}");
        let disk: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(disk["settings"]["cloud_values"], book["settings"]["cloud_values"]);
        assert_eq!(disk["chapters"][0]["blocks"][0]["own_ref"], book["chapters"][0]["blocks"][0]["own_ref"]);

        let mut events = app.clone().oneshot(local("/mcp/window")).await.unwrap().into_body().into_data_stream();
        use futures_util::StreamExt;
        events.next().await.unwrap().unwrap();
        for window in [json!({"project":legacy}), json!({"text":legacy.to_string()})] {
            let call = request("tools/call", json!({"name":"editor_state"}));
            let page = async {
                let command = loop {
                    let chunk = events.next().await.unwrap().unwrap();
                    let event = std::str::from_utf8(&chunk).unwrap().trim().trim_start_matches("data:").trim();
                    let value: Value = serde_json::from_str(event).unwrap();
                    if value.get("command").is_some() {
                        break value;
                    }
                };
                let reply = json!({"id":command["id"],"result":window});
                let post = Request::post("/mcp/window/result").header(header::HOST, "127.0.0.1")
                    .header(header::CONTENT_TYPE, "application/json").body(Body::from(reply.to_string())).unwrap();
                assert_eq!(app.clone().oneshot(post).await.unwrap().status(), StatusCode::NO_CONTENT);
            };
            let (answer, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async { tokio::join!(call, page) }).await.unwrap();
            assert!(!answer.to_string().contains("closed-"), "{answer}");
            assert!(answer["result"]["content"][0]["text"].as_str().unwrap().contains("public-id"));
            if window.get("project").is_some() {
                assert_eq!(answer["result"]["structuredContent"]["project"]["status"], "ready");
            }
        }
    }

    async fn profile_request(path: &str, method: &str, mut params: Value, modern: bool, status: StatusCode) -> Value {
        let mut request = Request::post(path).header(header::CONTENT_TYPE, "application/json");
        if modern {
            params["_meta"][META_VERSION] = MODERN[0].into();
            request = request.header("mcp-protocol-version", MODERN[0]).header("mcp-method", method);
            if let Some(name) = params["name"].as_str().or_else(|| params["uri"].as_str()) {
                request = request.header("mcp-name", name);
            }
        }
        let body = json!({"jsonrpc":"2.0","id":23,"method":method,"params":params});
        let response = mcp_router().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        assert_eq!(response.status(), status, "{path} {method}");
        let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), TRANSPORT_LIMIT).await.unwrap()).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], 23);
        reply
    }

    #[tokio::test]
    async fn profile_presets_measure_actual_discovery_and_shared_tool_schemas() {
        let presets = request("resources/read", json!({"uri":"studio://presets"})).await;
        let content = &presets["result"]["contents"][0];
        assert_eq!(content["mimeType"], "application/json");
        let index: Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
        let entries = index["profiles"].as_array().unwrap();
        assert_eq!(entries.len(), 6);
        let default = request("tools/list", json!({})).await;
        for (id, min_kib, max_kib) in [
            ("full", 0, 0), ("live", 2, 3), ("audiobook", 8, 10),
            ("transcription", 6, 8), ("voice-lab", 4, 5), ("podcast", 6, 8),
        ] {
            let entry = entries.iter().find(|entry| entry["id"] == id).unwrap();
            let path = format!("/mcp?profile={id}");
            let uri = format!("studio://skill/{id}");
            let ok = StatusCode::OK;
            let init = profile_request(&path, "initialize", json!({"protocolVersion":LEGACY[1]}), false, ok).await;
            assert_eq!(init["result"]["protocolVersion"], LEGACY[1]);
            let discover = profile_request(&path, "server/discover", json!({}), true, ok).await;
            let instructions = discover["result"]["instructions"].as_str().unwrap();
            assert_eq!(init["result"]["instructions"], instructions);
            assert!(instructions.contains(&uri));
            let listed = profile_request(&path, "tools/list", json!({}), true, ok).await;
            let list = listed["result"]["tools"].as_array().unwrap();
            let names: Vec<_> = list.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
            let schema_bytes = serde_json::to_vec(list).unwrap().len();
            writeln!(io::stderr().lock(), "{id}: instructions={} schemas={schema_bytes}", instructions.len()).unwrap();
            assert_eq!(entry["instruction_bytes"], instructions.len());
            assert_eq!(entry["schema_bytes"], schema_bytes);
            assert_eq!(entry["tools"], json!(names));
            for item in list {
                let tool = tools().iter().find(|tool| item["name"] == tool.name).unwrap();
                assert_eq!(item["inputSchema"], (tool.schema)());
                assert_eq!(item["annotations"], annotations(tool.name));
                assert_eq!(item["description"], tool.description);
            }
            let prompt = profile_request(&path, "prompts/get", json!({"name":"studio"}), true, ok).await;
            let read = profile_request(&path, "resources/read", json!({"uri":uri}), false, ok).await;
            let expected = if id == "full" { SKILL } else { instructions };
            assert_eq!(prompt["result"]["messages"][0]["content"]["text"], expected);
            assert_eq!(read["result"]["contents"][0]["text"], expected);
            if id == "full" {
                assert_eq!(listed["result"], default["result"]);
                assert_eq!(list.len(), tools().len());
                assert!(names.contains(&"studio_batch"));
                assert_eq!(listed["result"]["ttlMs"], LIST_TTL_MS);
                assert_eq!(listed["result"]["cacheScope"], "public");
            } else {
                assert!((min_kib * 1024..=max_kib * 1024).contains(&instructions.len()), "{id}");
                assert!(!names.contains(&"studio_batch"));
                for reply in [&discover, &listed, &read] {
                    assert!(reply["result"].get("cacheScope").is_none());
                    assert!(reply["result"].get("ttlMs").is_none());
                }
                for word in instructions.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                    if tools().iter().any(|tool| word == tool.name) {
                        assert!(names.contains(&word), "{id} recommends {word}");
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn concurrent_profiles_are_request_local_and_reject_hidden_calls() {
        let live = "/mcp?profile=live";
        let book = "/mcp?profile=audiobook";
        let ok = StatusCode::OK;
        let client = json!({"clientInfo":{"name":"same client"}});
        let (first, second) = tokio::join!(
            profile_request(live, "initialize", client.clone(), false, ok),
            profile_request(book, "initialize", client, false, ok),
        );
        let instructions = first["result"]["instructions"].as_str().unwrap();
        for absent in ["speak_text", "voice_listen", "microphone", "studio_batch"] {
            assert!(!instructions.contains(absent));
        }
        assert!(second["result"]["instructions"].as_str().unwrap().contains("project_cast_characters"));
        let (spoken, written) = tokio::join!(
            profile_request(live, "tools/list", json!({}), false, ok),
            profile_request(book, "tools/list", json!({}), true, ok),
        );
        let expected = [
            "studio_status", "say_voice", "say_voice_set", "voices_list", "engines_list", "say_start",
            "say_text", "say_state", "say_stop", "say_continue", "voice_floor", "say_silence",
        ];
        let list = spoken["result"]["tools"].as_array().unwrap();
        assert_eq!(list.len(), expected.len());
        for name in expected {
            assert!(list.iter().any(|item| item["name"] == name), "{name}");
        }
        let book_tools = written["result"]["tools"].as_array().unwrap();
        assert!(book_tools.iter().any(|item| item["name"] == "book_preview"));
        assert!(!book_tools.iter().any(|item| item["name"] == "say_start"));
        for name in ["speak_text", "studio_batch", "studio_guide"] {
            let args = json!({"name":name,"arguments":{"topic":"tags","calls":[{"name":"studio_guide","arguments":{"topic":"tags"}}]}});
            let denied = profile_request(live, "tools/call", args, true, ok).await;
            assert_eq!(denied["error"]["code"], -32602);
            assert!(denied["error"]["message"].as_str().unwrap().starts_with("Unknown tool:"));
        }
        let full = profile_request("/mcp", "tools/list", json!({}), true, ok).await;
        assert_eq!(full["result"]["tools"].as_array().unwrap().len(), tools().len());
        let skill = profile_request(live, "resources/read", json!({"uri":SKILL_URI}), true, ok).await;
        assert_eq!(skill["result"]["contents"][0]["text"], SKILL);
    }

    #[tokio::test]
    async fn profile_prompts_and_guides_match_the_selected_task() {
        for id in ["full", "live", "audiobook", "transcription", "voice-lab", "podcast"] {
            let path = format!("/mcp?profile={id}");
            let ok = StatusCode::OK;
            let prompts = profile_request(&path, "prompts/list", json!({}), false, ok).await;
            let resources = profile_request(&path, "resources/list", json!({}), true, ok).await;
            let has_prompt = |name: &str| prompts["result"]["prompts"].as_array().unwrap().iter().any(|p| p["name"] == name);
            let has_resource = |uri: &str| resources["result"]["resources"].as_array().unwrap().iter().any(|r| r["uri"] == uri);
            assert!(has_prompt("studio"));
            assert!(has_resource("studio://presets"));
            assert!(has_resource(&format!("studio://skill/{id}")));
            assert_eq!(has_resource("studio://guide/tags"), matches!(id, "full" | "audiobook" | "podcast"));
            for (task, prompt) in [("podcast", "write_podcast"), ("audiobook", "make_audiobook")] {
                let enabled = id == "full" || id == task;
                let uri = format!("studio://guide/{task}");
                assert_eq!(has_prompt(prompt), enabled);
                assert_eq!(has_resource(&uri), enabled);
                let get = profile_request(&path, "prompts/get", json!({"name":prompt}), true, ok).await;
                let read = profile_request(&path, "resources/read", json!({"uri":uri}), true, ok).await;
                if enabled {
                    let guide = guides::guide(task).unwrap();
                    assert_eq!(read["result"]["contents"][0]["text"], guide);
                    assert!(get["result"]["messages"][0]["content"]["text"].as_str().unwrap().starts_with(&guide));
                } else {
                    assert_eq!(get["error"]["code"], -32602);
                    assert_eq!(read["error"]["code"], -32002);
                }
            }
        }
    }

    #[tokio::test]
    async fn invalid_profile_never_selects_full() {
        for query in [
            "profile", "profile=", "profile=unknown", "profile=live&profile=live", "profile=full&%70rofile=live",
            "profile=%", "profile=%GG", "profile=%FF", "profile=%2Ftmp", "profile=%7B%7D", "profile[]=live",
        ] {
            let path = format!("/mcp?{query}");
            let reply = profile_request(&path, "tools/list", json!({}), false, StatusCode::BAD_REQUEST).await;
            assert_eq!(reply["error"]["code"], -32602, "{query}");
            assert!(reply.get("result").is_none());
        }
    }

    #[tokio::test]
    async fn assembled_profile_route_keeps_guard_headers_and_body_limit() {
        let _guard = LARGE_BODY_TEST.lock().await;
        let root = tempfile::tempdir().unwrap();
        let api = crate::build_router(crate::AppState::new(root.path()));
        let post = |host: &str, origin: &str, mime: &str| {
            Request::post("/mcp?profile=live")
                .header(header::HOST, host)
                .header(header::ORIGIN, origin)
                .header(header::CONTENT_TYPE, mime)
        };
        let host = "127.0.0.1:8797";
        let local = "http://localhost:5173";
        let foreign = "https://example.org";
        for rejected in [post("example.org", local, "application/json"), post(host, foreign, "text/plain")] {
            let req = rejected.header("x-project-rev", "1").header("x-dictionary-rev", "1").body(Body::empty()).unwrap();
            assert_eq!(api.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        let body = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string();
        for origin in [local, foreign] {
            let req = post(host, origin, "application/json").body(Body::from(body.clone())).unwrap();
            let response = api.clone().oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            if origin == local {
                let exposed = response.headers()[header::ACCESS_CONTROL_EXPOSE_HEADERS].to_str().unwrap();
                assert!(exposed.contains("x-project-rev") && exposed.contains("x-dictionary-rev"));
            }
            let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
            assert_eq!(reply["result"]["tools"].as_array().unwrap().len(), 12);
        }
        let mut call = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"say_state"}});
        call["params"]["_meta"][META_VERSION] = MODERN[0].into();
        let req = post(host, local, "application/json")
            .header("mcp-method", "tools/call")
            .header("mcp-protocol-version", MODERN[0])
            .header("mcp-name", "say_stop")
            .body(Body::from(call.to_string())).unwrap();
        let response = api.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let failure: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(failure["error"]["code"], HEADER_MISMATCH);

        let mut oversized = body.into_bytes();
        oversized.resize(64 * 1024 * 1024 + 1, b' ');
        let req = post(host, local, "application/json").body(Body::from(oversized)).unwrap();
        assert_eq!(api.oneshot(req).await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn mcp_post_limits_the_actual_body_before_dispatch() {
        let _guard = LARGE_BODY_TEST.lock().await;
        let api = mcp_router();
        let limit = 64 * 1024 * 1024;
        let notification = |size| {
            let mut bytes = Vec::with_capacity(size);
            bytes.extend_from_slice(br#"{"jsonrpc":"2.0","method":"notifications/initialized","params":{"padding":""#);
            bytes.resize(size - 3, b'x');
            bytes.extend_from_slice(br#""}}"#);
            bytes
        };
        for size in [limit - 1, limit, limit + 1] {
            let request = Request::post("/mcp")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, size)
                .body(Body::from(notification(size)))
                .unwrap();
            let response = api.clone().oneshot(request).await.unwrap();
            let expected = if size > limit { StatusCode::PAYLOAD_TOO_LARGE } else { StatusCode::ACCEPTED };
            assert_eq!(response.status(), expected, "{size} bytes");
            let body = to_bytes(response.into_body(), 1024).await.unwrap();
            if size <= limit {
                assert!(body.is_empty());
            }
        }

        let chunks = [Ok::<_, io::Error>(Bytes::from(notification(limit))), Ok(Bytes::from_static(b" "))];
        let request = Request::post("/mcp")
            .header(header::TRANSFER_ENCODING, "chunked")
            .body(Body::from_stream(futures_util::stream::iter(chunks)))
            .unwrap();
        assert!(!request.headers().contains_key(header::CONTENT_LENGTH));
        let response = api.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        to_bytes(response.into_body(), 1024).await.unwrap();
    }

    #[tokio::test]
    async fn mcp_post_preserves_handshake_and_stateless_version_checks() {
        let api = mcp_router();
        for (version, method_header, expected) in [
            (None, "ping", None),
            (Some(MODERN[0]), "ping", None),
            (Some(MODERN[0]), "tools/list", Some(HEADER_MISMATCH)),
            (Some(LEGACY[0]), "ping", Some(UNSUPPORTED_VERSION)),
        ] {
            let mut message = json!({"jsonrpc":"2.0","id":17,"method":"ping"});
            let mut request = Request::post("/mcp");
            if let Some(version) = version {
                message["params"]["_meta"][META_VERSION] = version.into();
                request = request.header("mcp-protocol-version", version).header("mcp-method", method_header);
            }
            let response = api.clone().oneshot(request.body(Body::from(message.to_string())).unwrap()).await.unwrap();
            let status = response.status();
            let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
            assert_eq!(reply["id"], 17);
            if let Some(code) = expected {
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(reply["error"]["code"], code);
            } else {
                assert_eq!(status, StatusCode::OK);
                assert_eq!(reply["result"]["resultType"], "complete");
            }
        }
    }

    #[tokio::test]
    async fn short_json_and_primitives_keep_their_pretty_text() {
        for value in [
            json!({"rev":12,"items":[1,2]}),
            json!("text"),
            Value::String("界".repeat(LIMIT)),
            json!(42),
            json!(false),
            Value::Null,
        ] {
            let response = tool_json(json!(5), value.clone());
            let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
            let result = &reply["result"];
            assert_eq!(result["content"][0]["text"], cut(serde_json::to_string_pretty(&value).unwrap()));
            assert_eq!(result.get("structuredContent"), value.as_object().map(|_| &value));
        }
    }

    #[tokio::test]
    async fn preview_cuts_only_text_not_unicode_revisions_or_array_tails() {
        let page = json!({"items":[{"text":"界\"\\\n".repeat(12_000)}],"rev":"rev-17"});
        let rows = Value::Array((0..10_000).map(|index| json!({"index":index})).collect());
        for value in [page, rows] {
            let response = tool_json(json!(6), value.clone());
            let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
            let result = &reply["result"];
            let preview = result["content"][0]["text"].as_str().unwrap();
            assert!(preview.len() <= LIMIT);
            let prefix = preview.strip_suffix(CUT_MARKER).unwrap();
            assert!(serde_json::to_string_pretty(&value).unwrap().starts_with(prefix));
            assert_eq!(result["structuredContent"], value);
            assert_eq!(result["isError"], false);
        }
    }

    #[tokio::test]
    async fn wire_limit_includes_the_minimal_preview_and_rpc_metadata() {
        let _guard = LARGE_BODY_TEST.lock().await;
        let minimal = tool_result(json!(9), MINIMAL_PREVIEW.into(), Some(json!({"data":"","rev":37})), false);
        let overhead = to_bytes(minimal.into_body(), 4096).await.unwrap().len();
        let available = 64 * 1024 * 1024 - overhead;
        for size in [available, available + 1] {
            let mut value = json!({"rev":37});
            value["data"] = Value::String("x".repeat(size));
            let response = tool_json(json!(9), value);
            let bytes = to_bytes(response.into_body(), TRANSPORT_LIMIT).await.unwrap();
            if size == available {
                assert_eq!(bytes.len(), TRANSPORT_LIMIT);
                let body = std::str::from_utf8(&bytes).unwrap();
                assert!(body.contains(MINIMAL_PREVIEW));
                assert!(body.contains("\"rev\":37"));
            } else {
                assert!(bytes.len() < 1024);
                let failure: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(failure["id"], 9);
                assert_eq!(failure["error"]["code"], -32603);
                assert!(failure["error"]["message"].as_str().unwrap().contains("64 MiB"));
                assert!(failure.get("result").is_none());
            }
        }
    }

    async fn request(method: &str, params: Value) -> Value {
        let body = json!({"jsonrpc":"2.0","id":7,"method":method,"params":params});
        let response = handle(HeaderMap::new(), body.to_string().into()).await;
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1 << 22).await.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn mcp_and_chat_use_the_same_catalog_and_executor() {
        let listed = request("tools/list", json!({})).await;
        let list = listed["result"]["tools"].as_array().unwrap();
        assert_eq!(list.len(), tools().len());
        for chat in crate::app::agent::chat_tools() {
            let tool = list.iter().find(|tool| tool["name"] == chat["function"]["name"]).unwrap();
            assert_eq!(tool["inputSchema"], chat["function"]["parameters"]);
            assert_eq!(tool["description"], chat["function"]["description"]);
        }
        let args = json!({"topic":"tags"});
        let called = request("tools/call", json!({"name":"studio_guide","arguments":args})).await;
        let chat = crate::app::agent::chat_call("studio_guide", &args).await.unwrap();
        assert_eq!(called["id"], 7);
        assert_eq!(called["result"]["isError"], false);
        assert_eq!(called["result"]["content"][0]["text"], chat.text);
        assert!(called["result"]["_meta"]["io.modelcontextprotocol/serverInfo"].is_object());
        assert!(crate::app::agent::chat_call("assistant_chat", &json!({})).await.is_err());
        let failed = request("tools/call", json!({"name":"studio_guide","arguments":{"topic":"missing"}})).await;
        assert_eq!(failed["result"]["isError"], true);
    }

    #[tokio::test]
    async fn discovery_resources_and_window_images_keep_the_protocol_envelope() {
        let init = request("initialize", json!({"protocolVersion":"2025-11-25"})).await;
        assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
        let skill = request("resources/read", json!({"uri":SKILL_URI})).await;
        assert_eq!(skill["result"]["contents"][0]["text"], SKILL);
        let unknown = request("tools/call", json!({"name":"unknown"})).await;
        assert_eq!(unknown["error"]["code"], -32602);
        let response = window_reply(json!(8), json!({"image":"YWJj","mime":"image/jpeg","text":"Screen"}));
        let image: Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
        assert_eq!(
            image["result"]["content"][0],
            json!({"type":"image","data":"YWJj","mimeType":"image/jpeg"})
        );
        assert_eq!(image["result"]["content"][1]["text"], "Screen");
    }
}
