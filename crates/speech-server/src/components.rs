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
    // Presentation belongs to the signed revision, never to a second feed.
    #[serde(default)]
    listing: BTreeMap<String, Listing>,

    #[serde(flatten)]
    catalogue: Catalogue,
    #[serde(default, deserialize_with = "packages::present")]
    packages: Option<speech_setup::package_catalogue::Catalogue>,
}

#[derive(Debug, Deserialize, Serialize, Default)]
#[serde(default)]
struct Listing {
    section: String,
    family: String,
    variant_group: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    featured: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    release_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    published_at: Option<String>,
    languages: Vec<String>,
    title: BTreeMap<String, String>,
    purpose: BTreeMap<String, String>,
    hidden: bool,
}

pub(crate) fn listing() -> serde_json::Value {
    let active = current();
    json!({"revision":active.catalogue.revision, "items":active.catalogue.listing})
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
    #[cfg(test)]
    if tests::HISTORICAL.get() {
        return tests::revision_one();
    }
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

    // The transition tests use Tokio's current-thread runtime, including cache reopens.
    thread_local! {
        pub(super) static HISTORICAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[must_use]
    pub(super) struct HistoricalChannel;

    pub(super) fn historical_channel() -> HistoricalChannel {
        assert!(!HISTORICAL.replace(true));
        HistoricalChannel
    }

    impl Drop for HistoricalChannel {
        fn drop(&mut self) {
            HISTORICAL.set(false);
        }
    }

    pub(super) fn revision_one() -> Arc<Loaded> {
        static FIRST: std::sync::OnceLock<Arc<Loaded>> = std::sync::OnceLock::new();
        FIRST.get_or_init(|| {
            let catalogue = verify(REVISION_ONE, REVISION_ONE_SIGNATURE).unwrap();
            assert_eq!(catalogue.revision, 1);
            Arc::new(Loaded {
                catalogue,
                json: REVISION_ONE.to_vec(),
                signature: REVISION_ONE_SIGNATURE.to_vec(),
                package_digest: Default::default(),
                source: "built-in",
            })
        }).clone()
    }

    #[tokio::test]
    async fn candidate_requires_an_uninterrupted_grant_but_window_refresh_is_explicit() {
        let _history = historical_channel();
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
        // Only seed the channel with r1; manifest projection needs the shipped package baseline.
        {
            let _history = historical_channel();
            store.load_cached(root.path());
        }
        let initial = store.current();
        assert_eq!(initial.catalogue.revision, 1);
        assert!(initial.catalogue.packages.is_none());
        store.check(root.path(), false, true, |_| async {
            Ok((TEST_JSON.as_bytes().to_vec(), TEST_SIGNATURE.as_bytes().to_vec()))
        }).await.unwrap();
        assert_eq!(store.current().catalogue.revision, 2);
        let dir = root.path().join("components/1");
        assert!(dir.join(SNAPSHOT).is_file());
        assert!(dir.join(PREVIOUS_SNAPSHOT).is_file());
        let previous = std::fs::read(dir.join(PREVIOUS_SNAPSHOT)).unwrap();
        let (json, signature) = snapshot_parts(&previous).unwrap();
        assert_eq!(verify(json, signature).unwrap().revision, 1);
        assert_eq!(json, initial.json.as_slice());
        let changed = apply_to_manifest(&store.current(), BUILDS, speech_setup::manifest());
        let langid = changed.iter().find(|component| component.id == "langid").unwrap();
        assert_eq!(langid.files[0].url, "https://example.org/langid.onnx");
        assert_eq!(langid.files[0].size, 123);
        assert_eq!(langid.files[0].sha256, "a".repeat(64));
        store.rollback(root.path()).unwrap();
        assert_eq!(store.current().catalogue.revision, 1);
        assert_eq!(store.current().json, initial.json);
    }

    #[test]
    fn the_built_in_catalogue_verifies() {
        let catalogue = verify(BUILT_IN, BUILT_IN_SIGNATURE).unwrap();
        assert_eq!(catalogue.schema, 1);
        assert_eq!(catalogue.product, PRODUCT);
        assert_eq!(catalogue.revision, 3);
        assert_eq!(built_in().json, BUILT_IN);
        assert_eq!(built_in().signature, BUILT_IN_SIGNATURE);
        assert!(!catalogue.components.is_empty());
    }

    #[test]
    fn signatures_bind_exact_catalogues() {
        let json = TEST_JSON.as_bytes();
        let signature = TEST_SIGNATURE.as_bytes();
        assert_eq!(verify_with_keys(BUILT_IN, BUILT_IN_SIGNATURE, TEST_KEYS).unwrap().revision, 3);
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
        let _history = historical_channel();
        let json = TEST_JSON.as_bytes();
        let signature = TEST_SIGNATURE.as_bytes();
        for (rollback, bytes, sig, expected) in [
            (false, json, REVISION_ONE_SIGNATURE, "rejected"),
            (false, REVISION_ONE, signature, "rejected"),
            (false, json, signature, "current"),
            (false, REVISION_ONE, REVISION_ONE_SIGNATURE, "stale"),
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
            assert_eq!(snapshot_parts(&before[1]).unwrap(), (REVISION_ONE, REVISION_ONE_SIGNATURE));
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
        let mut catalogue = revision_one().catalogue.clone();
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

    // docs/components/1 at 83101627a. The final newline is part of the signed JSON.
    pub(super) const REVISION_ONE_SIGNATURE: &[u8] = b"dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTVnh5QVBqbUh5NC9UK0UwMDhyUTNFQnhJUVlUc2NndXlrUktYWk9CMEN2VmJTSmpwUHVLV013bTlkSG4wdmNDYjV4NjlKT1REbVZ2ajRmSWJwRjFGUCthQ1ptV1djWFFZPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2OTMyMDIwCWZpbGU6Y29tcG9uZW50cy5qc29uCkNXamRNWGUwOHRUVW9xbzNnME0vUUYxLzVHU0RvOURlUzhuS1QzTkJQL201UUlyR096N1VsZHBwa2ZrYWY2SlhPTnhsMStzeXJ1Q3FsK0UrMjNEWkR3PT0K";
    pub(super) const REVISION_ONE: &[u8] = br##"{
  "schema": 1,
  "product": "speech-studio",
  "revision": 1,
  "updated_at": "2026-12-10",
  "components": {
    "asr-gguf-gigaam-multilingual": {
      "url": "https://huggingface.co/handy-computer/gigaam-multilingual-v2-e2e-rnnt-gguf/resolve/900498822f139362454a97a487a9e9778ca57b01/gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf",
      "size": 465101952,
      "sha256": "787de12c943d14c947376447260da75272e92a1ff3eb981203b3985fb82379b6",
      "mirrors": []
    },
    "asr-gguf-gigaam-v4": {
      "url": "https://huggingface.co/handy-computer/gigaam-v4-e2e-rnnt-gguf/resolve/442d9ac7b0e71f6db48ad8021600a51bf48509c8/gigaam-v4-e2e-rnnt-Q6_K.gguf",
      "size": 198385536,
      "sha256": "2a026b8f602b657009440404c58babff079ca459d947f2af9b481e6e0cb2a38b",
      "mirrors": []
    },
    "asr-gguf-nemotron": {
      "url": "https://huggingface.co/handy-computer/nemotron-3.5-asr-streaming-0.6b-gguf/resolve/53ce288f69326b415aeef030cfcb02a08a8096dd/nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf",
      "size": 751094240,
      "sha256": "b94545b313b3223fda7b2857a52681da813935c2127643d1e9ff0c23d988089c",
      "mirrors": []
    },
    "audio8": {
      "url": "https://huggingface.co/Hansda/Audio8-TTS-Realistic-Air-GGUF/resolve/10f8bcf54be8b20b53abaaa1a074a62b34089ab2/Audio8-TTS-Realistic-Air-Q8_0.gguf",
      "size": 1495693728,
      "sha256": "b679845dbced6cbf6d4642c7260372dc2c422d96e0e568eaac860a778dd7702e",
      "mirrors": []
    },
    "audiocpp-cpu@windows": {
      "files": {
        "tools/audiocpp-cpu/_server.zip": {
          "url": "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cpu-x64.zip",
          "size": 23394709,
          "sha256": "3264e9ec94c41e85ca3733422c98e2a49152e79d8c15b3fb71278215d291b62e",
          "mirrors": []
        }
      }
    },
    "audiocpp-cuda12@windows": {
      "files": {
        "tools/audiocpp-cuda12/_server.zip": {
          "url": "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cuda12-x64.zip",
          "size": 189343484,
          "sha256": "17dd9fbdd60b1c1b9ced2109d88b8ad70bcbba6d0598a826fca00ef7f6c2a0e1",
          "mirrors": []
        }
      }
    },
    "audiocpp-vulkan@windows": {
      "files": {
        "tools/audiocpp-vulkan/_server.zip": {
          "url": "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-vulkan-x64.zip",
          "size": 40680890,
          "sha256": "74325ed6eaa0c2839c10cb27ac4ed98869eea16ba8bdbd6a0dfbb88cdc9b43fe",
          "mirrors": []
        }
      }
    },
    "bsroformer-engine@windows": {
      "url": "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-cuda13-x64.zip",
      "size": 119910622,
      "sha256": "151d8d38a2159107c17c9b528261a0be89d5f85a73110594056e938697b64d1b",
      "mirrors": []
    },
    "bsroformer-engine-cpu@windows": {
      "url": "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-cpu-x64.zip",
      "size": 3047972,
      "sha256": "d2fa6bbfd7174edb23114f1774aa9039c59207e8163f2af1adb1a0e573e1c2cf",
      "mirrors": []
    },
    "bsroformer-engine-cuda12@windows": {
      "url": "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-cuda12-x64.zip",
      "size": 173175311,
      "sha256": "a7df43938ce9aebe6106768214076b4194af40d0ca9dfa98ea70252903ebecc2",
      "mirrors": []
    },
    "bsroformer-engine-vulkan@windows": {
      "url": "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-vulkan-x64.zip",
      "size": 25702070,
      "sha256": "12ca40c094e1feb69b4c9de512c694681ed7bed55260c6d86bd1e6755ae58755",
      "mirrors": []
    },
    "crisperwhisper-turbo": {
      "files": {
        "models/crisperwhisper2-turbo/LICENSE.md": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/LICENSE.md",
          "size": 17784,
          "sha256": "42f43bf4dc72ef422f91f6ca143f4514e21a68b353940d99091c1addcd0aee79",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/README.md": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/README.md",
          "size": 10974,
          "sha256": "ddc82a301a1b59035eefcc1a8b2ec90d56257104df7365b00493c58135a6b029",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/added_tokens.json": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/added_tokens.json",
          "size": 35319,
          "sha256": "228ddf33a2c2b94033dc0fad8e7847b554b1c9f7d2054f5455ffd562b6a30dc7",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/config.json": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/config.json",
          "size": 1211,
          "sha256": "9d823d0eacddfc5ee920fac73897abfd29fbecac7d9e49b5d8e7f0bd63a56144",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/generation_config.json": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/generation_config.json",
          "size": 3880,
          "sha256": "e20fb70a44ce2b3cb3b2bbbea852e064638563b072719640a286d2a6865066e1",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/merges.txt": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/merges.txt",
          "size": 493869,
          "sha256": "2df2990a395e35e8dfbc7511e08c12d56018d8d04691e0133e5d63b21e154dc6",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/model.safetensors": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/model.safetensors",
          "size": 1617907538,
          "sha256": "0121a185b87ada7497f22dfbcd6c86b5f599b69dfcc8676e37f36447caf0b630",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/normalizer.json": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/normalizer.json",
          "size": 52666,
          "sha256": "bf1c507dc8724ca9cf9903640dacfb69dae2f00edee4f21ceba106a7392f26dd",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/preprocessor_config.json": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/preprocessor_config.json",
          "size": 357,
          "sha256": "654cf18d3e163b948ceaf9766da56ce0b52de265d58673cf61c9376f126bd499",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/special_tokens_map.json": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/special_tokens_map.json",
          "size": 2186,
          "sha256": "baea4ea09372eb4fca86b4e4346139fd73cb807d5087e9de0948e971739c3e74",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/tokenizer.json": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/tokenizer.json",
          "size": 3937105,
          "sha256": "00e6dce8d06acafefaea8d5d1e57e89c69b3237d08ecbe2bf6eb7124e248bcde",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/tokenizer_config.json": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/tokenizer_config.json",
          "size": 288287,
          "sha256": "3089ab61ce4745667a41e91620081cd3e7d61a9ae1f79fdf91b1bc8983916f4e",
          "mirrors": []
        },
        "models/crisperwhisper2-turbo/vocab.json": {
          "url": "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/vocab.json",
          "size": 835528,
          "sha256": "6788c80b082e9b0d1393147d3a3e62ba19285ac0c82ace8e5ef00f37ead58971",
          "mirrors": []
        }
      }
    },
    "cuda-runtime@windows": {
      "files": {
        "models/higgs-engine/_cublas.whl": {
          "url": "https://files.pythonhosted.org/packages/a3/df/f1246959833e2c437db8be3e5b477f66b87f8817821ed40de6c7561c9a36/nvidia_cublas-13.8.0.4-py3-none-win_amd64.whl",
          "size": 423266897,
          "sha256": "8c5494423bb8a46822cb6b0cb95d7fa4be2d7b96a31155dff083839ec8297910",
          "mirrors": []
        },
        "models/higgs-engine/_cudart.whl": {
          "url": "https://files.pythonhosted.org/packages/86/00/d5436004268f049214193659ebc36550b5ef3925c3d13b4cc980e13be6f5/nvidia_cuda_runtime-13.4.92-py3-none-win_amd64.whl",
          "size": 2778543,
          "sha256": "08dca5e4aba480c2fd5b55075c0fa71b84ef9dcf0521f2d58baa14a803a7311c",
          "mirrors": []
        },
        "models/higgs-engine/_cufft.zip": {
          "url": "https://developer.download.nvidia.com/compute/cuda/redist/libcufft/windows-x86_64/libcufft-windows-x86_64-12.4.0.43-archive.zip",
          "size": 159602693,
          "sha256": "69d0ad8dc3a1be66f01a748a8206d0ceaafa56939474663fbe790dc3e91d2009",
          "mirrors": []
        }
      }
    },
    "cuda12-runtime@windows": {
      "files": {
        "models/cuda12-runtime/_cublas.whl": {
          "url": "https://files.pythonhosted.org/packages/20/e2/fc9a0e985249d873150276d5afb02e39a66817fedbf1a385724393e505ed/nvidia_cublas_cu12-12.9.2.10-py3-none-win_amd64.whl",
          "size": 553162896,
          "sha256": "623f43027d40d44ceadf0043f002bd25cf353e8f13ce90b9a87057019f560661",
          "mirrors": []
        },
        "models/cuda12-runtime/_cudart.whl": {
          "url": "https://files.pythonhosted.org/packages/59/df/e7c3a360be4f7b93cee39271b792669baeb3846c58a4df6dfcf187a7ffab/nvidia_cuda_runtime_cu12-12.9.79-py3-none-win_amd64.whl",
          "size": 3591604,
          "sha256": "8e018af8fa02363876860388bd10ccb89eb9ab8fb0aa749aaf58430a9f7c4891",
          "mirrors": []
        },
        "models/cuda12-runtime/_cufft.whl": {
          "url": "https://files.pythonhosted.org/packages/20/ee/29955203338515b940bd4f60ffdbc073428f25ef9bfbce44c9a066aedc5c/nvidia_cufft_cu12-11.4.1.4-py3-none-win_amd64.whl",
          "size": 200067309,
          "sha256": "8e5bfaac795e93f80611f807d42844e8e27e340e0cde270dcb6c65386d795b80",
          "mirrors": []
        }
      }
    },
    "cudnn@windows": {
      "url": "https://files.pythonhosted.org/packages/87/6a/e55ff0ac26a5c6e2b21f41c9d04ad096b4ed6da593fba7e25845c61b0532/nvidia_cudnn_cu13-9.27.0.42-py3-none-win_amd64.whl",
      "size": 436469905,
      "sha256": "7d96f634adafd55c72231eb0500ca77ab109ec8ebff7b33000b76e081bc4558e",
      "mirrors": []
    },
    "dpdfnet": {
      "url": "https://huggingface.co/Ceva-IP/DPDFNet/resolve/dd6818d00f50c836fed43a6243ebe49116de5964/onnx/dpdfnet2_48khz_hr.onnx",
      "size": 10493337,
      "sha256": "7f0575a5cec0ba4ffd8f8bd657e06d007e4ccdd955d76faab922b9d3291dc14b",
      "mirrors": []
    },
    "drama3@windows": {
      "files": {
        "models/drama-engine/drama_engine.dll": {
          "url": "https://github.com/timoncool/drama-rs/releases/download/engine-0.1.3/drama_engine.dll",
          "size": 32075264,
          "sha256": "677133f63605d72e3eceb148eb1fd3eee72f0aae02b65750da59bf60d041793f",
          "mirrors": []
        },
        "models/drama3/.gitattributes": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/.gitattributes",
          "size": 1570,
          "sha256": "34448b82c17d60fec9b65b1f093c115ddbaadc04beb1b0140b6bfed2e012a930",
          "mirrors": []
        },
        "models/drama3/LICENSE": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/LICENSE",
          "size": 19685,
          "sha256": "733a32442087acbda12ecafe8e71eb8ee5890c89b50ce7ac4ea3777faa3c823e",
          "mirrors": []
        },
        "models/drama3/NOTICE": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/NOTICE",
          "size": 1121,
          "sha256": "a513aae85e0f74a5d0a7a6ca4fe2627fd5556bdc0e0076412f21a2296e5d3fe0",
          "mirrors": []
        },
        "models/drama3/README.md": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/README.md",
          "size": 3137,
          "sha256": "e3c9172d892f7031663cb60c9fc616d8dca799b9d5b5c896dbfd1df0bc9551e8",
          "mirrors": []
        },
        "models/drama3/codec.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/codec.safetensors",
          "size": 837939684,
          "sha256": "84bb73df0d9fe192018ecd5e5cddffebcad21b3c2f28e30ec2e1d5fc15083a41",
          "mirrors": []
        },
        "models/drama3/drama.json": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/drama.json",
          "size": 5307,
          "sha256": "4fe5640dd94e208e696935aeb19710b073caf3aafb726a4b3e667ee7f1f92a3f",
          "mirrors": []
        },
        "models/drama3/globals.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/globals.safetensors",
          "size": 1050177916,
          "sha256": "1b3dbea1286ac4a0cb9f75671c1aed6e0d51da2e0218c1586a8ffa9fb179f886",
          "mirrors": []
        },
        "models/drama3/layer00.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer00.safetensors",
          "size": 491594072,
          "sha256": "6541d5e1bd20cacd532a78ac46d19f5a3ef9c4ec880ada97f0eaa7f3f5db5c05",
          "mirrors": []
        },
        "models/drama3/layer01.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer01.safetensors",
          "size": 491594072,
          "sha256": "7000cc6aead0bffd686dcfd7c94d4e3cb8d04ec37d16576c42c883371725d0de",
          "mirrors": []
        },
        "models/drama3/layer02.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer02.safetensors",
          "size": 491594072,
          "sha256": "383b9d5afbedfcf058a63cebbb98130418b2015b3b408e8d02946d6fc4b4ec84",
          "mirrors": []
        },
        "models/drama3/layer03.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer03.safetensors",
          "size": 484941240,
          "sha256": "4734df7ad21bcedaa0566a730d932db54a08dd7a501937a693f07e87c15f833b",
          "mirrors": []
        },
        "models/drama3/layer04.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer04.safetensors",
          "size": 491594072,
          "sha256": "9a40ac54d3aba510eebc0956952e4e1c266e3796b9cf509c974023c5b529a532",
          "mirrors": []
        },
        "models/drama3/layer05.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer05.safetensors",
          "size": 491594072,
          "sha256": "bd0c8c665a7fcd31bdc8b1d0d7c0b7a2176d04b245234b13c2812189330495bd",
          "mirrors": []
        },
        "models/drama3/layer06.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer06.safetensors",
          "size": 491594072,
          "sha256": "a90d446c3a3f919da83002b871f132521064164b433b506becfdc6021b709caf",
          "mirrors": []
        },
        "models/drama3/layer07.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer07.safetensors",
          "size": 484941240,
          "sha256": "265ad99ec624e82f513d2263593b8bbc5fd51067f8eef948fed101f6dbee76d7",
          "mirrors": []
        },
        "models/drama3/layer08.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer08.safetensors",
          "size": 491594072,
          "sha256": "d428ad1704c59adfc9f4a703c3c1090dfb8acf925c4def6df2d8ce3ae427eae3",
          "mirrors": []
        },
        "models/drama3/layer09.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer09.safetensors",
          "size": 491594072,
          "sha256": "8a4650096f0ebf418bf348c2a12605bf552656c9497a0d5b5de9ed33c5a9eb32",
          "mirrors": []
        },
        "models/drama3/layer10.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer10.safetensors",
          "size": 491594072,
          "sha256": "2ec2fa321ff483b962be2db48369d0e867fb3bb853ba476867108ef9bbb8027e",
          "mirrors": []
        },
        "models/drama3/layer11.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer11.safetensors",
          "size": 484941240,
          "sha256": "2c734336b700fdf43cd4c5da21ffce819669b291b0f282482b4741d1e174c987",
          "mirrors": []
        },
        "models/drama3/layer12.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer12.safetensors",
          "size": 491594072,
          "sha256": "584c5c6c126c6c02247688afb7d8bdc20b62cb8318504e151a1f4f20431fb422",
          "mirrors": []
        },
        "models/drama3/layer13.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer13.safetensors",
          "size": 491594072,
          "sha256": "2b93cddc4718a0801d18153e6254f932df53bb65f923a454c63e22553d0d2998",
          "mirrors": []
        },
        "models/drama3/layer14.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer14.safetensors",
          "size": 491594072,
          "sha256": "3e2b5bcd065e2a3a8f23db7442fcc0ed2def45b9a45ef7733cb5cf5dcd567017",
          "mirrors": []
        },
        "models/drama3/layer15.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer15.safetensors",
          "size": 484941240,
          "sha256": "7ae3cd1138be5741c854bb5833a79b45f3a075da38da4d3091d05323a0f6f65c",
          "mirrors": []
        },
        "models/drama3/layer16.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer16.safetensors",
          "size": 491594072,
          "sha256": "c2a1f91e6dad93feaac77f2bfced4cb11eab64917cccc5b90da893c8cceb9303",
          "mirrors": []
        },
        "models/drama3/layer17.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer17.safetensors",
          "size": 491594072,
          "sha256": "9963861e30334e6e338af27fadbe09edac6a5e5a8e497703d0389b04d65fc7b9",
          "mirrors": []
        },
        "models/drama3/layer18.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer18.safetensors",
          "size": 491594072,
          "sha256": "a59bd2b492afdaaea1f8839dbf3917a61af7da9decccd3df95fa9762fdec9827",
          "mirrors": []
        },
        "models/drama3/layer19.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer19.safetensors",
          "size": 484941240,
          "sha256": "ab0aebd5f49d357e257f363dec847fd8a2acf1e9a9dd4b00673a20a1df6026aa",
          "mirrors": []
        },
        "models/drama3/layer20.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer20.safetensors",
          "size": 491594072,
          "sha256": "fad98d824c1a48fbd695b1478339d366bbec776ff2b81187ea6092103eb76c89",
          "mirrors": []
        },
        "models/drama3/layer21.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer21.safetensors",
          "size": 491594072,
          "sha256": "b9cfc9357749d2917601cbc46a36c21f2e6421071e26525a58bfb1219160ce1e",
          "mirrors": []
        },
        "models/drama3/layer22.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer22.safetensors",
          "size": 491594072,
          "sha256": "8047125966fae6c68c5877d32143468b0d1356315b4ad884085f12354bab2cef",
          "mirrors": []
        },
        "models/drama3/layer23.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer23.safetensors",
          "size": 484941240,
          "sha256": "2fb6032e99495b69c88f696f7b394cd173b4f6653c2e8821ea906f0c3b6ce6d4",
          "mirrors": []
        },
        "models/drama3/layer24.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer24.safetensors",
          "size": 491594072,
          "sha256": "8ab72775ec73f6a6d4c03563b5247a206ca43d68cc5a15d6b49866642ee4e829",
          "mirrors": []
        },
        "models/drama3/layer25.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer25.safetensors",
          "size": 491594072,
          "sha256": "7adb4c2e25aab02979a2a66f9e722750a81bc81b952759323a304fa50155051e",
          "mirrors": []
        },
        "models/drama3/layer26.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer26.safetensors",
          "size": 491594072,
          "sha256": "3183953c8f728446f070459f5339fe15ac97cb8d58a3dad3e4e035096ed39467",
          "mirrors": []
        },
        "models/drama3/layer27.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer27.safetensors",
          "size": 484941240,
          "sha256": "3bd9566925b16fdaebbafcfca7f87933388410eeefeeacbcc694b9f19c8c8c77",
          "mirrors": []
        },
        "models/drama3/layer28.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer28.safetensors",
          "size": 491594072,
          "sha256": "2095bc8e0b53ec8737605d73f41b392ddae53332d99cc6ca18c72c9c9c5967d4",
          "mirrors": []
        },
        "models/drama3/layer29.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer29.safetensors",
          "size": 491594072,
          "sha256": "ff9133c5fb2510d44bc86ff47861e8c7cab992b27be33768fb36c8c0754bdf54",
          "mirrors": []
        },
        "models/drama3/layer30.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer30.safetensors",
          "size": 491594072,
          "sha256": "31a56962fba00360cc4f8785d4530321bc65217ea9adc69e294edc85e09cd256",
          "mirrors": []
        },
        "models/drama3/layer31.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer31.safetensors",
          "size": 484941240,
          "sha256": "d6fb33473b61f81457318b2de4de5d6ff102a4db13fa27a42a7415a23232f909",
          "mirrors": []
        },
        "models/drama3/layer32.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer32.safetensors",
          "size": 491594072,
          "sha256": "d958faa82b5a713dbd0fc4d52b6190c23ce4bbb0b33a554c958bd96b2b4e58ab",
          "mirrors": []
        },
        "models/drama3/layer33.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer33.safetensors",
          "size": 491594072,
          "sha256": "9ae3497ec8f5098b86ab3449364476bf950b01c12b25334ba1af105705f65712",
          "mirrors": []
        },
        "models/drama3/layer34.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer34.safetensors",
          "size": 491594072,
          "sha256": "9d4b0aee182f40c2747708d3b8a6a05c5a93364a664e215559c63197d86d5a6d",
          "mirrors": []
        },
        "models/drama3/layer35.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer35.safetensors",
          "size": 484941240,
          "sha256": "1ef286bbb7bdf15cae350dc45dc43f89e8de435f88d8f18290d3c965c44b9eba",
          "mirrors": []
        },
        "models/drama3/layer36.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer36.safetensors",
          "size": 491594072,
          "sha256": "e097425a075c208948e558ded50c85fb3b680581d6c654e81ce1b657cbe385b5",
          "mirrors": []
        },
        "models/drama3/layer37.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer37.safetensors",
          "size": 491594072,
          "sha256": "050478806fbe737cf84a4ee57a1f99ebd8908e4b5dc474396079b6980118d7ae",
          "mirrors": []
        },
        "models/drama3/layer38.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer38.safetensors",
          "size": 491594072,
          "sha256": "16c4d89cf6421a66ab818bd70ae6ebb865f10fbb064b1bea7e4d55a13d92c77a",
          "mirrors": []
        },
        "models/drama3/layer39.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer39.safetensors",
          "size": 484941240,
          "sha256": "efadbb0557562ee96b1cdd0551b11c2cb390b31bbeb713e3fc33d4b76465ae0d",
          "mirrors": []
        },
        "models/drama3/tokenizer.json": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/tokenizer.json",
          "size": 20791070,
          "sha256": "0e9b9db76b2f0389b04b6ef057a2ac3b89100b7e96f2dd7034d19580a09654d6",
          "mirrors": []
        },
        "models/drama3/tower.safetensors": {
          "url": "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/tower.safetensors",
          "size": 1432245128,
          "sha256": "52b5ad6ff0b85375e7ab30c84fe46828b17dfe390b8548024e304305102c6908",
          "mirrors": []
        }
      }
    },
    "ffmpeg@windows": {
      "url": "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-09-30-13-08/ffmpeg-N-127021-ge0c94b2d1c-win64-gpl.zip",
      "size": 198589424,
      "sha256": "85c4a4636b93d681a07588ffa6f1d8f5c064d9c3fb0622066662906b6fd718a1",
      "mirrors": []
    },
    "gemma": {
      "files": {
        "models/mt/gemma-4-12b-it-qat-q4_0.gguf": {
          "url": "https://huggingface.co/google/gemma-4-12b-it-qat-q4_0-gguf/resolve/2b318d6ebebf093f50ca4376e858325f10703358/gemma-4-12b-it-qat-q4_0.gguf",
          "size": 6975877728,
          "sha256": "faff1a63667fac17ac5e777f47114688fcefea96e220e211aaa8d62c2c4561f1",
          "mirrors": []
        },
        "models/mt/mmproj-gemma-4-12b-it-qat-q4_0.gguf": {
          "url": "https://huggingface.co/google/gemma-4-12b-it-qat-q4_0-gguf/resolve/2b318d6ebebf093f50ca4376e858325f10703358/mmproj-gemma-4-12b-it-qat-q4_0.gguf",
          "size": 175115264,
          "sha256": "e70b0e5cd80323d5d588b4ed06780356b7b1ba03995a4b8164c6ae9db0ff5989",
          "mirrors": []
        }
      }
    },
    "gemma-q5_0": {
      "files": {
        "models/mt-q5_0/gemma-4-12b-it-Q5_K_M.gguf": {
          "url": "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/gemma-4-12b-it-Q5_K_M.gguf",
          "size": 8413574560,
          "sha256": "1bc633ec98817858bec10f73fa026481c9662449aae4b80a05dfb28ef784c278",
          "mirrors": []
        },
        "models/mt-q5_0/mmproj-F16.gguf": {
          "url": "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/mmproj-F16.gguf",
          "size": 175115840,
          "sha256": "91f086971e56d7a7d8d39e271873fccdb49541bd259d6e02c401a4f1cb7a219e",
          "mirrors": []
        }
      }
    },
    "gemma-q6_k": {
      "files": {
        "models/mt-q6_k/gemma-4-12b-it-Q6_K.gguf": {
          "url": "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/gemma-4-12b-it-Q6_K.gguf",
          "size": 9786021280,
          "sha256": "e1602ddc224c159584eb4c7d6a6c8d682fc6afb2efb8f76c10bfd63ba71436a2",
          "mirrors": []
        },
        "models/mt-q6_k/mmproj-F16.gguf": {
          "url": "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/mmproj-F16.gguf",
          "size": 175115840,
          "sha256": "91f086971e56d7a7d8d39e271873fccdb49541bd259d6e02c401a4f1cb7a219e",
          "mirrors": []
        }
      }
    },
    "gemma-q8_0": {
      "files": {
        "models/mt-q8_0/gemma-4-12b-it-Q8_0.gguf": {
          "url": "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/gemma-4-12b-it-Q8_0.gguf",
          "size": 12669646240,
          "sha256": "74d2d4f0b5b08ca8589d1a5f50e689c0984469f3cedbdc7d67458c6e9e35496a",
          "mirrors": []
        },
        "models/mt-q8_0/mmproj-F16.gguf": {
          "url": "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/mmproj-F16.gguf",
          "size": 175115840,
          "sha256": "91f086971e56d7a7d8d39e271873fccdb49541bd259d6e02c401a4f1cb7a219e",
          "mirrors": []
        }
      }
    },
    "higgs": {
      "files": {
        "models/higgs-q8_0/chat_template.jinja": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/chat_template.jinja",
          "size": 2427,
          "sha256": "44d5f08f3f72b837eaad09f13a54c1f9f4eb58d75240334548b7fd52a5437fa5",
          "mirrors": []
        },
        "models/higgs-q8_0/config.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/config.json",
          "size": 2755,
          "sha256": "2ead4442c079ee35c2123a5b197e126e18eccfc0bdb65d31c94767e75d7864d4",
          "mirrors": []
        },
        "models/higgs-q8_0/higgs_audio_v2_tokenizer_config.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/higgs_audio_v2_tokenizer_config.json",
          "size": 2251,
          "sha256": "1f96f10516c2bb59d5a127e04e659a331a50fb1684217b1492fabd1dc94def26",
          "mirrors": []
        },
        "models/higgs-q8_0/q8_0.gguf": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/q8_0.gguf",
          "size": 5519235296,
          "sha256": "b857344af06b1b2497f4f8c1d0f0c134d0eeaf9c089c0d28ae6e58084d90f901",
          "mirrors": []
        },
        "models/higgs-q8_0/tokenizer.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/tokenizer.json",
          "size": 11433924,
          "sha256": "eb883de2de5adc5113f1f02b54830a0ea7cd6ef191cde65c41aceb3737d4d1c1",
          "mirrors": []
        },
        "models/higgs-q8_0/tokenizer_config.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/tokenizer_config.json",
          "size": 1937,
          "sha256": "b4d632e1239569fb1829bf0bfa3c674fa54f22c42e9cb2669d77c438d4b4e02c",
          "mirrors": []
        }
      }
    },
    "higgs-q4_k_m": {
      "files": {
        "models/higgs-q4_k_m/chat_template.jinja": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/chat_template.jinja",
          "size": 2427,
          "sha256": "44d5f08f3f72b837eaad09f13a54c1f9f4eb58d75240334548b7fd52a5437fa5",
          "mirrors": []
        },
        "models/higgs-q4_k_m/config.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/config.json",
          "size": 2755,
          "sha256": "2ead4442c079ee35c2123a5b197e126e18eccfc0bdb65d31c94767e75d7864d4",
          "mirrors": []
        },
        "models/higgs-q4_k_m/higgs_audio_v2_tokenizer_config.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/higgs_audio_v2_tokenizer_config.json",
          "size": 2251,
          "sha256": "1f96f10516c2bb59d5a127e04e659a331a50fb1684217b1492fabd1dc94def26",
          "mirrors": []
        },
        "models/higgs-q4_k_m/q4_k_m.gguf": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/q4_k_m.gguf",
          "size": 4086922976,
          "sha256": "a6c8a9b5c8c72965865988c6ef411d32446aeb0df730f59e7bd4a3e801cea3a1",
          "mirrors": []
        },
        "models/higgs-q4_k_m/tokenizer.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/tokenizer.json",
          "size": 11433924,
          "sha256": "eb883de2de5adc5113f1f02b54830a0ea7cd6ef191cde65c41aceb3737d4d1c1",
          "mirrors": []
        },
        "models/higgs-q4_k_m/tokenizer_config.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/tokenizer_config.json",
          "size": 1937,
          "sha256": "b4d632e1239569fb1829bf0bfa3c674fa54f22c42e9cb2669d77c438d4b4e02c",
          "mirrors": []
        }
      }
    },
    "higgs-q6_k": {
      "files": {
        "models/higgs-q6_k/chat_template.jinja": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/chat_template.jinja",
          "size": 2427,
          "sha256": "44d5f08f3f72b837eaad09f13a54c1f9f4eb58d75240334548b7fd52a5437fa5",
          "mirrors": []
        },
        "models/higgs-q6_k/config.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/config.json",
          "size": 2755,
          "sha256": "2ead4442c079ee35c2123a5b197e126e18eccfc0bdb65d31c94767e75d7864d4",
          "mirrors": []
        },
        "models/higgs-q6_k/higgs_audio_v2_tokenizer_config.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/higgs_audio_v2_tokenizer_config.json",
          "size": 2251,
          "sha256": "1f96f10516c2bb59d5a127e04e659a331a50fb1684217b1492fabd1dc94def26",
          "mirrors": []
        },
        "models/higgs-q6_k/q6_k.gguf": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/q6_k.gguf",
          "size": 5023637248,
          "sha256": "764399ced4439adaf3d5d3ca95720276b8ab06fc92a6439f9ce28f3ad671ba4c",
          "mirrors": []
        },
        "models/higgs-q6_k/tokenizer.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/tokenizer.json",
          "size": 11433924,
          "sha256": "eb883de2de5adc5113f1f02b54830a0ea7cd6ef191cde65c41aceb3737d4d1c1",
          "mirrors": []
        },
        "models/higgs-q6_k/tokenizer_config.json": {
          "url": "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/tokenizer_config.json",
          "size": 1937,
          "sha256": "b4d632e1239569fb1829bf0bfa3c674fa54f22c42e9cb2669d77c438d4b4e02c",
          "mirrors": []
        }
      }
    },
    "langid": {
      "url": "https://huggingface.co/handy-computer/lang-id-voxlingua107-ecapa-gguf/resolve/e59f0f3847e77723b7d58447ef9456fa0c7e9436/lang-id-voxlingua107-ecapa-Q8_0.gguf",
      "size": 26693632,
      "sha256": "063e6cb0af3d53085fc7d68356dfde5ecee2ffa7bc79855f7e4ff930081bfe3a",
      "mirrors": []
    },
    "llama@windows": {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-cuda-13.5-x64.zip",
      "size": 235704026,
      "sha256": "3b15a668b8babfc45914ff85b1a5e8ec9fc3927dced4fd530be07074913a7e18",
      "mirrors": []
    },
    "llama-cpu@windows": {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-cpu-x64.zip",
      "size": 25646806,
      "sha256": "a6e7c6fc3473e09dd2af53cb6a1ee5db97278afa27e8e423d88098e698819938",
      "mirrors": []
    },
    "llama-cuda12@windows": {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-cuda-12.4-x64.zip",
      "size": 377353485,
      "sha256": "5f65acd7c7f9c00be902b79d7fc40d405203c2bd3447672f331f5b237d99aeb9",
      "mirrors": []
    },
    "llama-vulkan@windows": {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-vulkan-x64.zip",
      "size": 38756552,
      "sha256": "19059082b3e4d7bc300a0283c15238fb0e3050d366195a4d1248df429b3c33fa",
      "mirrors": []
    },
    "onnxruntime@windows": {
      "url": "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-win-x64-1.31.1.zip",
      "size": 82929944,
      "sha256": "5869e26bb25314375f2d5ef1877e3ea06b1543d6c710e6e4a1ec2f7177ab4b2c",
      "mirrors": []
    },
    "onnxruntime-gpu@windows": {
      "url": "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-win-x64-gpu_cuda13-1.31.1.zip",
      "size": 309101542,
      "sha256": "6c64508de9c04f9d938297287e9d81fa47a2fbbb30cc04e6fac0db88f6cb68c1",
      "mirrors": []
    },
    "parakeet": {
      "url": "https://huggingface.co/handy-computer/parakeet-tdt-0.6b-v3-gguf/resolve/d8d8c32cb2017c57e5307767343e97870f8a7f53/parakeet-tdt-0.6b-v3-Q8_0.gguf",
      "size": 739508576,
      "sha256": "5859f77944efcd8eafa23a6350731960b2b55b2203df51f319665c807d802cc7",
      "mirrors": []
    },
    "parakeet-ultra": {
      "url": "https://huggingface.co/handy-computer/parakeet-ultra-gguf/resolve/a1539be1b849ea7463b88343e5277b373d0c4ea9/parakeet-ultra-Q8_0.gguf",
      "size": 740363168,
      "sha256": "007a59761e9258779f189df396b50d12b83bb5b79e66df4b955c230d2f2a0a59",
      "mirrors": []
    },
    "qwen3-tts": {
      "files": {
        "models/qwen3-tts/qwen-talker-1.7b-base-Q4_K_M.gguf": {
          "url": "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-base-Q4_K_M.gguf",
          "size": 1219245248,
          "sha256": "ea393ebaf2167ea23ce9fc18b093822851358a950d7075cd47ab4f6ce23e887d",
          "mirrors": []
        },
        "models/qwen3-tts/qwen-talker-1.7b-customvoice-Q4_K_M.gguf": {
          "url": "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-customvoice-Q4_K_M.gguf",
          "size": 1182631296,
          "sha256": "cc328834a631bc08bf9f43e62fa23f8a1383d9b429864ce6690cfb172077fc4a",
          "mirrors": []
        }
      }
    },
    "qwen3-tts-cuda12@windows": {
      "url": "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/ggml-cuda12-windows-x64.dll",
      "size": 170425344,
      "sha256": "c3f90817bdf1ae6ec5c8b83a0721981acec2a9c7332d92cee92fc8200c6de0bc",
      "mirrors": []
    },
    "qwen3-tts-cuda13@windows": {
      "url": "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/ggml-cuda13-windows-x64.dll",
      "size": 142189568,
      "sha256": "cacab903a89fce91fb3189be458126d81e14bac547c8d39a4bc0099b45ba5251",
      "mirrors": []
    },
    "qwen3-tts-design": {
      "url": "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-voicedesign-Q4_K_M.gguf",
      "size": 1182630816,
      "sha256": "7605ed0cc5e72059f27468c27f70c070e05d1cc0c7b1c76bfb9cba717a59eee3",
      "mirrors": []
    },
    "qwen3-tts-design-q8_0": {
      "url": "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-voicedesign-Q8_0.gguf",
      "size": 2042833824,
      "sha256": "575610ab1ddcca4dca6bd9a64bcd859d93bbad8764f9cab24e1dbc0c51f62276",
      "mirrors": []
    },
    "qwen3-tts-engine@windows": {
      "files": {
        "models/qwen3-tts/_engine.zip": {
          "url": "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/qwen-windows-x64.zip",
          "size": 3565914,
          "sha256": "2ed5d533f3a55ddefd694c28bcb9ffb752ce69986eaa97b0ed78a4735ff9f719",
          "mirrors": []
        },
        "models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf": {
          "url": "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-tokenizer-12hz-Q8_0.gguf",
          "size": 291150624,
          "sha256": "1883beeed99348fc35e23dd225e9082f93f6f8c109330a33d935baa8acdbfd94",
          "mirrors": []
        }
      }
    },
    "qwen3-tts-q8_0": {
      "files": {
        "models/qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf": {
          "url": "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-base-Q8_0.gguf",
          "size": 2079448256,
          "sha256": "4b9a33a236908dd9435a42f7a396e38038329d053b704342a6413c08544c4fda",
          "mirrors": []
        },
        "models/qwen3-tts/qwen-talker-1.7b-customvoice-Q8_0.gguf": {
          "url": "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-customvoice-Q8_0.gguf",
          "size": 2042834304,
          "sha256": "cab2cff67a0a557310febe558dc83076b28ed790e491867eb2751759f4cd89fa",
          "mirrors": []
        }
      }
    },
    "qwen3-tts-ru-stress": {
      "url": "https://huggingface.co/siriusfreak/qwen3-tts-12hz-1.7b-ru-stress-cf/resolve/c16b3af3db3095120efc1ebb73f6522442bcb3b1/lora/adapter.safetensors",
      "size": 34908456,
      "sha256": "88a94c0fbe85800d309f94bb9c28d698bf9c86d9494617b6cf4dd996cc13648b",
      "mirrors": []
    },
    "qwen3-tts-vulkan@windows": {
      "url": "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/ggml-vulkan-windows-x64.dll",
      "size": 41529856,
      "sha256": "a9440ef91097312a1a87826bad0fd7f5f1fa8efefc2bca5f68c9274cd629f611",
      "mirrors": []
    },
    "roformer": {
      "url": "https://huggingface.co/chenmozhijin/BSRoformer-GGUF/resolve/df802a6773d25ba6ef785ff619daa3e510503168/GaboxR67/MelBandRoformers/melbandroformers/vocals/voc_fv6-Q8_0.gguf",
      "size": 251707744,
      "sha256": "2cd84c9f24513749b0cb1a6ab3e3be5c5e2f7d0e8533e50512c1f394d2828a73",
      "mirrors": []
    },
    "roformer-q4": {
      "url": "https://huggingface.co/chenmozhijin/BSRoformer-GGUF/resolve/df802a6773d25ba6ef785ff619daa3e510503168/GaboxR67/MelBandRoformers/melbandroformers/vocals/voc_fv6-Q4_0.gguf",
      "size": 139168096,
      "sha256": "11441e362f9815f4f06b1f4dea8c4b33cafae8083aefb7b9e10e43fe9c2841a1",
      "mirrors": []
    },
    "roformer-q5": {
      "url": "https://huggingface.co/chenmozhijin/BSRoformer-GGUF/resolve/df802a6773d25ba6ef785ff619daa3e510503168/GaboxR67/MelBandRoformers/melbandroformers/vocals/voc_fv6-Q5_0.gguf",
      "size": 167303008,
      "sha256": "85e465d209684c5269f595a2982ab21dce18d192a591b9f3309386bb57e6a86b",
      "mirrors": []
    },
    "ruaccent": {
      "files": {
        "models/ruaccent/dictionary/accents.json.gz": {
          "url": "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/accents.json.gz",
          "size": 20954156,
          "sha256": "aa460ebba90de00fbbf3d41d121961f605b98667e45efb7920f127473b15515e",
          "mirrors": []
        },
        "models/ruaccent/dictionary/omographs.json.gz": {
          "url": "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/omographs.json.gz",
          "size": 219047,
          "sha256": "04a9e81c68d65f65ba493fe0110f99e79087548c2beeec3032e2b66e28706f36",
          "mirrors": []
        },
        "models/ruaccent/dictionary/yo_homographs.json.gz": {
          "url": "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/yo_homographs.json.gz",
          "size": 5747,
          "sha256": "c4ee777bbbab87f9eac838f370ad92974e079d02b21903e480c54b5f0c8c60d1",
          "mirrors": []
        },
        "models/ruaccent/dictionary/yo_words.json.gz": {
          "url": "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/yo_words.json.gz",
          "size": 548914,
          "sha256": "a19fa89a964a0691d9fe4ee384783e3934904891843d8f59a1c480d67947a82a",
          "mirrors": []
        },
        "models/ruaccent/nn/nn_accent/config.json": {
          "url": "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_accent/config.json",
          "size": 841,
          "sha256": "e377f159a8fc8673e211f100d4a237d5fe3dceb3b6789a5a738bf50bda23be49",
          "mirrors": []
        },
        "models/ruaccent/nn/nn_accent/model.onnx": {
          "url": "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_accent/model.onnx",
          "size": 803402,
          "sha256": "4e393144e45626f6f1062a0784ef06f921b97321a8e7b87ac2a09a892286500a",
          "mirrors": []
        },
        "models/ruaccent/nn/nn_accent/vocab.txt": {
          "url": "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_accent/vocab.txt",
          "size": 140,
          "sha256": "242882b2f27800e49a6babf46867dabf6dc9b6535b600776a68815fe4d4f4382",
          "mirrors": []
        },
        "models/ruaccent/nn/nn_omograph/tiny2/model.onnx": {
          "url": "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_omograph/tiny2/model.onnx",
          "size": 10528004,
          "sha256": "c28840ab333be5870451a57b28839d3896e3332b791e8be29e75eb1c13338882",
          "mirrors": []
        },
        "models/ruaccent/nn/nn_omograph/tiny2/tokenizer.json": {
          "url": "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_omograph/tiny2/tokenizer.json",
          "size": 882532,
          "sha256": "d39943ce113bf88db2556a096c7929080b8c6afedfeefa7e3c3c736ac1eb0090",
          "mirrors": []
        }
      }
    },
    "ruaccent-omograph-big": {
      "files": {
        "models/ruaccent/nn/nn_omograph/big_poetry/model.onnx": {
          "url": "https://huggingface.co/nerualdreming/ruaccent-omograph-int8/resolve/d5c4eb6864d55cfc24ae45530eb4ef96843efb2b/big_poetry/model.onnx",
          "size": 181553054,
          "sha256": "028407ff85d499b56efd25c31c326ecb7bd6496399f52a002b11789a7fc63964",
          "mirrors": []
        },
        "models/ruaccent/nn/nn_omograph/big_poetry/tokenizer.json": {
          "url": "https://huggingface.co/nerualdreming/ruaccent-omograph-int8/resolve/d5c4eb6864d55cfc24ae45530eb4ef96843efb2b/big_poetry/tokenizer.json",
          "size": 3715061,
          "sha256": "0f120fc8462d8684194e7fff76bd43a3b8535bb63df158ee7cd37b8ba5c92f03",
          "mirrors": []
        }
      }
    },
    "silero-vad": {
      "url": "https://huggingface.co/handy-computer/silero-vad-v6.2-gguf/resolve/a9b2d61c20ae4ddf3644edb34969e8185a485448/silero-vad-v6.2-F32.gguf",
      "size": 1241056,
      "sha256": "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6",
      "mirrors": []
    },
    "smart-turn": {
      "url": "https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/73ce4162f6cce370dd533c6782b772135c1b2a8e/Smart-Turn-v3-GGUF/smart-turn-v3.2-f32.gguf",
      "size": 32014304,
      "sha256": "dbd3fde8c39271b201c950d43f027318a3ec650292e40cecc37a29f82abc1e88",
      "mirrors": []
    },
    "sortformer": {
      "files": {
        "models/nemotron-diar/LICENSE": {
          "url": "https://huggingface.co/altunenes/parakeet-rs/resolve/4d2a8bc71f5c896ec40faa59732e6716295edaf2/nemotron-3-diarization/LICENSE",
          "size": 2660,
          "sha256": "14cf93aed5ee7c72516170ecb65fb6d7e54ef19217d328c8b00b78eaf61c8b36",
          "mirrors": []
        },
        "models/nemotron-diar/nemotron3_diar_v3.onnx": {
          "url": "https://huggingface.co/altunenes/parakeet-rs/resolve/4d2a8bc71f5c896ec40faa59732e6716295edaf2/nemotron-3-diarization/nemotron3_diar_v3.onnx",
          "size": 400506656,
          "sha256": "915e4fa23b0192ed9fadeb1cdd26847df986d50c92012d177be28d0343bbe03a",
          "mirrors": []
        }
      }
    },
    "supertonic3": {
      "files": {
        "models/supertonic3/LICENSE": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/LICENSE",
          "size": 15007,
          "sha256": "0d944a9110fed9a9602d60e0423a272903e7bd21ab060490774efc77c2275e9f",
          "mirrors": []
        },
        "models/supertonic3/onnx/duration_predictor.onnx": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/duration_predictor.onnx",
          "size": 3700147,
          "sha256": "c3eb91414d5ff8a7a239b7fe9e34e7e2bf8a8140d8375ffb14718b1c639325db",
          "mirrors": []
        },
        "models/supertonic3/onnx/text_encoder.onnx": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/text_encoder.onnx",
          "size": 9734378,
          "sha256": "67b0975e50689f599a7834255d53a7cfd72a9f028b0f56e0040ba7dc5007d9cf",
          "mirrors": []
        },
        "models/supertonic3/onnx/tts.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/tts.json",
          "size": 8253,
          "sha256": "42078d3aef1cd43ab43021f3c54f47d2d75ceb4e75f627f118890128b06a0d09",
          "mirrors": []
        },
        "models/supertonic3/onnx/unicode_indexer.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/unicode_indexer.json",
          "size": 277676,
          "sha256": "9bf7346e43883a81f8645c81224f786d43c5b57f3641f6e7671a7d6c493cb24f",
          "mirrors": []
        },
        "models/supertonic3/onnx/vector_estimator.onnx": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/vector_estimator.onnx",
          "size": 65769855,
          "sha256": "f903a5ed046bb92cf1e557393623d7e709b527d338b042cc0bf9bce417185e5a",
          "mirrors": []
        },
        "models/supertonic3/onnx/vocoder.onnx": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/vocoder.onnx",
          "size": 25820373,
          "sha256": "ab337d1a10ed54c24cb42e0ea9be3733603149517fa0a8f54d07ef816cb766df",
          "mirrors": []
        },
        "models/supertonic3/voice_styles/F1.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F1.json",
          "size": 292046,
          "sha256": "bbdec6ee00231c2c742ad05483df5334cab3b52fda3ba38e6a07059c4563dbc2",
          "mirrors": []
        },
        "models/supertonic3/voice_styles/F2.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F2.json",
          "size": 292423,
          "sha256": "7c722c6a72707b1a77f035d67f0d1351ba187738e06f7683e8c72b1df3477fc6",
          "mirrors": []
        },
        "models/supertonic3/voice_styles/F3.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F3.json",
          "size": 290794,
          "sha256": "12f6ef2573baa2defa1128069cb59f203e3ab67c92af77b42df8a0e3a2f7c6ab",
          "mirrors": []
        },
        "models/supertonic3/voice_styles/F4.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F4.json",
          "size": 291808,
          "sha256": "c2fa764c1225a76dfc3e2c73e8aa4f70d9ee48793860eb34c295fff01c2e032b",
          "mirrors": []
        },
        "models/supertonic3/voice_styles/F5.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F5.json",
          "size": 291479,
          "sha256": "45966e73316415626cf41a7d1c6f3b4c70dbc1ba2bee5c1978ef0ce33244fc8d",
          "mirrors": []
        },
        "models/supertonic3/voice_styles/M1.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M1.json",
          "size": 291748,
          "sha256": "e35604687f5d23694b8e91593a93eec0e4eca6c0b02bb8ed69139ab2ea6b0a5b",
          "mirrors": []
        },
        "models/supertonic3/voice_styles/M2.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M2.json",
          "size": 292055,
          "sha256": "b76cbf62bac707c710cf0ae5aba5e31eea1a6339a9734bfae33ab98499534a50",
          "mirrors": []
        },
        "models/supertonic3/voice_styles/M3.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M3.json",
          "size": 290198,
          "sha256": "ea1ac35ccb91b0d7ecad533a2fbd0eec10c91513d8951e3b25fbba99954e159b",
          "mirrors": []
        },
        "models/supertonic3/voice_styles/M4.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M4.json",
          "size": 291522,
          "sha256": "ca8eefad4fcd989c9379032ff3e50738adc547eeb5e221b82593a6d7b3bac303",
          "mirrors": []
        },
        "models/supertonic3/voice_styles/M5.json": {
          "url": "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M5.json",
          "size": 291469,
          "sha256": "dd22b92740314321f8ae11c5e87f8dd60d060f15dd3a632b5adf77f471f77af2",
          "mirrors": []
        }
      }
    },
    "transcribe-engine@windows": {
      "url": "https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.2.1/transcribe-windows-cuda13-x64.zip",
      "size": 131057853,
      "sha256": "82d5a570f3413ab6621aa4fa71662095ec0d0724630a67bf7a7ed01b7e291121",
      "mirrors": []
    },
    "transcribe-engine-cpu@windows": {
      "url": "https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.2.1/transcribe-windows-cpu-x64.zip",
      "size": 4632963,
      "sha256": "ca1588e239fde0d7159d9f24e08187591c42d570ed72f753fc64640631145e5f",
      "mirrors": []
    },
    "transcribe-engine-vulkan@windows": {
      "url": "https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.2.1/transcribe-windows-vulkan-x64.zip",
      "size": 18821488,
      "sha256": "80dbf642c1912959e3bde8f22d2d9f4ef5ef866727627f6fc84d4344376fdf2c",
      "mirrors": []
    },
    "voice-gate": {
      "url": "https://huggingface.co/diarizeapp/redimnet2-b3-onnx/resolve/96144a5d37ba2900e5ba61e726d7cdd7f0c087a8/redimnet2_b3_lm.onnx",
      "size": 19369751,
      "sha256": "23db044710b8a30b1208ac4f6ed9a909398232a99c53e66313720b295051d014",
      "mirrors": []
    },
    "wake-word": {
      "files": {
        "models/wake-word/model.int8.onnx": {
          "url": "https://huggingface.co/allan-valin/wav2vec2phoneme-onnx/resolve/73370fc1a1a47d64886f83e949f96c9ef1619bd4/model.int8.onnx",
          "size": 356545831,
          "sha256": "91503f9430e1a1123e7cb98bbe665ef2ae741143986083937545e7c0f9132cf5",
          "mirrors": []
        },
        "models/wake-word/vocab.json": {
          "url": "https://huggingface.co/allan-valin/wav2vec2phoneme-onnx/resolve/73370fc1a1a47d64886f83e949f96c9ef1619bd4/vocab.json",
          "size": 4660,
          "sha256": "bd312de06296e7e3fae4aa2f473b76a14def34d955f419ea4a2441b7bfebc117",
          "mirrors": []
        }
      }
    },
    "wespeaker": {
      "url": "https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM/resolve/f0c48c298fd835726c27956a5d617bad7115627e/voxceleb_resnet34_LM.onnx",
      "size": 26530309,
      "sha256": "7bb2f06e9df17cdf1ef14ee8a15ab08ed28e8d0ef5054ee135741560df2ec068",
      "mirrors": []
    },
    "ytdlp@windows": {
      "files": {
        "tools/yt-dlp/_deno.zip": {
          "url": "https://github.com/denoland/deno/releases/download/v2.9.9/deno-x86_64-pc-windows-msvc.zip",
          "size": 44360302,
          "sha256": "efdeb5d780faba02b4af2dddaaae6b360c188f97f0e43774df56e0240b7aeade",
          "mirrors": []
        },
        "tools/yt-dlp/yt-dlp.exe": {
          "url": "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.06/yt-dlp.exe",
          "size": 23634477,
          "sha256": "ac8abef21e2c2a6a341cff7969b05497aad40390b22beb5ab1bd1cdcf8792df5",
          "mirrors": []
        }
      }
    },
    "audiocpp-cuda13@windows": {
      "files": {
        "tools/audiocpp/_server.zip": {
          "url": "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cuda13-x64.zip",
          "size": 141810158,
          "sha256": "9aa6a886353169669c5c9d832ae9c0bcf414387208a4e8d7f027a6613e17a927",
          "mirrors": []
        }
      }
    }
  }
}
"##;
}

#[test]
fn presentation_tracks_the_catalogue_revision() {
    let original = built_in();
    let mut doc: serde_json::Value = serde_json::from_slice(&original.json).unwrap();
    doc["listing"] = json!({"fixture":{"section":"asr","family":"Example","title":{"en":"Name"}}});
    let parsed = parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
    assert_eq!(parsed.listing["fixture"].family, "Example");
    assert_eq!(parsed.listing["fixture"].title["en"], "Name");
    assert!(!parsed.listing["fixture"].hidden);
    assert_eq!(parsed.revision, original.catalogue.revision);
}
