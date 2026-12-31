//! Ultimate Music Studio supplies the song form over MCP and keeps the original audio in its library.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Map, Value};
use vs_providers::schema_form::{fields_of_object, Skip};

pub struct Studio {
    pub id: &'static str,
    pub name: &'static str,
    port: u16,
    /// The studio's site: what it does and how it is installed, read before anything is downloaded.
    page: &'static str,
}

fn studio_port(value: Option<&str>) -> u16 {
    value.and_then(|s| s.parse::<u16>().ok()).filter(|&port| port != 0).unwrap_or(8791)
}

pub static STUDIOS: std::sync::LazyLock<[Studio; 1]> = std::sync::LazyLock::new(|| {
    [Studio {
        id: "yue2-studio",
        name: "Ultimate Music Studio",
        port: studio_port(std::env::var("YUE_STUDIO_PORT").ok().as_deref()),
        page: "https://timoncool.github.io/YuE2-Studio/",
    }]
});

const PROTOCOL: &str = "2026-07-28";
/// The order of a song form's fields, as VideoSOS shows them; the studio's own keys that are not a person's choice stay out.
const ORDER: &[&str] = &[
    "style",
    "caption",
    "prompt",
    "tags",
    "lyrics",
    "title",
    "duration_seconds",
    "duration",
    "seed",
];
const SKIP: &[&str] = &["playlist_id", "client_ref", "cover_of", "semantic_tokens"];

pub fn studio(id: &str) -> Option<&'static Studio> {
    STUDIOS.iter().find(|s| s.id == id)
}

fn client(timeout: Duration) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_millis(800))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())
}

fn verify_studio(client: &reqwest::blocking::Client, studio: &Studio) -> Result<(), String> {
    let response = client
        .get(format!("http://127.0.0.1:{}/health", studio.port))
        .send()
        .map_err(|e| format!("{}: {e}", studio.name))?;
    if !response.status().is_success() {
        return Err(format!("{}: /health: {}", studio.name, response.status()));
    }
    let health: Value = response.json().map_err(|e| format!("{}: /health: {e}", studio.name))?;
    if health["status"] != "ok" || health["runtime"] != "native" || health["music_engine"]["id"] != "yue2-cpp" {
        return Err(format!("{}: unexpected /health response", studio.name));
    }
    Ok(())
}

/// One JSON-RPC request to a studio's MCP, as the studios' stateless revision asks it.
fn call(client: &reqwest::blocking::Client, studio: &Studio, method: &str, name: Option<&str>, params: Value) -> Result<Value, String> {
    let mut request = client
        .post(format!("http://127.0.0.1:{}/mcp", studio.port))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", PROTOCOL)
        .header("Mcp-Method", method);
    if let Some(name) = name {
        request = request.header("Mcp-Name", name);
    }
    let response = request
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
        .send()
        .map_err(|e| format!("{}: {e}", studio.name))?;
    if !response.status().is_success() {
        return Err(format!("{}: /mcp: {}", studio.name, response.status()));
    }
    let text = response.text().map_err(|e| format!("{}: {e}", studio.name))?;
    let body = text
        .lines()
        .find_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .unwrap_or(text.trim());
    let answer: Value = serde_json::from_str(body).map_err(|e| format!("{}: {e}", studio.name))?;
    if let Some(error) = answer.get("error") {
        return Err(format!("{}: {}", studio.name, error["message"].as_str().unwrap_or("error")));
    }
    Ok(answer["result"].clone())
}

/// A studio tool's answer: its structured content, or the text when it gave none.
fn tool(client: &reqwest::blocking::Client, studio: &Studio, name: &str, arguments: Value) -> Result<Value, String> {
    let result = call(
        client,
        studio,
        "tools/call",
        Some(name),
        json!({ "name": name, "arguments": arguments }),
    )?;
    let text = result["content"][0]["text"].as_str().unwrap_or_default().to_string();
    if result["isError"].as_bool() == Some(true) {
        return Err(format!("{}: {text}", studio.name));
    }
    Ok(match result.get("structuredContent") {
        Some(structured) if !structured.is_null() => structured.clone(),
        _ => serde_json::from_str(&text).unwrap_or(Value::String(text)),
    })
}

pub fn list() -> Result<Vec<Value>, String> {
    list_studio(&STUDIOS[0])
}

fn list_studio(studio: &Studio) -> Result<Vec<Value>, String> {
    let client = client(Duration::from_secs(3))?;
    let mut entry = json!({ "id": studio.id, "name": studio.name, "page": studio.page, "running": false, "fields": [] });
    let discovery = verify_studio(&client, studio)
        .and_then(|()| call(&client, studio, "tools/list", None, json!({})));
    if let Ok(tools) = discovery {
        if let Some(schema) = tools["tools"]
            .as_array()
            .and_then(|tools| tools.iter().find(|t| t["name"] == "song_create"))
            .map(|t| &t["inputSchema"])
            .filter(|schema| schema.is_object())
        {
            let order: Vec<String> = ORDER.iter().map(|k| k.to_string()).collect();
            entry["fields"] = json!(fields_of_object(schema, schema, "", &Skip { keys: SKIP }, false, Some(&order)));
            entry["running"] = json!(true);
        }
    }
    Ok(vec![entry])
}

/// A song made in `studio` with the form's `values`: the audio file of each song it made, with the song's id and title,
/// as the studio's library keeps them. The job is cancelled in the studio when this one is.
pub fn make_song(
    studio: &Studio,
    values: &Map<String, Value>,
    progress: &dyn Fn(String),
    check_cancelled: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<(PathBuf, String, String)>, String> {
    let client = client(Duration::from_secs(60))?;
    verify_studio(&client, studio)?;
    let arguments: Map<String, Value> = values
        .iter()
        .filter(|(_, v)| !v.is_null() && v.as_str() != Some(""))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let job = tool(&client, studio, "song_create", Value::Object(arguments))?;
    let job_id = job["id"]
        .as_str()
        .or_else(|| job["job_id"].as_str())
        .ok_or_else(|| t!("music-no-job", studio = studio.name))?
        .to_string();
    let done = loop {
        std::thread::sleep(Duration::from_secs(2));
        if let Err(error) = check_cancelled() {
            let _ = tool(&client, studio, "song_job_cancel", json!({ "job_id": job_id }));
            return Err(error);
        }
        let job = tool(
            &client,
            studio,
            "song_job_get",
            json!({ "job_id": job_id, "response_format": "detailed" }),
        )?;
        match job["status"].as_str() {
            Some("completed") => break job,
            Some("failed") | Some("cancelled") => return Err(format!("{}: {}", studio.name, job["message"].as_str().unwrap_or_default())),
            _ => progress(
                [job["phase"].as_str(), job["message"].as_str()]
                    .into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(": "),
            ),
        }
    };
    let songs: Vec<&Value> = done["songs"].as_array().into_iter().flatten().chain(done.get("song")).collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for song in songs {
        let Some(id) = song["id"].as_str().filter(|id| seen.insert(id.to_string())) else {
            continue;
        };
        let files = tool(&client, studio, "library_song_files", json!({ "song_id": id }))?;
        let audio = files["audio"]
            .as_str()
            .map(PathBuf::from)
            .ok_or_else(|| t!("music-no-song", studio = studio.name))?;
        let title = song["song"]["title"]
            .as_str()
            .or_else(|| song["title"].as_str())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(studio.name)
            .to_string();
        out.push((audio, id.to_string(), title));
    }
    if out.is_empty() {
        return Err(t!("music-no-song", studio = studio.name));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dub_llm::test_http::{serve, FakeServer, Reply};

    fn local_studio(server: &FakeServer) -> Studio {
        Studio {
            port: server.base().rsplit(':').next().unwrap().parse().unwrap(),
            ..STUDIOS[0]
        }
    }

    fn health() -> Reply {
        Reply::json(200, r#"{"status":"ok","runtime":"native","music_engine":{"id":"yue2-cpp"}}"#)
    }

    #[test]
    fn only_nonzero_local_ports_override_the_default() {
        for value in [None, Some(""), Some("0"), Some("-1"), Some("65536"), Some("host:80")] {
            assert_eq!(studio_port(value), 8791);
        }
        assert_eq!(studio_port(Some("1")), 1);
        assert_eq!(studio_port(Some("65535")), 65535);
    }

    #[test]
    fn only_ultimate_is_probed_and_its_song_form_is_listed() {
        assert_eq!(STUDIOS.len(), 1);
        assert_eq!(studio("yue2-studio").unwrap().name, "Ultimate Music Studio");
        for removed in ["minimax-music3-studio", "ace-step-studio"] {
            assert!(studio(removed).is_none());
        }
        let server = serve(vec![
            health(),
            Reply::json(200, &json!({"result":{"tools":[{
                "name":"song_create", "inputSchema":{"type":"object","properties":{
                    "style":{"type":"string"}, "client_ref":{"type":"string"}
                }}
            }]}}).to_string()),
        ]);
        let entries = list_studio(&local_studio(&server)).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["id"], "yue2-studio");
        assert_eq!(entries[0]["name"], "Ultimate Music Studio");
        assert_eq!(entries[0]["running"], true);
        assert_eq!(entries[0]["fields"].as_array().unwrap().len(), 1);
        assert!(entries[0]["fields"].to_string().contains("style"));
        assert_eq!(server.count(), 2);
        assert!(server.request(0).starts_with("GET /health "));
        assert!(server.request(1).contains("tools/list"));
    }

    #[test]
    fn foreign_or_unavailable_service_receives_only_health_checks() {
        for (status, body) in [
            (200, r#"{"status":"busy","runtime":"native","music_engine":{"id":"yue2-cpp"}}"#),
            (200, r#"{"status":"ok","runtime":"other","music_engine":{"id":"yue2-cpp"}}"#),
            (200, r#"{"status":"ok","runtime":"native","music_engine":{"id":"other"}}"#),
            (503, r#"{"status":"ok","runtime":"native","music_engine":{"id":"yue2-cpp"}}"#),
            (200, "not JSON"),
        ] {
            let server = serve(vec![Reply::json(status, body), Reply::json(status, body)]);
            let studio = local_studio(&server);
            let entries = list_studio(&studio).unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0]["running"], false);
            assert_eq!(entries[0]["fields"], json!([]));
            assert_eq!(server.count(), 1);
            let values = Map::from_iter([("lyrics".into(), json!("private lyrics"))]);
            assert!(make_song(&studio, &values, &|_| panic!(), &|| Ok(())).is_err());
            assert_eq!(server.count(), 2);
            for index in 0..2 {
                let request = server.request(index);
                assert!(request.starts_with("GET /health "));
                assert!(!request.contains("private lyrics"));
            }
        }
    }

    fn answer(content: Value) -> Reply {
        Reply::json(200, &json!({ "jsonrpc": "2.0", "id": 1, "result": { "content": [{ "type": "text", "text": content.to_string() }], "structuredContent": content } }).to_string())
    }

    #[test]
    fn a_song_is_asked_followed_and_its_audio_taken_from_the_studios_library() {
        let server = serve(vec![
            health(),
            answer(json!({ "id": "job-1", "status": "queued" })),
            answer(json!({ "id": "job-1", "status": "running", "phase": "lm", "message": "codes" })),
            answer(json!({ "id": "job-1", "status": "completed", "songs": [{ "id": "song-9", "song": { "title": "Rain" } }] })),
            answer(json!({ "audio": "C:/songs/rain.flac" })),
        ]);
        let studio = local_studio(&server);
        let mut values = Map::new();
        values.insert("style".into(), json!("calm piano"));
        values.insert("lyrics".into(), json!(""));
        let said = std::sync::Mutex::new(Vec::new());
        let songs = make_song(&studio, &values, &|s| said.lock().unwrap().push(s), &|| Ok(())).unwrap();
        assert_eq!(
            songs,
            vec![(PathBuf::from("C:/songs/rain.flac"), "song-9".to_string(), "Rain".to_string())]
        );
        assert_eq!(said.lock().unwrap().as_slice(), ["lm: codes"]);
        assert!(server.request(0).starts_with("GET /health "));
        let create = server.request(1);
        assert!(
            create.contains("\"name\":\"song_create\"") && create.contains("calm piano") && !create.contains("lyrics"),
            "{create}"
        );
        assert!(server.request(4).contains("\"song_id\":\"song-9\""));
    }

    #[test]
    fn cancellation_is_supplied_by_the_caller_and_sent_to_the_remote_studio() {
        let server = serve(vec![health(), answer(json!({"id":"job-cancel"})), answer(json!({"cancelled":true}))]);
        let studio = local_studio(&server);
        let error = make_song(&studio, &Map::new(), &|_| panic!("no progress after cancellation"), &|| {
            Err("caller cancelled".into())
        })
        .unwrap_err();
        assert_eq!(error, "caller cancelled");
        assert_eq!(server.count(), 3);
        assert!(server.request(2).contains("song_job_cancel"));
        assert!(server.request(2).contains("job-cancel"));
    }
}
