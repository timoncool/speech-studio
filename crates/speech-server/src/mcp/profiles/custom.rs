use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::{fs, io};

use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use regex::Regex;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

use super::{named, tools, FULL};
use crate::platform::fs::write_atomic;

const FILE: &str = "mcp-profiles.json";
const VERSION: u32 = 1;
const MISSING: &str = "missing";

#[derive(Clone)]
pub(crate) struct Root(pub(crate) PathBuf);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Custom {
    pub(super) id: String,
    pub(super) base: String,
    pub(super) tools: Vec<String>,
    pub(super) instructions: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Document {
    version: u32,
    pub(super) default: String,
    pub(super) custom: Vec<Custom>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replacement {
    revision: String,
    default: String,
    custom: Vec<Custom>,
}

pub(in crate::mcp) struct Snapshot {
    revision: String,
    pub(super) document: Document,
}

enum Failure {
    Invalid(&'static str),
    Changed,
    Corrupt(String),
    Storage(&'static str),
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let (status, error, detail) = match self {
            Self::Invalid(field) => (StatusCode::BAD_REQUEST, "invalid_profile", field),
            Self::Changed => (StatusCode::CONFLICT, "profiles_changed", "revision"),
            Self::Corrupt(revision) => return (StatusCode::CONFLICT, Json(json!({
                "error": "profiles_invalid", "detail": "document", "args": { "revision": revision }
            }))).into_response(),
            Self::Storage(operation) => (StatusCode::INTERNAL_SERVER_ERROR, "profiles_io", operation),
        };
        (status, Json(json!({ "error": error, "detail": detail }))).into_response()
    }
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Failure> {
    // Serde accepts positional arrays for structs. Check object shape but decode
    // from the original bytes so duplicate fields cannot disappear into a map.
    let shape: Value = serde_json::from_slice(bytes).map_err(|_| Failure::Invalid("document"))?;
    if !shape.is_object() {
        return Err(Failure::Invalid("document"));
    }
    if !shape["custom"].as_array().is_some_and(|items| items.iter().all(Value::is_object)) {
        return Err(Failure::Invalid("custom"));
    }
    drop(shape);
    serde_json::from_slice(bytes).map_err(|_| Failure::Invalid("document"))
}

fn available() -> impl Iterator<Item = &'static str> {
    tools().iter().map(|tool| tool.name).filter(|name| *name != "studio_batch")
}

impl Document {
    fn validate(&self) -> Result<(), Failure> {
        static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]*$").unwrap());
        static PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(
            r"(?i)^(?:[.~]{0,2}[\\/]|file:|\S+[\\/]\S+$|\S+\.(?:txt|md|json|cmd|bat|ps1|sh)$)"
        ).unwrap());
        static ABSOLUTE_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(
            r#"(?i)(?:^|[\s"'(=])(?:[a-z]:[\\/]|file:[\\/]|\\\\|/\S)"#
        ).unwrap());
        static COMMAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(
            r"(?i)\$\{|\$\(|\{\{|%\w+%|^(?:cmd(?:\.exe)?\s+/c|(?:powershell|pwsh|bash|sh|npx|node|python)(?:\.exe)?)\s"
        ).unwrap());
        if self.version != VERSION {
            return Err(Failure::Invalid("version"));
        }
        let known: HashSet<_> = available().collect();
        let mut ids = HashSet::new();
        for profile in &self.custom {
            if !ID.is_match(&profile.id) || named(&profile.id).is_some() || !ids.insert(profile.id.as_str()) {
                return Err(Failure::Invalid("id"));
            }
            if named(&profile.base).is_none() {
                return Err(Failure::Invalid("base"));
            }
            let mut names = HashSet::new();
            if profile.tools.is_empty() || profile.tools.iter().any(|name| !known.contains(name.as_str()) || !names.insert(name)) {
                return Err(Failure::Invalid("tools"));
            }
            let text = profile.instructions.trim();
            if text.is_empty() || PATH.is_match(text) || ABSOLUTE_PATH.is_match(text) || COMMAND.is_match(text) {
                return Err(Failure::Invalid("instructions"));
            }
        }
        if named(&self.default).is_none() && !ids.contains(self.default.as_str()) {
            return Err(Failure::Invalid("default"));
        }
        Ok(())
    }
}

impl Snapshot {
    fn missing() -> Self {
        Self {
            revision: MISSING.into(),
            document: Document { version: VERSION, default: FULL.id.into(), custom: Vec::new() },
        }
    }

    pub(super) fn is_missing(&self) -> bool {
        self.revision == MISSING
    }

    fn editor(&self) -> Json<Value> {
        Json(json!({
            "revision": self.revision,
            "default": self.document.default,
            "available": available().collect::<Vec<_>>(),
            "profiles": self.profiles().map(|profile| profile.description(true)).collect::<Vec<_>>(),
        }))
    }
}

fn revision(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn read(root: &Path) -> Result<Snapshot, Failure> {
    let path = root.join(FILE);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound && root.is_dir() => return Ok(Snapshot::missing()),
        _ => return Err(Failure::Storage("read")),
    }
    let bytes = fs::read(path).map_err(|_| Failure::Storage("read"))?;
    let revision = revision(&bytes);
    let document: Document = decode(&bytes).map_err(|_| Failure::Corrupt(revision.clone()))?;
    document.validate().map_err(|_| Failure::Corrupt(revision.clone()))?;
    Ok(Snapshot { revision, document })
}

fn writer(root: &Path) -> Result<Arc<Mutex<()>>, Failure> {
    // Rebuilding the router can leave two handles to the same root alive.
    static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> = LazyLock::new(Mutex::default);
    let key = root.canonicalize().map_err(|_| Failure::Storage("root"))?;
    let mut locks = LOCKS.lock().map_err(|_| Failure::Storage("lock"))?;
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
        return Ok(lock);
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    Ok(lock)
}

fn replace(root: &Path, bytes: &[u8]) -> Result<Snapshot, Failure> {
    let update: Replacement = decode(bytes)?;
    let document = Document { version: VERSION, default: update.default, custom: update.custom };
    document.validate()?;
    let encoded = serde_json::to_vec(&document).map_err(|_| Failure::Storage("encode"))?;
    let lock = writer(root)?;
    let _guard = lock.lock().map_err(|_| Failure::Storage("lock"))?;
    match read(root) {
        Ok(current) if current.revision != update.revision => return Err(Failure::Changed),
        Err(Failure::Corrupt(revision)) => {
            if revision != update.revision {
                return Err(Failure::Changed);
            }
            if document.default != FULL.id || !document.custom.is_empty() {
                return Err(Failure::Corrupt(revision));
            }
        }
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    write_atomic(&root.join(FILE), &encoded).map_err(|_| Failure::Storage("write"))?;
    Ok(Snapshot { revision: revision(&encoded), document })
}

pub(in crate::mcp) async fn load(root: Option<Root>) -> Result<Snapshot, &'static str> {
    let Some(Root(root)) = root else { return Ok(Snapshot::missing()) };
    tokio::task::spawn_blocking(move || read(&root)).await
        .map_err(|_| "Cannot load MCP profiles")?
        .map_err(|error| match error {
            Failure::Corrupt(_) => "Invalid MCP profiles",
            _ => "Cannot read MCP profiles",
        })
}

pub(crate) async fn get(Extension(Root(root)): Extension<Root>) -> impl IntoResponse {
    tokio::task::spawn_blocking(move || read(&root).map(|snapshot| snapshot.editor()))
        .await.unwrap_or(Err(Failure::Storage("read")))
}

pub(crate) async fn put(Extension(Root(root)): Extension<Root>, body: Bytes) -> impl IntoResponse {
    tokio::task::spawn_blocking(move || replace(&root, &body).map(|snapshot| snapshot.editor()))
        .await.unwrap_or(Err(Failure::Storage("write")))
}
