//! The signed remote component catalogue: engines, runtimes and model weights can move to a new
//! address or pin without a studio release. The catalogue is JSON signed with the same minisign
//! key family as the desktop updater; a downloaded revision replaces the built-in one only when
//! it verifies and is strictly newer.

use acpp_server::asset::Build;
use anyhow::{bail, ensure, Context, Result};
use axum::extract::State as AxumState;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;
use speech_setup::{Component, Extract, FileSpec, Marker};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// The minisign public key of Speech Studio (`desktop/src-tauri/tauri.conf.json`).
const PUBLIC_KEYS: &[&str] = &["RWSVxyAPjmHy43VYzW3RW/rNaiL1uzg1ZiCt5lpRCBpUAWGYlUMQpGOw"];
const PRODUCT: &str = "speech-studio";
const FORMAT: &str = "1";
const URLS: &[&str] = &[
    "https://timoncool.github.io/speech-studio/components/1/components.json",
    "https://raw.githubusercontent.com/timoncool/speech-studio/main/docs/components/1/components.json",
];
const SNAPSHOT: &str = "components.snapshot";
const PREVIOUS_SNAPSHOT: &str = "components.previous.snapshot";
const LIMIT: usize = 4 * 1024 * 1024;
const REFRESH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const BUILT_IN: &[u8] = include_bytes!("../../../docs/components/1/components.json");
const BUILT_IN_SIGNATURE: &[u8] = include_bytes!("../../../docs/components/1/components.json.sig");

/// One downloadable file's replacement pin. `mirrors` is published for the downloader's next
/// iterations; the pinned `url` remains the primary source.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct FileOverride {
    pub url: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub mirrors: Vec<String>,
}

/// A component override: directly for a one-file component, or under `files` keyed by the file's
/// destination path, basename or zero-based index for a multi-file component.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum ComponentOverride {
    Single(FileOverride),
    Files { files: BTreeMap<String, FileOverride> },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct Catalogue {
    pub schema: u64,
    pub product: String,
    pub revision: u64,
    pub updated_at: String,
    #[serde(default)]
    pub components: BTreeMap<String, ComponentOverride>,
}

#[derive(Debug)]
struct Loaded {
    catalogue: Catalogue,
    json: Vec<u8>,
    signature: Vec<u8>,
    source: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ChannelState {
    pub revision: u64,
    pub updated_at: String,
    /// `built-in` or `downloaded`.
    pub source: &'static str,
    pub can_rollback: bool,
    /// `updated`, `built-in` or `error`.
    pub status: String,
    pub overrides_count: usize,
    pub built_in_revision: u64,
    pub checked_at: Option<i64>,
    pub checked_url: Option<&'static str>,
    pub refresh_error: Option<String>,
}

struct CatalogueStore {
    current: RwLock<Option<Arc<Loaded>>>,
    publication: Mutex<()>,
    checked: Mutex<Option<(i64, &'static str)>>,
    refresh_error: Mutex<Option<String>>,
}

impl CatalogueStore {
    const fn new() -> Self {
        Self {
            current: RwLock::new(None),
            publication: Mutex::new(()),
            checked: Mutex::new(None),
            refresh_error: Mutex::new(None),
        }
    }

    fn current(&self) -> Arc<Loaded> {
        self.current.read().expect("component catalogue lock").clone().unwrap_or_else(built_in)
    }

    fn install(&self, loaded: Loaded) {
        *self.current.write().expect("component catalogue lock") = Some(Arc::new(loaded));
    }

    /// Publish an already verified catalogue. Revisions that do not advance are refused before
    /// anything is written; the replaced snapshot is kept for rollback.
    fn publish(&self, root: &Path, json: &[u8], signature: &[u8], catalogue: Catalogue) -> Result<u64> {
        let _publication = self.publication.lock().expect("component catalogue publication");
        let active = self.current();
        ensure!(
            catalogue.revision > active.catalogue.revision,
            "component catalogue revision {} is not newer than active revision {}",
            catalogue.revision,
            active.catalogue.revision
        );
        let dir = cache_dir(root);
        std::fs::create_dir_all(&dir)?;
        stage_snapshot(&dir, &active.json, &active.signature)?.persist(dir.join(PREVIOUS_SNAPSHOT))?;
        stage_snapshot(&dir, json, signature)?.persist(dir.join(SNAPSHOT))?;
        let revision = catalogue.revision;
        self.install(Loaded { catalogue, json: json.to_vec(), signature: signature.to_vec(), source: "downloaded" });
        *self.refresh_error.lock().expect("component refresh error") = None;
        Ok(revision)
    }

    fn rollback(&self, root: &Path) -> Result<u64> {
        let _publication = self.publication.lock().expect("component catalogue publication");
        let dir = cache_dir(root);
        let path = dir.join(PREVIOUS_SNAPSHOT);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                bail!("there is no previous verified component catalogue")
            }
            Err(error) => return Err(anyhow::Error::new(error).context("the previous component catalogue cannot be read")),
        };
        let (json, signature) = snapshot_parts(&bytes)?;
        let catalogue = verify(json, signature).context("the previous component catalogue does not verify")?;
        let active = self.current();
        std::fs::create_dir_all(&dir)?;
        stage_snapshot(&dir, &active.json, &active.signature)?.persist(dir.join(PREVIOUS_SNAPSHOT))?;
        stage_snapshot(&dir, json, signature)?.persist(dir.join(SNAPSHOT))?;
        let source = if json == BUILT_IN { "built-in" } else { "downloaded" };
        let revision = catalogue.revision;
        self.install(Loaded { catalogue, json: json.to_vec(), signature: signature.to_vec(), source });
        *self.refresh_error.lock().expect("component refresh error") = None;
        Ok(revision)
    }

    fn load_cached(&self, root: &Path) -> Result<()> {
        let dir = cache_dir(root);
        let cached = read_snapshot(&dir.join(SNAPSHOT))?.or(read_snapshot(&dir.join(PREVIOUS_SNAPSHOT))?);
        let Some((catalogue, json, signature)) = cached else {
            return Ok(());
        };
        if catalogue.revision > self.current().catalogue.revision {
            let source = if json == BUILT_IN { "built-in" } else { "downloaded" };
            self.install(Loaded { catalogue, json, signature, source });
        }
        Ok(())
    }
}

static STORE: CatalogueStore = CatalogueStore::new();

fn valid_sha256(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_url(url: &str) -> bool {
    url.starts_with("https://")
}

fn check_file(id: &str, file: &FileOverride) -> Result<()> {
    ensure!(valid_url(&file.url), "component {id}: url is not HTTPS");
    ensure!(file.mirrors.iter().all(|url| valid_url(url)), "component {id}: a mirror is not HTTPS");
    ensure!(valid_sha256(&file.sha256), "component {id}: no valid SHA-256");
    Ok(())
}

fn normalize(mut catalogue: Catalogue) -> Result<Catalogue> {
    ensure!(catalogue.schema == 1, "component catalogue schema {} is not 1", catalogue.schema);
    ensure!(catalogue.product == PRODUCT, "component catalogue is for {}, not {PRODUCT}", catalogue.product);
    ensure!(catalogue.revision >= 1, "component catalogue revision is zero");
    ensure!(!catalogue.updated_at.trim().is_empty(), "component catalogue has no updated_at");
    for (id, component) in &mut catalogue.components {
        ensure!(!id.trim().is_empty(), "component catalogue has an empty component id");
        match component {
            ComponentOverride::Single(file) => {
                file.sha256 = file.sha256.to_ascii_lowercase();
                check_file(id, file)?;
            }
            ComponentOverride::Files { files } => {
                ensure!(!files.is_empty(), "component {id}: no files");
                for (path, file) in files.iter_mut() {
                    ensure!(!path.trim().is_empty(), "component {id}: an empty file key");
                    file.sha256 = file.sha256.to_ascii_lowercase();
                    check_file(id, file)?;
                }
            }
        }
    }
    Ok(catalogue)
}

fn parse(json: &[u8]) -> Result<Catalogue> {
    let catalogue: Catalogue = serde_json::from_slice(json).context("read the component catalogue")?;
    normalize(catalogue)
}

fn verify(json: &[u8], signature: &[u8]) -> Result<Catalogue> {
    verify_with_keys(json, signature, PUBLIC_KEYS)
}

fn verify_with_keys(json: &[u8], signature: &[u8], keys: &[&str]) -> Result<Catalogue> {
    use base64::Engine;
    ensure!(json.len() <= LIMIT, "the component catalogue is larger than {LIMIT} bytes");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(signature.trim_ascii())
        .context("the component catalogue signature is not base64")?;
    let text = std::str::from_utf8(&decoded).context("the component catalogue signature is not text")?;
    let signature = minisign_verify::Signature::decode(text).context("read the component catalogue signature")?;
    let signed = keys.iter().any(|key| {
        minisign_verify::PublicKey::from_base64(key).is_ok_and(|key| key.verify(json, &signature, false).is_ok())
    });
    ensure!(signed, "the component catalogue signature does not match");
    parse(json)
}

fn built_in() -> Arc<Loaded> {
    static BUILT: std::sync::OnceLock<Arc<Loaded>> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(|| {
            Arc::new(Loaded {
                catalogue: verify(BUILT_IN, BUILT_IN_SIGNATURE).expect("the built-in component catalogue is signed"),
                json: BUILT_IN.to_vec(),
                signature: BUILT_IN_SIGNATURE.to_vec(),
                source: "built-in",
            })
        })
        .clone()
}

fn current() -> Arc<Loaded> {
    STORE.current()
}

fn cache_dir(root: &Path) -> PathBuf {
    root.join("components").join(FORMAT)
}

fn stage_snapshot(dir: &Path, json: &[u8], signature: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut next = tempfile::NamedTempFile::new_in(dir)?;
    next.write_all(signature.trim_ascii())?;
    next.write_all(b"\n")?;
    next.write_all(json)?;
    next.as_file().sync_all()?;
    Ok(next)
}

fn snapshot_parts(bytes: &[u8]) -> Result<(&[u8], &[u8])> {
    let mut parts = bytes.splitn(2, |byte| *byte == b'\n');
    let signature = parts.next().context("the cached catalogue has no signature")?;
    let json = parts.next().context("the cached catalogue has no JSON")?;
    Ok((json, signature))
}

fn read_snapshot(path: &Path) -> Result<Option<(Catalogue, Vec<u8>, Vec<u8>)>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let (json, signature) = match snapshot_parts(&bytes) {
        Ok(parts) => parts,
        Err(error) => {
            tracing::warn!("[components] rejected cached snapshot {}: {error:#}", path.display());
            return Ok(None);
        }
    };
    match verify(json, signature) {
        Ok(catalogue) => Ok(Some((catalogue, json.to_vec(), signature.to_vec()))),
        Err(error) => {
            tracing::warn!("[components] rejected cached snapshot {}: {error:#}", path.display());
            Ok(None)
        }
    }
}

/// Use the newest verified catalogue already on this computer. A broken or stale snapshot is ignored;
/// it never replaces the signed catalogue built into the binary.
pub(crate) fn load_downloaded(root: &Path) {
    if let Err(error) = STORE.load_cached(root) {
        tracing::warn!("[components] the downloaded catalogue was rejected: {error:#}");
        *STORE.refresh_error.lock().expect("component refresh error") = Some(format!("{error:#}"));
    }
}
async fn fetch(client: &reqwest::Client, url: String) -> Result<Vec<u8>> {
    let response = client
        .get(&url)
        .header("Cache-Control", "no-cache")
        .send()
        .await
        .with_context(|| format!("download {url}"))?
        .error_for_status()?;
    let bytes = response.bytes().await?;
    ensure!(bytes.len() <= LIMIT, "{url} is larger than {LIMIT} bytes");
    Ok(bytes.to_vec())
}

/// Download and verify the published catalogue. A bad signature, another product, or a revision
/// that does not advance is a refusal and leaves the active catalogue untouched.
pub(crate) async fn refresh(root: &Path) -> Result<ChannelState> {
    let client = reqwest::Client::builder().timeout(REFRESH_TIMEOUT).build()?;
    let mut failures = Vec::new();
    for &url in URLS {
        let attempt = async {
            let json = fetch(&client, url.to_owned()).await?;
            let signature = fetch(&client, format!("{url}.sig")).await?;
            let catalogue = verify(&json, &signature)?;
            let active = STORE.current();
            if catalogue.revision == active.catalogue.revision {
                *STORE.refresh_error.lock().expect("component refresh error") = None;
                return Ok(active.catalogue.revision);
            }
            STORE.publish(root, &json, &signature, catalogue)
        };
        match tokio::time::timeout(REFRESH_TIMEOUT, attempt).await {
            Ok(Ok(_)) => {
                *STORE.checked.lock().expect("component check") = Some((chrono::Utc::now().timestamp(), url));
                return Ok(state(root));
            }
            Ok(Err(error)) => failures.push(format!("{url}: {error:#}")),
            Err(_) => failures.push(format!("{url}: no answer in {} s", REFRESH_TIMEOUT.as_secs())),
        }
    }
    let error = format!("the component catalogue could not be refreshed: {}", failures.join("; "));
    *STORE.refresh_error.lock().expect("component refresh error") = Some(error.clone());
    bail!(error)
}

/// Roll back to the previous verified snapshot. The replaced snapshot becomes the previous one,
/// so a mistaken rollback can itself be rolled back.
pub(crate) fn rollback(root: &Path) -> Result<ChannelState> {
    STORE.rollback(root)?;
    Ok(state(root))
}

fn override_entries(catalogue: &Catalogue) -> usize {
    catalogue
        .components
        .values()
        .map(|component| match component {
            ComponentOverride::Single(_) => 1,
            ComponentOverride::Files { files } => files.len(),
        })
        .sum()
}

/// Channel status for `GET /setup/catalogue`.
pub(crate) fn state(root: &Path) -> ChannelState {
    let loaded = current();
    let checked = *STORE.checked.lock().expect("component check");
    let refresh_error = STORE.refresh_error.lock().expect("component refresh error").clone();
    let can_rollback = read_snapshot(&cache_dir(root).join(PREVIOUS_SNAPSHOT)).ok().flatten().is_some();
    ChannelState {
        revision: loaded.catalogue.revision,
        updated_at: loaded.catalogue.updated_at.clone(),
        source: loaded.source,
        can_rollback,
        status: if refresh_error.is_some() {
            "error".into()
        } else if loaded.source == "downloaded" {
            "updated".into()
        } else {
            "built-in".into()
        },
        overrides_count: override_entries(&loaded.catalogue),
        built_in_revision: built_in().catalogue.revision,
        checked_at: checked.map(|(at, _)| at),
        checked_url: checked.map(|(_, url)| url),
        refresh_error,
    }
}

#[derive(Clone, Copy)]
struct Builds {
    audio: Build,
    llama: Build,
    qwen: Option<Build>,
}

impl Builds {
    fn key(self, id: &'static str) -> Option<&'static str> {
        Some(match id {
            "llama" => match self.llama {
                Build::Cuda13 => "llama",
                Build::Cuda12 => "llama-cuda12",
                Build::Vulkan => "llama-vulkan",
                Build::Cpu => "llama-cpu",
                Build::Metal => "llama-metal",
            },
            "higgs-engine" => match self.audio {
                Build::Cuda13 => "audiocpp-cuda13",
                Build::Cuda12 => "audiocpp-cuda12",
                Build::Vulkan => "audiocpp-vulkan",
                Build::Cpu => "audiocpp-cpu",
                Build::Metal => "audiocpp-metal",
            },
            "qwen3-tts-cuda" => match self.qwen {
                Some(Build::Cuda13) => "qwen3-tts-cuda13",
                Some(Build::Cuda12) => "qwen3-tts-cuda12",
                _ => return None,
            },
            _ => id,
        })
    }
}

fn entry_override<'a>(
    catalogue: &'a Catalogue,
    component: &str,
    key: &str,
    dest_rel: &str,
    index: usize,
    total: usize,
) -> Option<&'a FileOverride> {
    let from_entry = |entry: &'a ComponentOverride| -> Option<&'a FileOverride> {
        match entry {
            ComponentOverride::Single(file) if total == 1 => Some(file),
            ComponentOverride::Files { files } => files
                .get(dest_rel)
                .or_else(|| files.get(&index.to_string()))
                .or_else(|| dest_rel.rsplit('/').next().and_then(|name| files.get(name))),
            ComponentOverride::Single(_) => None,
        }
    };
    let os = std::env::consts::OS;
    let lookup = |id: &str| catalogue.components.get(id).and_then(from_entry);
    if let Some(pin) = lookup(&format!("{key}@{os}")) {
        return Some(pin);
    }
    // On macOS the single llama build occupies speech_setup's CPU slot.
    if os == "macos" && key == "llama-metal" {
        if let Some(pin) = lookup("llama-cpu@macos") {
            return Some(pin);
        }
    }
    if os == "macos" && matches!(key, "llama-metal" | "llama-cpu" | "audiocpp-metal") {
        if let Some(pin) = lookup(&format!("{component}@{os}")) {
            return Some(pin);
        }
    }
    if let Some(pin) = lookup(key)
        .or_else(|| lookup(&format!("{key}:{dest_rel}")))
        .or_else(|| lookup(&format!("{key}/{dest_rel}")))
        .or_else(|| lookup(&format!("{key}[{index}]")))
    {
        return Some(pin);
    }
    match component {
        // Both Qwen builds install the very same library path.
        "qwen3-tts-cuda" => None,
        "llama" | "higgs-engine" => {
            // Only the full path in the original group distinguishes its build-specific archives.
            let platform = format!("{component}@{os}");
            let grouped = |id: &str| match catalogue.components.get(id)? {
                ComponentOverride::Files { files } => files.get(dest_rel),
                ComponentOverride::Single(_) => None,
            };
            let mut pins = [
                grouped(&platform),
                grouped(component),
                lookup(&format!("{component}:{dest_rel}")),
                lookup(&format!("{component}/{dest_rel}")),
            ].into_iter().flatten();
            let first = pins.next()?;
            pins.all(|pin| pin == first).then_some(first)
        }
        _ => {
            let os_suffix = format!("@{os}");
            catalogue.components.iter()
                .filter(|(id, _)| !id.contains('@') || id.ends_with(&os_suffix))
                .find_map(|(_, entry)| match entry {
                    ComponentOverride::Files { files } => files.get(dest_rel),
                    ComponentOverride::Single(_) => None,
                })
        }
    }
}

fn leak(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct CacheKey {
    digest: [u8; 32],
    component: &'static str,
    variant: &'static str,
    files: (usize, usize),
    markers: (usize, usize),
}

struct Tables {
    files: &'static [FileSpec],
    markers: &'static [Marker],
    size: u64,
}

fn replacement_tables(catalogue: &Catalogue, component: &Component, variant: &str) -> Option<Tables> {
    let mut files = None;
    let mut markers = None;
    for (index, file) in component.files.iter().enumerate() {
        let Some(pin) = entry_override(catalogue, component.id, variant, file.dest_rel, index, component.files.len()) else {
            continue;
        };
        if pin.url == file.url && pin.size == file.size && pin.sha256 == file.sha256 {
            continue;
        }
        let updated = &mut files.get_or_insert_with(|| component.files.to_vec())[index];
        if pin.url != file.url {
            updated.url = leak(&pin.url);
        }
        if pin.sha256 != file.sha256 {
            updated.sha256 = leak(&pin.sha256);
        }
        updated.size = pin.size;
        if file.extract == Extract::None {
            for (i, marker) in component.markers.iter().enumerate() {
                if marker.rel == file.dest_rel && marker.expect != 0 && marker.expect != pin.size {
                    markers.get_or_insert_with(|| component.markers.to_vec())[i].expect = pin.size;
                }
            }
        }
    }
    let files = files?;
    Some(Tables {
        size: files.iter().map(|file| file.size).sum(),
        files: Box::leak(files.into_boxed_slice()),
        markers: match markers {
            Some(markers) => Box::leak(markers.into_boxed_slice()),
            None => component.markers,
        },
    })
}

/// Register the catalogue as speech-setup's manifest transform once: every manifest() caller inside
/// speech-setup then already sees the overrides, and nothing is applied twice.
pub(crate) fn register_manifest_transform() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| speech_setup::set_manifest_transform(apply_manifest));
}

pub(crate) fn apply_manifest(manifest: Vec<Component>) -> Vec<Component> {
    let builds = Builds {
        audio: speech_setup::build::build(),
        llama: speech_setup::llama_build(),
        qwen: speech_setup::build::build_for("gpu").ok(),
    };
    apply_to_manifest(&current(), builds, manifest)
}

fn apply_to_manifest(loaded: &Loaded, builds: Builds, mut manifest: Vec<Component>) -> Vec<Component> {
    use sha2::Digest;
    static CACHE: Mutex<BTreeMap<CacheKey, Option<Tables>>> = Mutex::new(BTreeMap::new());
    // A revision number can be reused after rollback, but not for the same cache entry.
    let digest = sha2::Sha256::digest(&loaded.json).into();
    let mut cache = CACHE.lock().expect("component override cache");
    for component in &mut manifest {
        let Some(variant) = builds.key(component.id) else {
            continue;
        };
        let key = CacheKey {
            digest,
            component: component.id,
            variant,
            files: (component.files.as_ptr() as usize, component.files.len()),
            markers: (component.markers.as_ptr() as usize, component.markers.len()),
        };
        // Construct static tables under the lock so concurrent status requests share one allocation.
        let cached = cache.entry(key).or_insert_with(|| replacement_tables(&loaded.catalogue, component, variant));
        if let Some(tables) = cached {
            component.size = tables.size;
            component.files = tables.files;
            component.markers = tables.markers;
        }
    }
    manifest
}

fn error_response(status: StatusCode, code: &'static str, error: anyhow::Error) -> Response {
    (status, Json(json!({ "code": code, "detail": format!("{error:#}") }))).into_response()
}

pub(crate) async fn catalogue_status(AxumState(st): AxumState<crate::AppState>) -> Json<ChannelState> {
    Json(state(&st.repo_root))
}

pub(crate) async fn catalogue_refresh(AxumState(st): AxumState<crate::AppState>) -> Response {
    match refresh(&st.repo_root).await {
        Ok(status) => Json(status).into_response(),
        Err(error) => error_response(StatusCode::BAD_GATEWAY, "catalogue_refresh_failed", error),
    }
}

pub(crate) async fn catalogue_rollback(AxumState(st): AxumState<crate::AppState>) -> Response {
    match rollback(&st.repo_root) {
        Ok(status) => Json(status).into_response(),
        Err(error) if error.to_string().contains("no previous verified") => {
            error_response(StatusCode::CONFLICT, "no_rollback", error)
        }
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "rollback_failed", error),
    }
}

#[cfg(test)]
mod variants;

#[cfg(test)]
mod tests {
    use super::*;
    use super::variants::{fixture, replacement, BUILDS};

    // A throwaway key generated only for these tests; it is not one of PUBLIC_KEYS.
    const TEST_PUBLIC_KEY: &str = "RWQ72uHf3eW0hiQ4U/2P9eAx90Yv1mgp6hmRAjrX02GpuW/ih+a3OP1l";
    const TEST_JSON: &str = concat!(
        r#"{"schema":1,"product":"speech-studio","revision":2,"updated_at":"2026-12-10","components":{"langid":{"url":"https://example.org/langid.onnx","size":123,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","mirrors":[]}}}"#,
        "\n"
    );
    const TEST_SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRNzJ1SGYzZVcwaHV4SG5PcHVKRS9uNWFRMzJYOUpOVWNhd3hpUE9lSWw5MzV5U1VpckZCQ0JRYlc5akVSTDFPTnBnemtzQ0xyVVhIVFZsaWd6S3BzSk9YY0VucTdSdHdRPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2OTMyMjYxCWZpbGU6dGVzdC1jYXRhbG9ndWUuanNvbgpkRDBwRUduTjRQdGFCV2Nrb2hCT0VPQS9JMFhYNk1HcmJmWTVDR21tWWZBUG94UUloT3NTZThpUzdJNzQ0M25xQnJRVkNsUDJ1dWtqVGltZThRZ3lDQT09Cg==";

    #[test]
    fn a_newer_signed_revision_is_published_and_the_previous_snapshot_is_kept() {
        let catalogue = verify_with_keys(TEST_JSON.as_bytes(), TEST_SIGNATURE.as_bytes(), &[TEST_PUBLIC_KEY]).unwrap();
        assert_eq!(catalogue.revision, 2);
        let root = tempfile::tempdir().unwrap();
        let store = CatalogueStore::new();
        store.publish(root.path(), TEST_JSON.as_bytes(), TEST_SIGNATURE.as_bytes(), catalogue).unwrap();
        assert_eq!(store.current().catalogue.revision, 2);
        let dir = root.path().join("components/1");
        assert!(dir.join(SNAPSHOT).is_file());
        assert!(dir.join(PREVIOUS_SNAPSHOT).is_file());
        let previous = std::fs::read(dir.join(PREVIOUS_SNAPSHOT)).unwrap();
        let (json, signature) = snapshot_parts(&previous).unwrap();
        assert_eq!(verify(json, signature).unwrap().revision, built_in().catalogue.revision);
        let changed = apply_to_manifest(&store.current(), BUILDS, speech_setup::manifest());
        let langid = changed.iter().find(|component| component.id == "langid").unwrap();
        assert_eq!(langid.files[0].url, "https://example.org/langid.onnx");
        assert_eq!(langid.files[0].size, 123);
        assert_eq!(langid.files[0].sha256, "a".repeat(64));
        store.rollback(root.path()).unwrap();
        assert_eq!(store.current().catalogue.revision, built_in().catalogue.revision);
    }

    #[test]
    fn the_built_in_catalogue_verifies() {
        let catalogue = verify(BUILT_IN, BUILT_IN_SIGNATURE).unwrap();
        assert_eq!(catalogue.schema, 1);
        assert_eq!(catalogue.product, PRODUCT);
        assert!(catalogue.revision >= 1);
        assert!(!catalogue.components.is_empty());
    }

    #[test]
    fn one_changed_byte_breaks_the_signature() {
        let mut json = BUILT_IN.to_vec();
        let digit = json.iter().position(u8::is_ascii_digit).unwrap();
        json[digit] = if json[digit] == b'9' { b'8' } else { json[digit] + 1 };
        assert!(verify(&json, BUILT_IN_SIGNATURE).is_err());
    }

    #[test]
    fn another_product_is_refused_before_any_override_is_used() {
        let mut catalogue: serde_json::Value = serde_json::from_slice(BUILT_IN).unwrap();
        catalogue["product"] = "yue2-studio".into();
        let error = parse(&serde_json::to_vec(&catalogue).unwrap()).unwrap_err();
        assert!(error.to_string().contains("not speech-studio"), "{error:#}");
    }

    #[test]
    fn stale_revisions_are_refused_without_replacing_the_active_catalogue() {
        let root = tempfile::tempdir().unwrap();
        let store = CatalogueStore::new();
        let error = store.publish(root.path(), BUILT_IN, BUILT_IN_SIGNATURE, built_in().catalogue.clone()).unwrap_err();
        assert!(error.to_string().contains("not newer"), "{error:#}");
        assert_eq!(store.current().catalogue.revision, built_in().catalogue.revision);
        assert!(!root.path().join("components/1").join(SNAPSHOT).exists());
    }

    #[test]
    fn a_component_override_replaces_url_size_and_hash_in_the_manifest() {
        let base = speech_setup::manifest();
        let one = base
            .iter()
            .find(|component| component.delivery == speech_setup::Delivery::Download && component.files.len() == 1)
            .unwrap();
        let id = one.id;
        let mut catalogue = built_in().catalogue.clone();
        catalogue.components.insert(id.into(), ComponentOverride::Single(replacement("https://example.org/model.bin")));
        let changed = apply_to_manifest(&fixture(catalogue), BUILDS, base);
        let changed = changed.iter().find(|component| component.id == id).unwrap();
        assert_eq!(changed.files[0].url, "https://example.org/model.bin");
        assert_eq!(changed.files[0].size, 123);
        assert_eq!(changed.files[0].sha256, "a".repeat(64));
        assert_eq!(changed.size, changed.files.iter().map(|file| file.size).sum::<u64>());
    }

    #[test]
    fn snapshots_round_trip_and_a_missing_rollback_is_explicit() {
        let root = tempfile::tempdir().unwrap();
        let dir = cache_dir(root.path());
        std::fs::create_dir_all(&dir).unwrap();
        stage_snapshot(&dir, BUILT_IN, BUILT_IN_SIGNATURE).unwrap().persist(dir.join(PREVIOUS_SNAPSHOT)).unwrap();
        let (catalogue, json, _) = read_snapshot(&dir.join(PREVIOUS_SNAPSHOT)).unwrap().unwrap();
        assert_eq!(catalogue.revision, built_in().catalogue.revision);
        assert_eq!(json, BUILT_IN);
        let store = CatalogueStore::new();
        assert!(store.rollback(root.path()).is_ok());
        std::fs::remove_file(dir.join(PREVIOUS_SNAPSHOT)).unwrap();
        let error = store.rollback(root.path()).unwrap_err();
        assert!(error.to_string().contains("no previous verified"), "{error:#}");
    }

    #[cfg(windows)]
    #[test]
    fn the_seed_format_represents_every_windows_download() {
        let mut components = BTreeMap::new();
        for download in speech_setup::windows_downloads() {
            if let [file] = download.files {
                components.insert(
                    download.id.to_string(),
                    ComponentOverride::Single(FileOverride {
                        url: file.url.into(),
                        size: file.size,
                        sha256: file.sha256.into(),
                        mirrors: vec![],
                    }),
                );
            } else {
                let files = download
                    .files
                    .iter()
                    .map(|file| {
                        (
                            file.dest_rel.to_string(),
                            FileOverride { url: file.url.into(), size: file.size, sha256: file.sha256.into(), mirrors: vec![] },
                        )
                    })
                    .collect();
                components.insert(download.id.to_string(), ComponentOverride::Files { files });
            }
        }
        assert!(components.len() > 20);
    }
}
