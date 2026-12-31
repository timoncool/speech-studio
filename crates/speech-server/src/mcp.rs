//! MCP protocol adapter over the application's shared tools.

use std::io::{self, Write};

use axum::extract::RawQuery;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

pub(crate) mod profiles;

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
    handle_request(None, None, headers, body).await
}

tokio::task_local! {
    pub(crate) static PRONUNCIATION_STATE: crate::AppState;
    pub(crate) static PROJECT_READ: bool;
}

pub(crate) async fn handle_http(
    RawQuery(query): RawQuery,
    root: Option<axum::Extension<profiles::Root>>,
    state: Option<axum::Extension<crate::AppState>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if root.is_none() && query.is_none() {
        return handle(headers, body).await;
    }
    let request = handle_request(root.map(|axum::Extension(root)| root), query.as_deref(), headers, body);
    match state {
        Some(axum::Extension(state)) => PRONUNCIATION_STATE.scope(state, request).await,
        None => request.await,
    }
}

async fn handle_request(root: Option<profiles::Root>, query: Option<&str>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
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
    let performance_root = root.as_ref().map(|root| root.0.clone());
    let snapshot = match profiles::load(root).await {
        Ok(snapshot) => snapshot,
        Err(problem) => return rpc_error(id.unwrap_or(Value::Null), -32603, problem.into()),
    };
    let profile = match snapshot.select(query) {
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
            match profile.read(uri, &snapshot) {
                Some((mime, text)) => rpc(
                    id,
                    profile.resource_result(uri, json!({ "contents": [{ "uri": uri, "mimeType": mime, "text": text }] })),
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
            let mut clients = headers.get_all("x-speech-client").iter();
            let client = clients.next().and_then(|v| v.to_str().ok())
                .and_then(|raw| uuid::Uuid::parse_str(raw).ok().filter(|id|
                    id.to_string() == raw && id.get_version_num() == 4 && id.get_variant() == uuid::Variant::RFC4122))
                .filter(|_| clients.next().is_none());
            let answer = crate::speech::acting_api::CLIENT.scope(
                (performance_root, client), PROJECT_READ.scope(profile.includes("project_get"), run_for_agent(tool, args))
            ).await;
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
const INSTRUCTIONS: &str = "You drive Speech Studio on this computer: it voices text (Speech) and recognises speech and checks a voicing (Listening). Every tool runs the same code as a control of the studio, through the routes its window calls, and every change to projects, recordings, voices, models, keys and settings is written into its activity journal. Start with studio_status. Long work - voicing, export, recognition, downloads and link fetches - is a job: start it, then studio_wait with its job_id instead of polling. Look ids up instead of guessing them: voices_list, models_status, projects_list, url_fetches_list. Files on this computer are passed by path, and a sound a tool answers comes back as a file path. Read studio_guide before writing: tags, higgs, stress, ipa, podcast, audiobook. For troubleshooting and voice transfer start at studio://guide/index-en (also ru, es, fr, pt, zh; Russian voiceover FAQ fallback: RU-only). To work in front of the user, use the ui_* tools (ui_navigate opens speech or listening), editor_* for the open project and player_* to play it to the user; they need the window open, the rest works without it. studio_batch runs several tools in one call. The whole guide is the resource studio://skill (prompt 'studio'); prompts write_podcast and make_audiobook start those tasks.";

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
    async fn an_audio_extension_does_not_authorize_a_private_export() {
        if !isolated_test("mcp::tests::an_audio_extension_does_not_authorize_a_private_export") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let book = crate::speech::from_text("Book", "Public.", "Reader");
        crate::speech::save(&state.workspace, "wire", &book).unwrap();
        let exports = state.workspace.join("wire/exports");
        std::fs::create_dir_all(&exports).unwrap();
        let app = crate::build_router(state.clone());
        let local = Request::post("/projects/wire/package").header(header::HOST, "127.0.0.1")
            .header(header::CONTENT_TYPE, "application/json").body(Body::from("{}")).unwrap();
        let response = app.oneshot(local).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        let mut disguised = b"RIFFhidden-prefix".to_vec();
        disguised.extend(std::fs::read(exports.join(body["file"].as_str().unwrap())).unwrap());
        std::fs::write(exports.join("render.wav"), disguised).unwrap();
        let reply = request("tools/call", json!({"name":"project_export_file",
            "arguments":{"pid":"wire","file":"render.wav"}})).await;
        assert_eq!(reply["result"]["isError"], true);
        assert!(reply.to_string().contains("private_export"));
        assert!(!reply.to_string().contains("hidden-prefix"));
    }

    #[tokio::test]
    async fn agent_package_and_export_reads_share_one_boundary() {
        if !isolated_test("mcp::tests::agent_package_and_export_reads_share_one_boundary") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let mut book = crate::speech::from_text("Book", "Public.", "Reader");
        book.chapters[0].blocks[0].note = "closed-note".into();
        crate::speech::save(&state.workspace, "wire", &book).unwrap();
        let exports = state.workspace.join("wire/exports");
        let app = crate::build_router(state.clone());
        let local = Request::post("/projects/wire/package").header(header::HOST, "127.0.0.1")
            .header(header::CONTENT_TYPE, "application/json").body(Body::from(r#"{"agent":true}"#)).unwrap();
        let response = app.clone().oneshot(local).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        let file = body["file"].as_str().unwrap();
        let original = std::fs::read(exports.join(file)).unwrap();
        // Both portable and agent archives now strip notes. Separate their actual content,
        // not just their names, to exercise replacement with unapproved bytes.
        book.chapters[0].blocks[0].text = "Updated public text.".into();
        crate::speech::save(&state.workspace, "wire", &book).unwrap();
        let local = Request::get(format!("/projects/wire/exports/{file}")).header(header::HOST, "127.0.0.1")
            .body(Body::empty()).unwrap();
        let response = app.oneshot(local).await.unwrap();
        assert_eq!(&to_bytes(response.into_body(), 1 << 20).await.unwrap()[..], original);
        let call = |name: &str, args: Value| request("tools/call", json!({"name":name,"arguments":args}));
        for audio in [true, false] {
            let answer = call("project_package", json!({"pid":"wire","audio":audio,"caller":"window"})).await;
            let copy = &answer["result"]["structuredContent"];
            assert_eq!(copy["with_audio"], false, "{answer}");
            assert_ne!(copy["file"], file);
            let args = json!({"pid":"wire","file":copy["file"]});
            let fetched = call("project_export_file", args.clone()).await;
            assert_eq!(fetched["result"]["isError"], false, "{fetched}");
            let approved = exports.join(copy["file"].as_str().unwrap());
            assert_ne!(std::fs::read(&approved).unwrap(), original);
            std::fs::write(approved, &original).unwrap();
            assert_eq!(call("project_export_file", args).await["result"]["isError"], true);
        }
        let target = root.path().join("copy.speechproj");
        std::fs::write(exports.join("render.wav"), b"RIFF").unwrap();
        for name in ["project_export_file","project_export_save","project_export_save_as","project_exports_to_folder"] {
            let args = json!({"pid":"wire","file":file,"files":["render.wav",file],"path":target,"folder":root.path()});
            let answer = call(name, args).await;
            assert_eq!(answer["result"]["isError"], true, "{answer}");
            assert!(answer.to_string().contains("private_export"), "{answer}");
        }
        assert!(!target.exists() && !root.path().join("render.wav").exists());
        let fetched = call("project_export_file", json!({"pid":"wire","file":"render.wav"})).await;
        assert_eq!(fetched["result"]["isError"], false, "{fetched}");
        assert_eq!(std::fs::read(exports.join(file)).unwrap(), original);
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

    async fn profile_request(path: &str, method: &str, params: Value, modern: bool, status: StatusCode) -> Value {
        profile_rpc(&mcp_router(), path, method, params, modern, status).await
    }

    async fn profile_rpc(api: &Router, path: &str, method: &str, mut params: Value, modern: bool, status: StatusCode) -> Value {
        let mut request = Request::post(path).header(header::HOST, "127.0.0.1").header(header::CONTENT_TYPE, "application/json");
        if modern {
            params["_meta"][META_VERSION] = MODERN[0].into();
            request = request.header("mcp-protocol-version", MODERN[0]).header("mcp-method", method);
            if let Some(name) = params["name"].as_str().or_else(|| params["uri"].as_str()) {
                request = request.header("mcp-name", name);
            }
        }
        let body = json!({"jsonrpc":"2.0","id":23,"method":method,"params":params});
        let response = api.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        assert_eq!(response.status(), status, "{path} {method}");
        let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), TRANSPORT_LIMIT).await.unwrap()).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], 23);
        reply
    }

    async fn editor(api: &Router, body: Option<String>, status: StatusCode) -> Value {
        let request = match body {
            Some(text) => Request::put("/mcp/profiles")
                .header(header::ORIGIN, "http://localhost:5173")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::HOST, "127.0.0.1")
                .header("x-speech-window", "test-window")
                .body(Body::from(text)),
            None => Request::get("/mcp/profiles")
                .header(header::HOST, "127.0.0.1")
                .header("x-speech-window", "test-window")
                .body(Body::empty()),
        };
        let response = api.clone().oneshot(request.unwrap()).await.unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        serde_json::from_slice(&to_bytes(response.into_body(), TRANSPORT_LIMIT).await.unwrap()).unwrap()
    }

    fn replacement(revision: &Value) -> Value {
        json!({"revision": revision, "default":"desk-1", "custom":[
            {"id":"desk-1", "base":"full", "tools":["studio_guide","editor_state"], "instructions":"Прочти текст 界"},
            {"id":"desk-2", "base":"live", "tools":["say_state"], "instructions":"Другой клиент"}
        ]})
    }

    #[tokio::test]
    async fn custom_profiles_follow_one_request_and_one_root() {
        if !isolated_test("mcp::tests::custom_profiles_follow_one_request_and_one_root") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let api = crate::build_router(crate::AppState::new(root.path()));
        let second = crate::build_router(crate::AppState::new(other.path()));
        let ok = StatusCode::OK;
        let file = root.path().join("mcp-profiles.json");
        let initial = editor(&api, None, ok).await;
        assert_eq!(initial["default"], "full");
        assert_eq!(initial["profiles"].as_array().unwrap().len(), 6);
        assert!(initial["profiles"].as_array().unwrap().iter().all(|entry| entry["base"].is_null()));
        let names = initial["available"].as_array().unwrap();
        let unique: std::collections::HashSet<_> = names.iter().map(|name| name.as_str().unwrap()).collect();
        assert_eq!(unique.len(), names.len());
        assert!(!unique.contains("") && !unique.contains("studio_batch"));
        assert_eq!(unique.len() + 1, tools().len());
        let original = profile_rpc(&api, "/mcp", "tools/list", json!({}), true, ok).await;
        assert!(original["result"].get("cacheScope").is_none());
        assert!(original["result"].get("ttlMs").is_none());
        assert!(!file.exists());
        let update = replacement(&initial["revision"]);
        let saved = editor(&api, Some(update.to_string()), ok).await;
        assert_ne!(initial["revision"], saved["revision"]);
        assert_eq!(saved["profiles"].as_array().unwrap().len(), 8);
        let disk: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(disk, json!({"version":1,"default":"desk-1","custom":update["custom"]}));
        let restarted = crate::build_router(crate::AppState::new(root.path()));
        assert_eq!(editor(&restarted, None, ok).await, saved);
        assert_eq!(editor(&second, None, ok).await, initial);
        assert_eq!(profile_rpc(&second, "/mcp", "tools/list", json!({}), true, ok).await, original);
        assert!(!other.path().join("mcp-profiles.json").exists());
        let explicit = "/mcp?profile=desk-2";
        let full = "/mcp?profile=full";
        let (first, next) = tokio::join!(
            profile_rpc(&restarted, "/mcp", "initialize", json!({"protocolVersion":LEGACY[0]}), false, ok),
            profile_rpc(&api, explicit, "server/discover", json!({}), true, ok),
        );
        assert_eq!(first["result"]["instructions"], update["custom"][0]["instructions"]);
        assert_eq!(next["result"]["instructions"], update["custom"][1]["instructions"]);
        let (first_list, next_list) = tokio::join!(
            profile_rpc(&api, "/mcp", "tools/list", json!({}), true, ok),
            profile_rpc(&api, explicit, "tools/list", json!({}), false, ok),
        );
        for (index, list) in [first_list, next_list].iter().enumerate() {
            let entry = &saved["profiles"][index + 6];
            let items = list["result"]["tools"].as_array().unwrap();
            assert_eq!(entry["base"], update["custom"][index]["base"]);
            assert_eq!(entry["tools"], json!(items.iter().map(|item| &item["name"]).collect::<Vec<_>>()));
            assert_eq!(entry["schema_bytes"], serde_json::to_vec(items).unwrap().len());
            assert_eq!(entry["instruction_bytes"], update["custom"][index]["instructions"].as_str().unwrap().len());
            for item in items {
                assert!(original["result"]["tools"].as_array().unwrap().contains(item));
            }
            assert!(list["result"].get("cacheScope").is_none() && list["result"].get("ttlMs").is_none());
        }
        let pinned = profile_rpc(&api, full, "tools/list", json!({}), false, ok).await;
        assert_eq!(pinned["result"]["tools"], original["result"]["tools"]);
        assert_eq!(pinned["result"]["cacheScope"], "public");
        assert_eq!(pinned["result"]["ttlMs"], LIST_TTL_MS);
        let live = profile_rpc(&api, "/mcp?profile=live", "tools/list", json!({}), false, ok).await;
        assert_eq!(live["result"]["tools"].as_array().unwrap().len(), 12);
        let prompt = profile_rpc(&api, "/mcp", "prompts/get", json!({"name":"studio"}), true, ok).await;
        assert_eq!(prompt["result"]["messages"][0]["content"]["text"], first["result"]["instructions"]);
        let uri = "studio://skill/desk-1";
        let skill = profile_rpc(&api, "/mcp?profile=desk-1", "resources/read", json!({"uri":uri}), true, ok).await;
        assert_eq!(skill["result"]["contents"][0]["text"], first["result"]["instructions"]);
        let private = profile_rpc(&api, explicit, "resources/read", json!({"uri":uri}), false, ok).await;
        assert_eq!(private["error"]["code"], -32002);
        let skill = profile_rpc(&api, "/mcp", "resources/read", json!({"uri":SKILL_URI}), true, ok).await;
        assert_eq!(skill["result"]["contents"][0]["text"], SKILL);
        let presets = profile_rpc(&api, full, "resources/read", json!({"uri":"studio://presets"}), true, ok).await;
        assert!(presets["result"].get("cacheScope").is_none() && presets["result"].get("ttlMs").is_none());
        let index: Value = serde_json::from_str(presets["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
        let mut expected = saved["profiles"].clone();
        for profile in expected.as_array_mut().unwrap() {
            profile.as_object_mut().unwrap().remove("instructions");
            profile.as_object_mut().unwrap().remove("base");
        }
        assert_eq!(index, json!({"profiles":expected}));
        let guide = json!({"name":"studio_guide","arguments":{"topic":"tags"}});
        let allowed = profile_rpc(&api, "/mcp", "tools/call", guide.clone(), true, ok).await;
        assert_eq!(allowed["result"]["isError"], false);
        let batch = json!({"name":"studio_batch","arguments":{"calls":[guide]}});
        for (path, params) in [(explicit, guide), ("/mcp", batch.clone())] {
            let denied = profile_rpc(&api, path, "tools/call", params, false, ok).await;
            assert_eq!(denied["error"]["code"], -32602);
        }
        assert_eq!(profile_rpc(&api, full, "tools/call", batch, true, ok).await["result"]["isError"], false);
        assert_eq!(editor(&api, None, ok).await, saved);

        use futures_util::StreamExt;
        let events = Request::get("/mcp/window").header(header::HOST, "127.0.0.1").body(Body::empty()).unwrap();
        let mut stream = api.clone().oneshot(events).await.unwrap().into_body().into_data_stream();
        stream.next().await.unwrap().unwrap();
        let action = json!({"name":"editor_state"});
        let call = profile_rpc(&api, "/mcp", "tools/call", action.clone(), false, ok);
        let change = async {
            let command = loop {
                let chunk = stream.next().await.unwrap().unwrap();
                let text = std::str::from_utf8(&chunk).unwrap().trim().trim_start_matches("data:").trim();
                let value: Value = serde_json::from_str(text).unwrap();
                if value.get("command").is_some() {
                    break value;
                }
            };
            let update = json!({"revision":saved["revision"],"default":"live","custom":[]});
            editor(&restarted, Some(update.to_string()), ok).await;
            let reply = json!({"id":command["id"],"result":{"text":"still running"}});
            let request = Request::post("/mcp/window/result").header(header::HOST, "127.0.0.1")
                .header(header::CONTENT_TYPE, "application/json").body(Body::from(reply.to_string())).unwrap();
            assert_eq!(api.clone().oneshot(request).await.unwrap().status(), StatusCode::NO_CONTENT);
        };
        let (answer, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async { tokio::join!(call, change) }).await.unwrap();
        assert_eq!(answer["result"]["content"][0]["text"], "still running");
        assert_eq!(profile_rpc(&api, "/mcp", "tools/call", action, true, ok).await["error"]["code"], -32602);
        let gone = profile_rpc(&api, explicit, "tools/list", json!({}), false, StatusCode::BAD_REQUEST).await;
        assert_eq!(gone["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn profile_edits_refresh_the_same_url_without_caching_the_default() {
        if !isolated_test("mcp::tests::profile_edits_refresh_the_same_url_without_caching_the_default") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let api = crate::build_router(crate::AppState::new(root.path()));
        let ok = StatusCode::OK;
        let initial = editor(&api, None, ok).await;
        let first = replacement(&initial["revision"]);
        let saved = editor(&api, Some(first.to_string()), ok).await;
        let path = "/mcp?profile=desk-1";
        let uri = "studio://skill/desk-1";
        let before = profile_rpc(&api, path, "resources/read", json!({"uri":uri}), false, ok).await;
        assert_eq!(before["result"]["contents"][0]["text"], first["custom"][0]["instructions"]);

        let update = json!({"revision":saved["revision"], "default":"full", "custom":[
            {"id":"desk-1", "base":"full", "tools":["say_state"], "instructions":"Обновлено"}
        ]});
        let changed = editor(&api, Some(update.to_string()), ok).await;
        assert_ne!(changed["revision"], saved["revision"]);
        let (explicit, implicit) = tokio::join!(
            profile_rpc(&api, path, "server/discover", json!({}), true, ok),
            profile_rpc(&api, "/mcp", "server/discover", json!({}), false, ok),
        );
        let skill = profile_rpc(&api, path, "resources/read", json!({"uri":uri}), true, ok).await;
        let listed = profile_rpc(&api, path, "tools/list", json!({}), true, ok).await;
        for reply in [&before, &explicit, &implicit, &skill, &listed] {
            assert!(reply["result"].get("cacheScope").is_none() && reply["result"].get("ttlMs").is_none());
        }
        assert_eq!(implicit["result"]["instructions"], initial["profiles"][0]["instructions"]);
        assert_eq!(explicit["result"]["instructions"], "Обновлено");
        assert_eq!(skill["result"]["contents"][0]["text"], "Обновлено");
        assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 1);
        assert_eq!(listed["result"]["tools"][0]["name"], "say_state");
        let denied = profile_rpc(&api, path, "tools/call", json!({"name":"studio_guide"}), true, ok).await;
        assert_eq!(denied["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn profile_editor_guards_and_competing_writers() {
        if !isolated_test("mcp::tests::profile_editor_guards_and_competing_writers") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("mcp-profiles.json");
        let api = crate::build_router(crate::AppState::new(root.path()));
        let peer = crate::build_router(crate::AppState::new(root.path()));
        let ok = StatusCode::OK;
        let initial = editor(&api, None, ok).await;
        let saved = editor(&api, Some(replacement(&initial["revision"]).to_string()), ok).await;
        let original = std::fs::read(&file).unwrap();
        let local = Request::get("/mcp/profiles")
            .header(header::HOST, "localhost").header(header::ORIGIN, "tauri://localhost")
            .header("x-speech-window", "first").body(Body::empty()).unwrap();
        let response = api.clone().oneshot(local).await.unwrap();
        assert_eq!(response.status(), ok);
        let bytes = to_bytes(response.into_body(), TRANSPORT_LIMIT).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), saved);

        let journal = Request::get("/journal").header(header::HOST, "localhost").body(Body::empty()).unwrap();
        let response = api.clone().oneshot(journal).await.unwrap();
        assert_eq!(response.status(), ok);
        let bytes = to_bytes(response.into_body(), TRANSPORT_LIMIT).await.unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(!text.contains("Прочти") && !text.contains("desk-1") && !text.contains("mcp-profiles.json"));

        let update = |id: &str| json!({"revision":saved["revision"], "default":id, "custom":[]}).to_string();
        for method in ["GET", "PUT"] {
            for (window, agent, origin, host) in [
                (None, false, None, "127.0.0.1"),
                (Some(" "), false, Some("http://localhost:5173"), "127.0.0.1"),
                (Some("win"), true, None, "127.0.0.1"),
                (Some("win"), false, Some("https://foreign.invalid"), "127.0.0.1"),
                (Some("win"), false, Some("tauri://foreign.invalid"), "127.0.0.1"),
                (Some("win"), false, Some("https://localhost:80@foreign.invalid"), "127.0.0.1"),
                (Some("win"), false, Some("://localhost"), "127.0.0.1"),
                (Some("win, second"), false, None, "127.0.0.1"),
                (Some("win"), false, None, "foreign.invalid"),
            ] {
                let mut req = Request::builder().method(method).uri("/mcp/profiles")
                    .header(header::HOST, host).header(header::CONTENT_TYPE, "application/json");
                if let Some(window) = window {
                    req = req.header("x-speech-window", window);
                }
                if agent {
                    req = req.header("x-speech-agent", "agent");
                }
                if let Some(origin) = origin {
                    req = req.header(header::ORIGIN, origin);
                }
                let response = api.clone().oneshot(req.body(Body::from(update("live"))).unwrap()).await.unwrap();
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
                let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
                let text = std::str::from_utf8(&bytes).unwrap();
                assert!(!text.contains("Прочти") && !text.contains("desk-1"));
                assert_eq!(std::fs::read(&file).unwrap(), original);
            }
            for (key, extra) in [("x-speech-window", "second"), ("origin", "https://foreign.invalid"), ("host", "foreign.invalid")] {
                let req = Request::builder().method(method).uri("/mcp/profiles")
                    .header(header::HOST, "localhost").header(header::ORIGIN, "tauri://localhost")
                    .header(header::CONTENT_TYPE, "application/json").header("x-speech-window", "first")
                    .header(key, extra).body(Body::from(update("live"))).unwrap();
                let response = api.clone().oneshot(req).await.unwrap();
                assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {key}");
                let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
                assert!(!std::str::from_utf8(&bytes).unwrap().contains("Прочти"));
                assert_eq!(std::fs::read(&file).unwrap(), original);
            }
        }
        let write = |id: &str| Request::put("/mcp/profiles")
            .header(header::HOST, "127.0.0.1").header("x-speech-window", "local")
            .header(header::CONTENT_TYPE, "application/json").body(Body::from(update(id))).unwrap();
        let (left, right) = tokio::join!(api.clone().oneshot(write("live")), peer.oneshot(write("podcast")));
        let mut replies = [left.unwrap(), right.unwrap()];
        replies.sort_by_key(|reply| reply.status());
        let [winner, stale] = replies;
        assert_eq!(winner.status(), ok);
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        let result: Value = serde_json::from_slice(&to_bytes(winner.into_body(), TRANSPORT_LIMIT).await.unwrap()).unwrap();
        let error: Value = serde_json::from_slice(&to_bytes(stale.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(error["error"], "profiles_changed");
        assert_eq!(result, editor(&api, None, ok).await);
        assert_eq!(result["profiles"], initial["profiles"]);

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;

            let bytes = std::fs::read(&file).unwrap();
            let reset = json!({"revision":result["revision"],"default":"full","custom":[]});
            for (share, operation) in [(1, "write"), (0, "read")] {
                let lock = std::fs::OpenOptions::new().read(true).share_mode(share).open(&file).unwrap();
                let failed = editor(&api, Some(reset.to_string()), StatusCode::INTERNAL_SERVER_ERROR).await;
                assert_eq!(failed, json!({"error":"profiles_io","detail":operation}));
                drop(lock);
                assert_eq!(std::fs::read(&file).unwrap(), bytes);
            }
        }
    }

    #[tokio::test]
    async fn profile_validation_and_explicit_corruption_reset() {
        if !isolated_test("mcp::tests::profile_validation_and_explicit_corruption_reset") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("mcp-profiles.json");
        let api = crate::build_router(crate::AppState::new(root.path()));
        let ok = StatusCode::OK;
        let conflict = StatusCode::CONFLICT;
        let initial = editor(&api, None, ok).await;
        let valid = replacement(&initial["revision"]);
        let mut malformed = vec![
            valid.to_string().replace("\"default\":", "\"default\":\"full\",\"default\":"),
            valid.to_string().replace("\"id\":", "\"id\":\"live\",\"id\":"),
        ];
        for (pointer, value) in [
            ("/default", json!("missing")), ("/revision", json!(123)), ("/custom", json!({})),
            ("/custom/0", json!(["desk-1","full",["studio_status"],"Test"])),
            ("/custom/0/id", json!("live")), ("/custom/0/id", json!("desk-2")),
            ("/custom/1/id", json!("X")), ("/custom/1/id", json!("1abc")), ("/custom/1/id", json!("a/b")),
            ("/custom/0/base", json!("desk-2")), ("/custom/0/base", Value::Null),
            ("/custom/0/tools", json!([])), ("/custom/0/tools", json!([""])),
            ("/custom/0/tools", json!(["studio_status","studio_status"])),
            ("/custom/0/tools", json!(["unknown"])), ("/custom/0/tools", json!(["studio_batch"])),
            ("/custom/0/instructions", json!(" \n")), ("/custom/0/instructions", json!("C:\\private.txt")),
            ("/custom/0/instructions", json!(r#"Read "C:\Private Folder\notes.md" first"#)),
            ("/custom/0/instructions", json!("Read /private/notes.txt first")),
            ("/custom/0/instructions", json!(r"Read \\host\private\notes.txt first")),
            ("/custom/0/instructions", json!("Read file:///private/notes.txt first")),
            ("/custom/0/instructions", json!("../file")), ("/custom/0/instructions", json!("pwsh -File x")),
            ("/custom/0/instructions", json!("Run {{private}}")), ("/custom/0/instructions", json!("read %USER%")),
        ] {
            let mut invalid = valid.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            malformed.push(invalid.to_string());
        }
        let mut unknown = valid.clone();
        unknown["available"] = json!([]);
        malformed.push(unknown.to_string());
        let mut unknown = valid.clone();
        unknown["custom"][0]["schema_bytes"] = json!(1);
        malformed.push(unknown.to_string());
        for body in malformed {
            let error = editor(&api, Some(body), StatusCode::BAD_REQUEST).await;
            assert_eq!(error["error"], "invalid_profile");
            assert!(matches!(error["detail"].as_str(), Some("document" | "custom" | "default" | "base" | "id" | "instructions" | "tools")));
            assert!(!file.exists());
        }

        let mut previous = initial["revision"].clone();
        for broken in [
            "", "private", r#"{"version":2,"default":"full","custom":[]}"#,
            r#"{"version":1,"default":"live","default":"full","custom":[]}"#,
            r#"{"version":1,"default":"gone","custom":[]}"#,
            r#"{"version":1,"default":"full","custom":[{"id":"a","base":"live","tools":["studio_batch"],"instructions":"private"}]}"#,
        ] {
            std::fs::write(&file, broken).unwrap();
            let error = editor(&api, None, conflict).await;
            let revision = &error["args"]["revision"];
            assert_eq!(error["error"], "profiles_invalid");
            assert!(revision.is_string() && revision != &previous);
            assert!(!error.to_string().contains("private"));
            let rpc = profile_rpc(&api, "/mcp", "tools/list", json!({}), true, ok).await;
            assert_eq!(rpc["error"]["code"], -32603);
            assert!(!rpc.to_string().contains("private"));
            let stale = json!({"revision":previous,"default":"full","custom":[]});
            assert_eq!(editor(&api, Some(stale.to_string()), conflict).await["error"], "profiles_changed");
            let denied = editor(&api, Some(replacement(revision).to_string()), conflict).await;
            assert_eq!(denied["error"], "profiles_invalid");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
            previous = revision.clone();
        }
        let reset = json!({"revision":previous,"default":"full","custom":[]});
        let recovered = editor(&api, Some(reset.to_string()), ok).await;
        assert_eq!(recovered["profiles"], initial["profiles"]);
        assert_eq!(recovered["default"], "full");
        assert_eq!(editor(&api, None, ok).await, recovered);

        let mut copy = replacement(&recovered["revision"]);
        copy["custom"][0]["instructions"] = initial["profiles"][0]["instructions"].clone();
        let saved = editor(&api, Some(copy.to_string()), ok).await;
        assert_eq!(saved["profiles"][6]["instructions"], initial["profiles"][0]["instructions"]);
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
                assert_eq!(listed["result"]["tools"], default["result"]["tools"]);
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
            let tools = profile_request(&path, "tools/list", json!({}), true, ok).await;
            let has_guide = tools["result"]["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == "studio_guide");
            let has_prompt = |name: &str| prompts["result"]["prompts"].as_array().unwrap().iter().any(|p| p["name"] == name);
            let has_resource = |uri: &str| resources["result"]["resources"].as_array().unwrap().iter().any(|r| r["uri"] == uri);
            assert!(has_prompt("studio"));
            assert!(has_resource("studio://presets"));
            assert!(has_resource(&format!("studio://skill/{id}")));
            for item in resources["result"]["resources"].as_array().unwrap() {
                let uri = item["uri"].as_str().unwrap();
                let read = profile_request(&path, "resources/read", json!({"uri":uri}), true, ok).await;
                let content = &read["result"]["contents"][0];
                assert_eq!(content["uri"], uri, "{id}: {read}");
                assert_eq!(content["mimeType"], item["mimeType"], "{uri}");
                let text = content["text"].as_str().unwrap();
                assert!(!text.trim().is_empty(), "{uri}");
                if let Some(topic) = uri.strip_prefix(guides::GUIDE_URI) {
                    assert_eq!(text, guides::guide(topic).unwrap());
                    if has_guide {
                        let args = json!({"name":"studio_guide","arguments":{"topic":topic}});
                        let call = profile_request(&path, "tools/call", args, true, ok).await;
                        assert_eq!(call["result"]["content"][0]["text"], text, "{topic}");
                    }
                }
            }
            if id == "full" {
                for (topic, _) in guides::TOPICS {
                    assert!(has_resource(&format!("{}{topic}", guides::GUIDE_URI)), "{topic}");
                }
            }
            let unknown = json!({"uri":"studio://guide/voice-transfer-unknown"});
            let denied = profile_request(&path, "resources/read", unknown, true, ok).await;
            assert_eq!(denied["error"]["code"], -32002);
            if has_guide {
                let args = json!({"name":"studio_guide","arguments":{"topic":"voice-transfer-unknown"}});
                let denied = profile_request(&path, "tools/call", args, true, ok).await;
                assert_eq!(denied["result"]["isError"], true, "{id}: {denied}");
            }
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
