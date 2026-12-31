use super::{current, families::Registry, Build, Loaded};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use speech_setup::package_catalogue as pkg;
use speech_setup::{Component, Delivery, Extract, TransferPlan};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub(crate) mod compatible;

pub(super) fn present<'de, D: serde::Deserializer<'de>>(input: D)
    -> Result<Option<pkg::Catalogue>, D::Error>
{
    pkg::Catalogue::deserialize(input).map(Some)
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    loaded: Arc<Loaded>,
    digest: [u8; 32],
}

impl Snapshot {
    #[cfg(test)]
    pub(crate) fn fixture(doc: pkg::Catalogue) -> Self {
        let mut loaded = super::parse(super::tests::TEST_JSON.as_bytes()).unwrap();
        let json = serde_json::to_vec(&doc).unwrap();
        loaded.packages = Some(doc);
        Self::from_loaded(Arc::new(Loaded { catalogue: loaded, json, signature: Vec::new(), source: "downloaded",
            package_digest: Default::default() }))
    }

    pub(crate) fn current() -> Self {
        Self::from_loaded(current())
    }

    fn from_loaded(loaded: Arc<Loaded>) -> Self {
        use sha2::Digest;
        let digest = *loaded.package_digest.get_or_init(|| sha2::Sha256::digest(&loaded.json).into());
        Self { loaded, digest }
    }

    pub(crate) fn digest(&self) -> [u8; 32] {
        self.digest
    }

    pub(super) fn manifest(&self, builds: super::Builds, manifest: Vec<Component>) -> Vec<Component> {
        super::transform(&self.loaded, self.digest, builds, manifest)
    }

    pub(crate) fn units(&self) -> Option<&[pkg::Unit]> {
        self.loaded.catalogue.packages.as_ref().map(pkg::Catalogue::units)
    }

    /// Availability is a host-resolved signed offer, not evidence of installation.
    pub(crate) fn offers_voxr(&self) -> bool {
        use speech_setup::voxcpm_runner::{RUNNER, SUPPORTED};
        SUPPORTED && self.units().is_some_and(|units| units.iter().any(|unit|
            unit.unit_id == RUNNER && unit.releases.iter().any(|r| !r.withdrawn &&
                self.resolve(Build::Cuda13, &[RUNNER.into()],
                    &BTreeMap::from([(RUNNER.into(), r.release_id.clone())]),
                    BTreeMap::from([(RUNNER.into(), super::families::trainer::VARIANT.into())])).is_ok())))
    }

    pub(crate) fn resolve(&self, backend: Build, ids: &[String], releases: &BTreeMap<String, String>,
        variants: BTreeMap<String, String>) -> Result<Selection>
    {
        let doc = self.loaded.catalogue.packages.as_ref()
            .ok_or_else(|| anyhow::anyhow!("packages_absent"))?;
        resolve(doc, backend, ids, releases, variants, self.digest)
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Choice {
    pub unit_id: String,
    pub kind: pkg::Kind,
    pub family: String,
    pub protocol: String,
    pub abi: String,
    pub order: u64,
    pub release_id: String,
    pub version: String,
    pub variant: String,
    pub pinned: bool,
    pub skipped: Vec<(String, pkg::Error)>,
}

pub(crate) struct Selection {
    digest: [u8; 32],
    choices: Vec<Choice>,
    files: Vec<pkg::FileEntry>,
    builds: Vec<pkg::Build>,
    bytes: u64,
}

pub(super) fn destinations(manifest: &[Component]) -> BTreeMap<String, &'static str> {
    let mut owners = BTreeMap::new();
    for component in manifest {
        for path in component.files.iter().map(|f| f.dest_rel).chain(component.markers.iter().map(|m| m.rel)) {
            let owner = owners.entry(path.to_ascii_lowercase()).or_insert(component.id);
            if *owner != component.id {
                *owner = "";
            }
        }
    }
    owners
}

fn resolve(doc: &pkg::Catalogue, backend: Build, ids: &[String], releases: &BTreeMap<String, String>,
    variants: BTreeMap<String, String>, digest: [u8; 32]) -> Result<Selection>
{
    ensure!(!ids.is_empty(), "empty_selection");
    ensure!(variants.keys().all(|id| ids.contains(id)), "unknown_unit");
    let mut registry = Registry::new(backend, doc.units());
    compatible::register(&mut registry, doc, backend);
    super::families::trainer::register(&mut registry, doc);
    registry.host.variants = variants;
    registry.require_drama_runtime(ids)?;
    let plan = doc.resolve_scoped(&registry.host, ids, releases, |i, unit| registry.accepts(i, unit))?;
    registry.check_drama(&plan)?;
    registry.check_gemma(&plan)?;
    registry.check_diar(&plan)?;
    registry.check_qwen_native(&plan, doc)?;
    super::amphion::check(&plan)?;
    super::families::trainer::check(&plan)?;
    Registry::check_voice_release(doc, &plan)?;
    compatible::check(&plan, &registry.host, backend)?;
    Ok(Selection::from_plan(plan, digest))
}

impl Selection {
    pub(in crate::components) fn from_plan(plan: pkg::Plan<'_>, digest: [u8; 32]) -> Self {
        let choices = plan.units.iter().map(|unit| Choice {
            unit_id: unit.unit_id.into(),
            kind: unit.kind,
            family: unit.family.into(),
            protocol: unit.protocol.into(),
            abi: unit.abi.into(),
            order: unit.order,
            release_id: unit.release_id.into(),
            version: unit.version.into(),
            variant: unit.build.variant.clone(),
            pinned: unit.pinned,
            skipped: unit.skipped.iter().map(|s| (s.release_id.into(), s.cause.clone())).collect(),
        }).collect();
        Selection {
            digest, choices, bytes: plan.bytes,
            files: plan.files.into_iter().cloned().collect(),
            builds: plan.units.into_iter().map(|unit| unit.build).collect(),
        }
    }
    pub(crate) fn incoming(data: &Path, models: &Path, key: &str) -> String {
        let base = if models == data.join("models") { "models" } else { "models/runtime" };
        format!("{base}/.speech-incoming/{key}/")
    }

    pub(crate) fn staged_transfer(&self, data: &Path, models: &Path, key: &str) -> Result<TransferPlan> {
        self.staged_missing(data, models, key, &Default::default())
    }

    pub(crate) fn staged_missing(&self, data: &Path, models: &Path, key: &str,
        reused: &BTreeMap<String, std::path::PathBuf>) -> Result<TransferPlan>
    {
        ensure!(key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()), "invalid_generation");
        let manifest = speech_setup::manifest();
        let mut ids = Vec::new();
        let mut components = Vec::new();
        static STAGED: Mutex<BTreeMap<(String, String), Component>> = Mutex::new(BTreeMap::new());
        let mut staged = STAGED.lock().expect("package staging pins");
        let mut count = 0;
        let mut bytes = 0;
        let mut skipped = 0;
        let mut matched = 0;
        let mut seen = std::collections::BTreeSet::new();
        for (choice, build) in self.choices.iter().zip(&self.builds) {
            let owner = super::families::direct_consumer(&choice.unit_id).map(|p| p.0).unwrap_or(&choice.unit_id);
            ensure!(!manifest.iter().any(|c| c.id == owner && (c.external_url.is_some() || c.delivery != Delivery::Download)),
                "external_component");
            let incoming = Self::incoming(data, models, key);
            for role in &build.roles {
                let file = self.files.iter().find(|f| f.file_id == role.file_id)
                    .ok_or_else(|| anyhow::anyhow!("missing_pin"))?;
                if !seen.insert(&file.file_id) { continue; }
                // One archive is one transport pin. A partial group saves no bytes.
                let (hits, needed) = if file.extract == pkg::Extract::None {
                    (usize::from(reused.contains_key(&file.root.destination(&file.path))), 1)
                } else {
                    ensure!(!file.contents.is_empty(), "missing_members");
                    let hits = file.contents.iter().filter(|member|
                        reused.contains_key(&file.root.destination(&file.member_path(member)))).count();
                    (hits, file.contents.len())
                };
                matched += hits;
                if hits == needed {
                    skipped += 1;
                    continue;
                }
                // resolve_scoped already matched *all* roles and destinations against one
                // compatible adapter. Staging private generation files is independent of
                // the model name. Only the legacy, in-place projection needs a consumer.
                count += 1;
                bytes += file.bytes;
                let id: &str = if build.roles.len() == 1 { owner } else { &file.file_id };
                let destination = |path: &str| format!("{incoming}{}", file.root.destination(path));
                let dest = destination(&file.path);
                let entry = staged.entry((dest.clone(), file.url.clone())).or_insert_with(|| {
                    let extract = match file.extract {
                        pkg::Extract::None => Extract::None,
                        pkg::Extract::Flat => Extract::Flat,
                        pkg::Extract::Tree => Extract::Tree,
                        pkg::Extract::Pick => Extract::Pick,
                        pkg::Extract::Libs => Extract::Libs,
                    };
                    let pin = super::FileSpec { dest_rel: super::leak(&dest), url: super::leak(&file.url),
                        sha256: super::leak(&file.sha256), size: file.bytes, extract };
                    let markers = if extract == Extract::None {
                        vec![super::Marker { rel: pin.dest_rel, expect: pin.size }]
                    } else {
                        file.contents.iter().map(|m| super::Marker {
                            rel: super::leak(&destination(&file.member_path(m))), expect: m.bytes,
                        }).collect()
                    };
                    Component {
                        id: super::leak(id), name: id.into(), purpose: choice.version.clone(),
                        requirement: speech_setup::Requirement::Optional, delivery: Delivery::Download,
                        external_url: None, size: file.bytes, files: Box::leak(Box::new([pin])),
                        markers: Box::leak(markers.into_boxed_slice()),
                    }
                });
                ensure!(entry.id == id && entry.files[0].sha256 == file.sha256 && entry.size == file.bytes,
                    "generation_changed");
                ids.push(id.to_string());
                components.push(entry.clone());
            }
        }
        drop(staged);
        let plan = TransferPlan::full(data, models, components, &ids)
            .and_then(|plan| plan.with_package_sources(&Self::incoming(data, models, key), &self.files))
            .map_err(|e| anyhow::anyhow!("{}", e.code))?;
        ensure!(matched == reused.len() && count + skipped == self.files.len()
            && plan.pins().len() == count && plan.bytes() == bytes,
            "incomplete_transfer");
        Ok(plan)
    }

    pub(crate) fn digest(&self) -> [u8; 32] { self.digest }
    pub(crate) fn choices(&self) -> &[Choice] { &self.choices }
    pub(crate) fn files(&self) -> &[pkg::FileEntry] { &self.files }
    pub(crate) fn bytes(&self) -> u64 { self.bytes }
    pub(crate) fn builds(&self) -> &[pkg::Build] { &self.builds }

    pub(crate) fn same_execution(&self, other: &Self) -> bool {
        self.builds == other.builds && self.choices.iter().zip(&other.choices).all(|(a, b)| {
            a.unit_id == b.unit_id && a.release_id == b.release_id && a.kind == b.kind
                && a.family == b.family && a.protocol == b.protocol && a.abi == b.abi
        }) && self.files.len() == other.files.len()
            && self.files.iter().zip(&other.files).all(|(a, b)| a.same_execution(b))
    }

    fn component(&self, index: usize, owners: &BTreeMap<String, &'static str>) -> Result<Component> {
        let choice = &self.choices[index];
        let (id, dest_rel) = super::families::direct_consumer(&choice.unit_id)
            .ok_or_else(|| anyhow::anyhow!("missing_consumer"))?;
        let [role] = self.builds[index].roles.as_slice() else { anyhow::bail!("missing_consumer") };
        let file = self.files.iter().find(|f| f.file_id == role.file_id)
            .ok_or_else(|| anyhow::anyhow!("missing_pin"))?;
        ensure!(file.root.destination(&file.path) == dest_rel, "layout_denied");
        check_destination(owners, id, dest_rel)?;
        // TransferPlan currently checks the archive pin, not the complete signed member list.
        ensure!(file.extract == pkg::Extract::None, "member_consumer_required");

        // The legacy transfer ABI needs static slices. Intern only accepted, locally bound pins.
        static TABLES: Mutex<BTreeMap<(&'static str, String, u64, String), super::Tables>> =
            Mutex::new(BTreeMap::new());
        let key = (dest_rel, file.url.clone(), file.bytes, file.sha256.clone());
        let mut cache = TABLES.lock().expect("package pins");
        let tables = cache.entry(key).or_insert_with(|| super::Tables {
            files: Box::leak(Box::new([super::FileSpec {
                url: super::leak(&file.url), dest_rel, size: file.bytes,
                sha256: super::leak(&file.sha256), extract: Extract::None,
            }])),
            markers: Box::leak(Box::new([super::Marker { rel: dest_rel, expect: file.bytes }])),
            size: file.bytes,
        });
        Ok(Component {
            id, name: id.into(), purpose: choice.version.clone(),
            requirement: speech_setup::Requirement::Optional, delivery: Delivery::Download,
            external_url: None, files: tables.files, markers: tables.markers, size: tables.size,
        })
    }

    pub(crate) fn transfer(&self, data: &Path, models: &Path, mut manifest: Vec<Component>) -> Result<TransferPlan> {
        let owners = destinations(&manifest);
        let mut ids = Vec::new();
        for index in 0..self.choices.len() {
            let selected = self.component(index, &owners)?;
            ensure!(!ids.iter().any(|id| id == selected.id), "ambiguous_package");
            ids.push(selected.id.to_owned());
            if let Some(local) = manifest.iter_mut().find(|c| c.id == selected.id) {
                project(local, &selected)?;
            } else {
                manifest.push(selected);
            }
        }
        let transfer = TransferPlan::full(data, models, manifest, &ids)
            .and_then(|plan| plan.with_package_sources("", &self.files))
            .map_err(|error| anyhow::anyhow!("{}", error.code))?;
        ensure!(transfer.pins().len() == self.files.len() && self.files.iter().all(|file| {
            let destination = file.root.destination(&file.path);
            transfer.pins().iter().any(|pin| {
                pin.dest_rel == destination && pin.url == file.url && pin.size == file.bytes
                    && pin.sha256 == file.sha256 && pin.extract == Extract::None
            })
        }), "incomplete_transfer");
        Ok(transfer)
    }
}

fn check_destination(owners: &BTreeMap<String, &'static str>, id: &str, path: &str) -> Result<()> {
    let destination = path.to_ascii_lowercase();
    if let Some(owner) = owners.get(&destination) {
        ensure!(*owner == id, "destination_conflict");
    }
    for (end, _) in destination.match_indices('/') {
        ensure!(!owners.contains_key(&destination[..end]), "destination_conflict");
    }
    let prefix = format!("{destination}/");
    ensure!(!owners.range(prefix.clone()..).next().is_some_and(|(path, _)| path.starts_with(&prefix)),
        "destination_conflict");
    Ok(())
}

fn project(local: &mut Component, selected: &Component) -> Result<()> {
    ensure!(local.delivery == Delivery::Download && local.external_url.is_none(), "external_component");
    let [file] = local.files else { anyhow::bail!("layout_denied") };
    ensure!(file.dest_rel == selected.files[0].dest_rel && file.extract == Extract::None, "layout_denied");
    ensure!(local.markers.iter().all(|m| m.rel == file.dest_rel), "layout_denied");
    local.files = selected.files;
    local.markers = selected.markers;
    local.size = selected.size;
    Ok(())
}

pub(super) fn project_default(doc: &pkg::Catalogue, backend: Build, unit_id: &str, component: &mut Component,
    digest: [u8; 32], owners: &BTreeMap<String, &'static str>) -> Result<()> {
    let mut ids = vec![unit_id.to_owned()];
    // Legacy talker slots pair two independently published models. The codec
    // is shared by both quantizations and belongs to the native engine slot.
    match unit_id {
        "qwen3-tts" => ids.push("qwen3-tts-customvoice".into()),
        "qwen3-tts-q8_0" => ids.push("qwen3-tts-customvoice-q8_0".into()),
        "qwen3-tts-engine" => ids.push("qwen3-tts-codec".into()),
        "gemma-q5_0" | "gemma-q6_k" | "gemma-q8_0" => ids.push(format!("{unit_id}-mmproj")),
        _ => {}
    }
    let backend = match unit_id {
        "qwen3-tts-vulkan" => Build::Vulkan,
        _ if cfg!(target_os = "macos") && (unit_id.starts_with("qwen3-tts")
            || doc.units().iter().any(|u| u.unit_id == unit_id && u.family == "audio")) => Build::Metal,
        _ => backend,
    };
    let built_in = super::built_in();
    let baseline = built_in.catalogue.packages.as_ref().ok_or_else(|| anyhow::anyhow!("packages_absent"))?;
    let mut pins = BTreeMap::new();
    let native_cuda = matches!(unit_id, "qwen3-tts-cuda12" | "qwen3-tts-cuda13")
        && doc.units().iter().any(|unit| unit.unit_id == unit_id && unit.releases.iter()
            .flat_map(|release| &release.builds).any(|build| build.variant.starts_with("bundle-")));
    if native_cuda || matches!(unit_id, "drama3" | "cuda-runtime" | "cuda12-runtime" | "onnxruntime-gpu"
        | "cudnn" | "fish-audio" | "voxcpm2" | "bsroformer-engine" | "bsroformer-engine-cpu"
        | "bsroformer-engine-cuda12" | "bsroformer-engine-vulkan") {
        // Inventory binds only the shipped declarations and bytes. It cannot
        // authorize a device, qualify a runtime or produce a Selection.
        if unit_id == "drama3" { ids.push("drama-engine".into()); }
        if native_cuda {
            ensure!(matches!((unit_id, backend), ("qwen3-tts-cuda12", Build::Cuda12)
                | ("qwen3-tts-cuda13", Build::Cuda13)), "backend_conflict");
            ids.push("qwen3-tts-engine".into());
        }
        for id in ids {
            let unit = doc.units().iter().find(|u| u.unit_id == id)
                .ok_or_else(|| anyhow::anyhow!("missing_dependency"))?;
            ensure!(baseline.units().contains(unit), "pin_mismatch");
            let mut builds = unit.releases.iter().filter(|release| !release.withdrawn)
                .flat_map(|release| &release.builds)
                .filter(|b| (b.os == "any" || b.os == std::env::consts::OS)
                    && (b.arch == "any" || b.arch == std::env::consts::ARCH)
                    && (!native_cuda || unit_id.strip_prefix("qwen3-tts-") == Some(b.backend.as_str())));
            let build = builds.next().ok_or_else(|| anyhow::anyhow!("platform_required"))?;
            ensure!(builds.next().is_none(), "ambiguous_package");
            for role in &build.roles {
                let file = doc.files().iter().find(|f| f.file_id == role.file_id)
                    .ok_or_else(|| anyhow::anyhow!("missing_pin"))?;
                ensure!(baseline.files().contains(file), "pin_mismatch");
                if id == "qwen3-tts-engine" { continue; }
                let path = if file.path == "drama3/gitattributes" {
                    "models/drama3/.gitattributes".to_owned()
                } else if native_cuda {
                    super::qwen_flat_module(unit_id, &file.root.destination(&file.path))
                        .ok_or_else(|| anyhow::anyhow!("layout_denied"))?.to_owned()
                } else {
                    file.root.destination(&file.path)
                };
                ensure!(pins.insert(path, file).is_none(), "ambiguous_package");
            }
        }
        return project_inventory(component, pins, owners, digest);
    }

    let plan = resolve(doc, backend, &ids, &BTreeMap::new(), BTreeMap::new(), digest)?;
    if super::families::direct_consumer(unit_id).is_some() && plan.choices.len() == 1 {
        return project(component, &plan.component(0, owners)?);
    }
    ensure!(plan.choices.iter().any(|choice| choice.unit_id == unit_id && (choice.kind == pkg::Kind::Model
        || matches!(unit_id, "ffmpeg" | "ytdlp" | "onnxruntime" | "qwen3-tts-engine"
            | "qwen3-tts-vulkan"))), "missing_consumer");
    // A grouped slot has no ABI for changing its dependency graph or archive
    // members. A new source may move the same verified payload.
    if !std::ptr::eq(doc, baseline) {
        let approved = resolve(baseline, backend, &ids, &BTreeMap::new(), BTreeMap::new(), digest)?;
        ensure!(plan.same_execution(&approved), "pin_mismatch");
    }
    for (choice, build) in plan.choices.iter().zip(&plan.builds) {
        match (unit_id, choice.unit_id.as_str()) {
            ("qwen3-tts-engine", "qwen3-tts-codec") => {}
            (_, "qwen3-tts-codec") | (_, "qwen3-tts-engine") if choice.unit_id != unit_id => continue,
            ("ruaccent-omograph-big", "ruaccent") => continue,
            ("ruaccent2-small" | "ruaccent2-medium" | "ruaccent2-large", id)
                if id == "ruaccent2-patch" || id.starts_with("ruaccent2-stress-") => continue,
            _ => {}
        }
        for role in &build.roles {
            let file = plan.files.iter().find(|f| f.file_id == role.file_id)
                .ok_or_else(|| anyhow::anyhow!("missing_pin"))?;
            let path = file.root.destination(&file.path);
            ensure!(pins.insert(path, file).is_none(), "ambiguous_package");
        }
    }
    project_inventory(component, pins, owners, digest)
}

fn project_inventory(component: &mut Component, mut pins: BTreeMap<String, &pkg::FileEntry>,
    owners: &BTreeMap<String, &'static str>, digest: [u8; 32]) -> Result<()> {
    ensure!(component.delivery == Delivery::Download && component.external_url.is_none(), "external_component");
    ensure!(!pins.is_empty() && pins.len() == component.files.len(), "incomplete_transfer");
    let mut sources = Vec::new();
    for file in component.files {
        check_destination(owners, component.id, file.dest_rel)?;
        let pin = pins.remove(file.dest_rel).ok_or_else(|| anyhow::anyhow!("missing_pin"))?;
        ensure!(file.size == pin.bytes && file.sha256 == pin.sha256 && matches!((file.extract, pin.extract),
            (Extract::None, pkg::Extract::None) | (Extract::Flat, pkg::Extract::Flat)
            | (Extract::Pick, pkg::Extract::Pick) | (Extract::Libs, pkg::Extract::Libs)
            | (Extract::Tree, pkg::Extract::Tree)), "pin_mismatch");
        for member in &pin.contents {
            check_destination(owners, component.id, &pin.root.destination(&pin.member_path(member)))?;
        }
        sources.push(pin);
    }
    for marker in component.markers {
        check_destination(owners, component.id, marker.rel)?;
        ensure!(sources.iter().zip(component.files).any(|(pin, file)| {
            (file.extract == Extract::None && file.dest_rel == marker.rel
                && (marker.expect == 0 || marker.expect == pin.bytes))
                || pin.contents.iter().any(|m| pin.root.destination(&pin.member_path(m)) == marker.rel
                    && (marker.expect == 0 || marker.expect == m.bytes))
        }), "layout_denied");
    }
    if component.files.iter().zip(&sources).any(|(file, pin)| file.url != pin.url) {
        static FILES: Mutex<BTreeMap<super::CacheKey, &'static [super::FileSpec]>> = Mutex::new(BTreeMap::new());
        let key = super::CacheKey {
            digest, component: component.id, variant: component.id,
            files: (component.files.as_ptr() as usize, component.files.len()),
            markers: (component.markers.as_ptr() as usize, component.markers.len()),
        };
        let mut cache = FILES.lock().expect("inventory pins");
        component.files = *cache.entry(key).or_insert_with(|| {
            let mut files = component.files.to_vec();
            for (file, pin) in files.iter_mut().zip(sources) {
                if file.url != pin.url { file.url = super::leak(&pin.url); }
            }
            Box::leak(files.into_boxed_slice())
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
