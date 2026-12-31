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
        let destination = dest_rel.to_ascii_lowercase();
        if let Some(owner) = owners.get(&destination) {
            ensure!(*owner == id, "destination_conflict");
        }
        for (end, _) in destination.match_indices('/') {
            ensure!(!owners.contains_key(&destination[..end]), "destination_conflict");
        }
        let prefix = format!("{destination}/");
        ensure!(!owners.range(prefix.clone()..).next().is_some_and(|(path, _)| path.starts_with(&prefix)),
            "destination_conflict");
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
    let plan = resolve(doc, backend, &[unit_id.into()], &BTreeMap::new(), BTreeMap::new(), digest)?;
    ensure!(plan.choices.len() == 1, "dependency_transfer_required");
    project(component, &plan.component(0, owners)?)
}

#[cfg(test)]
mod tests;
