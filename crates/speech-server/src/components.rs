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
use std::sync::{Arc, Mutex};

pub(crate) mod amphion;
pub(crate) mod capabilities;
mod channel;
mod families;
pub(crate) mod packages;
pub(crate) use channel::ChannelState;
use channel::STORE;

// The legacy component slot and the loader use one basename. Keep package
// destinations disjoint until the validated files enter a generation directory.
const QWEN_CUDA_PATHS: &[(&str, &str, &str, &str)] = &[
    ("qwen3-tts-cuda12", "windows", "models/qwen3-tts/cuda12/ggml-cuda.dll", "models/qwen3-tts/ggml-cuda.dll"),
    ("qwen3-tts-cuda13", "windows", "models/qwen3-tts/cuda13/ggml-cuda.dll", "models/qwen3-tts/ggml-cuda.dll"),
    ("qwen3-tts-cuda12", "linux", "models/qwen3-tts/cuda12/libggml-cuda.so", "models/qwen3-tts/libggml-cuda.so"),
    ("qwen3-tts-cuda13", "linux", "models/qwen3-tts/cuda13/libggml-cuda.so", "models/qwen3-tts/libggml-cuda.so"),
];

pub(crate) fn qwen_flat_module(unit: &str, path: &str) -> Option<&'static str> {
    QWEN_CUDA_PATHS.iter().find_map(|&(id, _, source, flat)|
        (unit == id && path == source).then_some(flat))
}

#[cfg(test)]
fn qwen_module_path(unit: &str, platform: &str, path: &str) -> Option<&'static str> {
    QWEN_CUDA_PATHS.iter().find_map(|&(id, os, source, flat)|
        (unit == id && platform == os && path == flat).then_some(source))
}

#[test]
fn qwen_module_paths_are_specific_to_the_selected_bundle() {
    for &(id, os, source, flat) in QWEN_CUDA_PATHS {
        assert_eq!(qwen_module_path(id, os, flat), Some(source));
        assert_eq!(qwen_flat_module(id, source), Some(flat));
        assert_eq!(qwen_flat_module(id, flat), None);
        assert_eq!(qwen_flat_module("qwen3-tts-engine", source), None);
        assert_eq!(qwen_module_path(id, "macos", flat), None);
        assert_eq!(qwen_module_path(id, os, source), None);
        let other = if id.ends_with("12") { "qwen3-tts-cuda13" } else { "qwen3-tts-cuda12" };
        assert_eq!(qwen_flat_module(other, source), None);
        assert_ne!(qwen_module_path(other, os, flat), Some(source));
    }
}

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

#[derive(Debug, Deserialize)]
struct Envelope {
    #[serde(flatten)]
    catalogue: Catalogue,
    #[serde(default, deserialize_with = "packages::present")]
    packages: Option<speech_setup::package_catalogue::Catalogue>,
}

impl std::ops::Deref for Envelope {
    type Target = Catalogue;

    fn deref(&self) -> &Catalogue {
        &self.catalogue
    }
}

#[derive(Debug)]
struct Loaded {
    catalogue: Envelope,
    json: Vec<u8>,
    // Immutable after verification. Every replacement gets its own cell.
    package_digest: std::sync::OnceLock<[u8; 32]>,
    signature: Vec<u8>,
    source: &'static str,
}

fn valid_sha256(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap();
    !authority.is_empty()
        && !authority.contains('@')
        && !url.contains('\\')
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
        && reqwest::Url::parse(url).is_ok_and(|parsed| parsed.has_host())
}

fn check_file(id: &str, file: &FileOverride) -> Result<()> {
    ensure!(file.size > 0, "component {id}: size is zero");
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

fn parse(json: &[u8]) -> Result<Envelope> {
    let mut envelope: Envelope = serde_json::from_slice(json)
        .map_err(|_| anyhow::anyhow!("invalid component catalogue document"))?;
    envelope.catalogue = normalize(envelope.catalogue)?;
    Ok(envelope)
}

fn verify(json: &[u8], signature: &[u8]) -> Result<Envelope> {
    verify_with_keys(json, signature, PUBLIC_KEYS)
}

fn verify_with_keys(json: &[u8], signature: &[u8], keys: &[&str]) -> Result<Envelope> {
    ensure!(json.len() <= LIMIT, "the component catalogue is larger than {LIMIT} bytes");
    let trusted = keys.iter().filter_map(|key| minisign_verify::PublicKey::from_base64(key).ok());
    verify_signature(json, signature, trusted, "component catalogue")?;
    parse(json)
}

fn verify_signature(
    bytes: &[u8],
    signature: &[u8],
    mut keys: impl Iterator<Item = minisign_verify::PublicKey>,
    subject: &str,
) -> Result<()> {
    use base64::Engine;
    ensure!(signature.len() <= LIMIT, "the {subject} signature is larger than {LIMIT} bytes");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(signature.trim_ascii())
        .with_context(|| format!("the {subject} signature is not base64"))?;
    let text = std::str::from_utf8(&decoded).with_context(|| format!("the {subject} signature is not text"))?;
    let signature = minisign_verify::Signature::decode(text).with_context(|| format!("read the {subject} signature"))?;
    ensure!(keys.any(|key| key.verify(bytes, &signature, false).is_ok()), "the {subject} signature does not match");
    Ok(())
}

/// Verify the local Tauri NSIS bundle and its adjacent .sig against the desktop configuration.
pub fn verify_windows_updater(installer: &Path) -> Result<()> {
    use base64::Engine;
    let config: serde_json::Value = serde_json::from_str(include_str!("../../../desktop/src-tauri/tauri.conf.json"))
        .context("invalid desktop configuration")?;
    let product = config["productName"].as_str().context("missing desktop product name")?;
    let version = config["version"].as_str().context("missing desktop version")?;
    let expected = format!("{product}_{version}_x64-setup.exe");
    ensure!(installer.file_name() == Some(expected.as_ref()), "expected NSIS installer {expected}");
    let encoded = config["plugins"]["updater"]["pubkey"].as_str().context("missing updater public key")?;
    let decoded = base64::engine::general_purpose::STANDARD.decode(encoded).context("invalid updater public key encoding")?;
    let text = std::str::from_utf8(&decoded).context("invalid updater public key text")?;
    let key = minisign_verify::PublicKey::decode(text).context("invalid updater public key")?;
    verify_updater_pair(installer, key)
}

fn verify_updater_pair(installer: &Path, key: minisign_verify::PublicKey) -> Result<()> {
    let signature_path = installer.with_added_extension("sig");
    let metadata = signature_path.symlink_metadata().context("cannot access NSIS signature")?;
    ensure!(metadata.is_file() && metadata.len() <= LIMIT as u64, "invalid NSIS signature file");
    let signature = std::fs::read(signature_path).context("cannot read NSIS signature")?;
    ensure!(!signature.trim_ascii().is_empty(), "empty NSIS signature");
    ensure!(installer.symlink_metadata().context("cannot access NSIS installer")?.is_file(), "invalid NSIS installer file");
    let bytes = std::fs::read(installer).context("cannot read NSIS installer")?;
    ensure!(!bytes.is_empty(), "empty NSIS installer");
    verify_signature(&bytes, &signature, std::iter::once(key), "NSIS installer")
}

fn built_in() -> Arc<Loaded> {
    static BUILT: std::sync::OnceLock<Arc<Loaded>> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(|| {
            Arc::new(Loaded {
                catalogue: verify(BUILT_IN, BUILT_IN_SIGNATURE).expect("the built-in component catalogue is signed"),
                json: BUILT_IN.to_vec(),
                package_digest: Default::default(),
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

pub(crate) fn load_downloaded(root: &Path) {
    STORE.load_cached(root);
}

#[derive(Debug)]
pub struct CandidateChanged;

impl std::fmt::Display for CandidateChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the component catalogue candidate changed; check again")
    }
}

impl std::error::Error for CandidateChanged {}

pub(crate) async fn check_candidate(root: &Path, offline: bool) -> Result<ChannelState> {
    let permit = if offline { None } else { crate::automatic_update_permit() };
    check_channel(&STORE, root, CheckMode::Candidate(permit), channel::download_pair).await
}

enum CheckMode {
    Candidate(Option<crate::UpdatePermit>),
    WindowRefresh,
}

async fn check_channel<F, Fut>(
    store: &channel::CatalogueStore,
    root: &Path,
    mode: CheckMode,
    download: F,
) -> Result<ChannelState>
where
    F: Fn(&'static str) -> Fut,
    Fut: std::future::Future<Output = Result<(Vec<u8>, Vec<u8>), channel::Failure>>,
{
    match mode {
        CheckMode::WindowRefresh => store.check(root, false, true, download).await,
        CheckMode::Candidate(None) => store.check(root, true, false, download).await,
        CheckMode::Candidate(Some(permit)) => {
            match permit.run(store.check(root, false, false, download)).await {
                Some(result) => result,
                None => {
                    let mut state = store.state(root);
                    state.check_status = "offline";
                    Ok(state)
                }
            }
        }
    }
}

pub(crate) fn accept_candidate(root: &Path, revision: u64, digest: &str) -> Result<ChannelState> {
    STORE.accept(root, revision, digest)
}

pub(crate) async fn refresh(root: &Path) -> Result<ChannelState> {
    check_channel(&STORE, root, CheckMode::WindowRefresh, channel::download_pair).await
}

/// Roll back to the previous verified snapshot. The replaced snapshot becomes the previous one,
/// so a mistaken rollback can itself be rolled back.
pub(crate) fn rollback(root: &Path) -> Result<ChannelState> {
    STORE.rollback(root)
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
    STORE.state(root)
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
    packages::Snapshot::current().manifest(builds, manifest)
}

#[cfg(test)]
fn apply_to_manifest(loaded: &Loaded, builds: Builds, manifest: Vec<Component>) -> Vec<Component> {
    use sha2::Digest;
    transform(loaded, sha2::Sha256::digest(&loaded.json).into(), builds, manifest)
}

fn transform(loaded: &Loaded, digest: [u8; 32], builds: Builds, mut manifest: Vec<Component>) -> Vec<Component> {
    static CACHE: Mutex<BTreeMap<CacheKey, Option<Tables>>> = Mutex::new(BTreeMap::new());
    // A revision number can be reused after rollback, but not for the same cache entry.
    let packages = loaded.catalogue.packages.as_ref().map(|doc| {
        let ids = doc.units().iter().map(|unit| unit.unit_id.as_str()).collect::<std::collections::BTreeSet<_>>();
        (doc, ids, packages::destinations(&manifest))
    });
    manifest.retain_mut(|component| {
        if let Some((doc, ids, owners)) = &packages {
            if component.delivery != speech_setup::Delivery::Download || component.external_url.is_some() {
                return true;
            }
            let variant = builds.key(component.id).filter(|&key| key != component.id && ids.contains(key));
            let grouped = ids.contains(component.id);
            if grouped || variant.is_some() {
                let backend = match component.id {
                    "qwen3-tts-cuda" => builds.qwen,
                    "llama" => Some(builds.llama),
                    "audiocpp-cpu" => Some(Build::Cpu),
                    "audiocpp-vulkan" => Some(Build::Vulkan),
                    "audiocpp-cuda12" => Some(Build::Cuda12),
                    "audiocpp-cuda13" => Some(Build::Cuda13),
                    "audiocpp-metal" => Some(Build::Metal),
                    "higgs-engine" => Some(builds.audio),
                    _ => Some(Build::Cpu),
                };
                let result = backend.context("backend_unavailable").and_then(|build| {
                    ensure!(!grouped || variant.is_none(), "ambiguous_package");
                    let unit_id = variant.unwrap_or(component.id);
                    packages::project_default(doc, build, unit_id, component, digest, owners)
                });
                if let Err(error) = result {
                    tracing::warn!(component = component.id, %error, "package unavailable");
                    return false;
                }
                return true;
            }
        }
        let Some(variant) = builds.key(component.id) else {
            return true;
        };
        let key = CacheKey {
            digest,
            component: component.id,
            variant,
            files: (component.files.as_ptr() as usize, component.files.len()),
            markers: (component.markers.as_ptr() as usize, component.markers.len()),
        };
        // Construct static tables under the lock so concurrent status requests share one allocation.
        let mut cache = CACHE.lock().expect("component override cache");
        let cached = cache.entry(key).or_insert_with(|| replacement_tables(&loaded.catalogue, component, variant));
        if let Some(tables) = cached {
            component.size = tables.size;
            component.files = tables.files;
            component.markers = tables.markers;
        }
        true
    });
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
mod publication;
#[cfg(test)]
mod upgrade_tests;

#[cfg(test)]
mod variants;

#[cfg(test)]
mod tests {
    use super::*;
    use super::variants::{fixture, replacement, BUILDS};

    #[tokio::test]
    async fn candidate_requires_an_uninterrupted_grant_but_window_refresh_is_explicit() {
        use std::cell::Cell;
        let root = tempfile::tempdir().unwrap();
        let store = channel::CatalogueStore::new(TEST_KEYS);
        let (access, _) = tokio::sync::watch::channel(false);
        let candidate = || CheckMode::Candidate(crate::UpdatePermit::acquire(&access));
        let sends = Cell::new(0);
        let download = |_| async {
            sends.set(sends.get() + 1);
            tokio::task::yield_now().await;
            sends.set(sends.get() + 1);
            Ok((TEST_JSON.as_bytes().to_vec(), TEST_SIGNATURE.as_bytes().to_vec()))
        };
        let check = |mode| check_channel(&store, root.path(), mode, download);
        for _ in 0..3 {
            assert_eq!(check(candidate()).await.unwrap().check_status, "offline");
        }
        access.send_replace(true);
        let queued = candidate();
        access.send_replace(false);
        access.send_replace(true);
        assert_eq!(check(queued).await.unwrap().check_status, "offline");
        assert_eq!(sends.get(), 0);
        let mut running = std::pin::pin!(check(candidate()));
        assert!(futures_util::poll!(&mut running).is_pending());
        assert_eq!(sends.get(), URLS.len());
        access.send_replace(false);
        access.send_replace(true);
        assert_eq!(running.await.unwrap().check_status, "offline");
        assert_eq!(sends.get(), URLS.len());
        assert!(store.state(root.path()).checked_at.is_none());
        let checked = check(candidate()).await.unwrap();
        assert_eq!(checked.candidate.unwrap().revision, 2);
        assert_eq!(checked.revision, 1);
        access.send_replace(false);
        assert_eq!(check(CheckMode::WindowRefresh).await.unwrap().revision, 2);
        assert_eq!(sends.get(), 5 * URLS.len());
    }

    // A throwaway key generated only for these tests; it is not one of PUBLIC_KEYS.
    const TEST_PUBLIC_KEY: &str = "RWQ72uHf3eW0hiQ4U/2P9eAx90Yv1mgp6hmRAjrX02GpuW/ih+a3OP1l";
    pub(super) const TEST_KEYS: &[&str] = &[PUBLIC_KEYS[0], TEST_PUBLIC_KEY];
    pub(super) const TEST_JSON: &str = concat!(
        r#"{"schema":1,"product":"speech-studio","revision":2,"updated_at":"2026-12-10","components":{"langid":{"url":"https://example.org/langid.onnx","size":123,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","mirrors":[]}}}"#,
        "\n"
    );
    pub(super) const TEST_SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRNzJ1SGYzZVcwaHV4SG5PcHVKRS9uNWFRMzJYOUpOVWNhd3hpUE9lSWw5MzV5U1VpckZCQ0JRYlc5akVSTDFPTnBnemtzQ0xyVVhIVFZsaWd6S3BzSk9YY0VucTdSdHdRPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2OTMyMjYxCWZpbGU6dGVzdC1jYXRhbG9ndWUuanNvbgpkRDBwRUduTjRQdGFCV2Nrb2hCT0VPQS9JMFhYNk1HcmJmWTVDR21tWWZBUG94UUloT3NTZThpUzdJNzQ0M25xQnJRVkNsUDJ1dWtqVGltZThRZ3lDQT09Cg==";

    #[test]
    fn updater_checks_exact_bytes_and_does_not_trust_the_fixture_key() {
        let root = tempfile::tempdir().unwrap();
        let config: serde_json::Value = serde_json::from_str(include_str!("../../../desktop/src-tauri/tauri.conf.json")).unwrap();
        let product = config["productName"].as_str().unwrap();
        let version = config["version"].as_str().unwrap();
        let installer = root.path().join(format!("{product}_{version}_x64-setup.exe"));
        let signature = installer.with_added_extension("sig");
        std::fs::write(&installer, TEST_JSON).unwrap();
        std::fs::write(&signature, TEST_SIGNATURE).unwrap();
        let check = || verify_updater_pair(&installer, minisign_verify::PublicKey::from_base64(TEST_PUBLIC_KEY).unwrap());
        check().unwrap();
        let foreign = verify_windows_updater(&installer).unwrap_err();
        assert_eq!(foreign.to_string(), "the NSIS installer signature does not match");
        let wrong_name = root.path().join("Speech Studio_0.0.0_x64-setup.exe");
        assert!(verify_windows_updater(&wrong_name).unwrap_err().to_string().starts_with("expected NSIS installer"));

        let mut bytes = TEST_JSON.as_bytes().to_vec();
        *bytes.last_mut().unwrap() = b' ';
        std::fs::write(&installer, &bytes).unwrap();
        assert_eq!(check().unwrap_err().to_string(), "the NSIS installer signature does not match");
        std::fs::write(&installer, &bytes[..bytes.len() - 1]).unwrap();
        assert_eq!(check().unwrap_err().to_string(), "the NSIS installer signature does not match");
        std::fs::write(&installer, []).unwrap();
        assert_eq!(check().unwrap_err().to_string(), "empty NSIS installer");
        std::fs::remove_file(&installer).unwrap();
        assert_eq!(check().unwrap_err().to_string(), "cannot access NSIS installer");
    }

    #[test]
    fn updater_requires_a_valid_adjacent_signature() {
        let root = tempfile::tempdir().unwrap();
        let installer = root.path().join("test-setup.exe");
        std::fs::write(&installer, TEST_JSON).unwrap();
        std::fs::write(installer.with_extension("sig"), TEST_SIGNATURE).unwrap();
        let check = || verify_updater_pair(&installer, minisign_verify::PublicKey::from_base64(TEST_PUBLIC_KEY).unwrap());
        assert_eq!(check().unwrap_err().to_string(), "cannot access NSIS signature");
        for invalid in ["", "   ", "not base64!", "bm90IGEgc2lnbmF0dXJl", &TEST_SIGNATURE[..64]] {
            std::fs::write(installer.with_added_extension("sig"), invalid).unwrap();
            assert!(check().is_err());
        }
    }

    #[tokio::test]
    async fn a_newer_signed_revision_is_published_and_the_previous_snapshot_is_kept() {
        let catalogue = verify_with_keys(TEST_JSON.as_bytes(), TEST_SIGNATURE.as_bytes(), &[TEST_PUBLIC_KEY]).unwrap();
        assert_eq!(catalogue.revision, 2);
        let root = tempfile::tempdir().unwrap();
        let store = channel::CatalogueStore::new(TEST_KEYS);
        store.check(root.path(), false, true, |_| async {
            Ok((TEST_JSON.as_bytes().to_vec(), TEST_SIGNATURE.as_bytes().to_vec()))
        }).await.unwrap();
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
    fn signatures_bind_exact_catalogues() {
        let json = TEST_JSON.as_bytes();
        let signature = TEST_SIGNATURE.as_bytes();
        assert_eq!(verify_with_keys(BUILT_IN, BUILT_IN_SIGNATURE, TEST_KEYS).unwrap().revision, 1);
        assert_eq!(verify_with_keys(json, signature, TEST_KEYS).unwrap().revision, 2);
        for (bytes, foreign) in [(json, BUILT_IN_SIGNATURE), (BUILT_IN, signature)] {
            let error = verify_with_keys(bytes, foreign, TEST_KEYS).unwrap_err();
            assert_eq!(error.to_string(), "the component catalogue signature does not match");
        }
        assert!(verify(json, signature).is_err());
    }

    #[test]
    fn one_changed_byte_breaks_the_signature() {
        let mut json = BUILT_IN.to_vec();
        let digit = json.iter().position(u8::is_ascii_digit).unwrap();
        json[digit] = if json[digit] == b'9' { b'8' } else { json[digit] + 1 };
        let error = verify(&json, BUILT_IN_SIGNATURE).unwrap_err();
        assert_eq!(error.to_string(), "the component catalogue signature does not match");
    }

    #[test]
    fn another_product_is_refused_before_any_override_is_used() {
        let mut catalogue: serde_json::Value = serde_json::from_slice(BUILT_IN).unwrap();
        catalogue["product"] = "yue2-studio".into();
        let error = parse(&serde_json::to_vec(&catalogue).unwrap()).unwrap_err();
        assert!(error.to_string().contains("not speech-studio"), "{error:#}");
    }

    #[tokio::test]
    async fn refresh_preserves_snapshots() {
        let json = TEST_JSON.as_bytes();
        let signature = TEST_SIGNATURE.as_bytes();
        for (rollback, bytes, sig, expected) in [
            (false, json, BUILT_IN_SIGNATURE, "rejected"),
            (false, BUILT_IN, signature, "rejected"),
            (false, json, signature, "current"),
            (false, BUILT_IN, BUILT_IN_SIGNATURE, "stale"),
            (true, json, signature, "stale"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let store = channel::CatalogueStore::new(TEST_KEYS);
            let initial = store.state(root.path());
            let published = store.check(root.path(), false, true, |_| async {
                Ok((json.to_vec(), signature.to_vec()))
            }).await.unwrap();
            assert_eq!((published.revision, published.highest_revision), (2, 2));
            let dir = cache_dir(root.path());
            let snapshots = || [SNAPSHOT, PREVIOUS_SNAPSHOT].map(|name| std::fs::read(dir.join(name)).unwrap());
            let mut before = snapshots();
            assert_eq!(snapshot_parts(&before[0]).unwrap(), (json, signature));
            assert_eq!(snapshot_parts(&before[1]).unwrap(), (BUILT_IN, BUILT_IN_SIGNATURE.trim_ascii()));
            let active = if rollback {
                let restored = store.rollback(root.path()).unwrap();
                assert_eq!((restored.revision, restored.highest_revision), (1, 2));
                assert_eq!(restored.digest, initial.digest);
                before.swap(0, 1);
                assert_eq!(snapshots(), before);
                restored
            } else {
                published
            };
            let pair = snapshot_parts(&before[0]).unwrap();
            let current = store.current();
            assert_eq!((current.json.as_slice(), current.signature.as_slice()), pair);

            let result = store.check(root.path(), false, true, |_| async {
                Ok((bytes.to_vec(), sig.to_vec()))
            }).await;
            if expected == "current" {
                let unchanged = result.unwrap();
                assert_eq!(unchanged.check_status, "current");
                assert!(unchanged.candidate.is_none());
            } else {
                let error = result.unwrap_err();
                let reason = if expected == "stale" { "not newer" } else { "signature" };
                assert!(error.to_string().contains(reason), "{error:#}");
            }
            let state = store.state(root.path());
            assert_eq!(state.check_status, expected);
            assert!(state.candidate.is_none());
            assert_eq!(state.revision, active.revision);
            assert_eq!(state.digest, active.digest);
            assert_eq!(state.highest_revision, 2);
            let current = store.current();
            assert_eq!((current.json.as_slice(), current.signature.as_slice()), pair);
            assert_eq!(snapshots(), before);
        }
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
        let previous = channel::read_snapshot(&dir.join(PREVIOUS_SNAPSHOT), PUBLIC_KEYS).unwrap().unwrap();
        assert_eq!(previous.catalogue.revision, built_in().catalogue.revision);
        assert_eq!(previous.json, BUILT_IN);
        let store = channel::CatalogueStore::new(PUBLIC_KEYS);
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
