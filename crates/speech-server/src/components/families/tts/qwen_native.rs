use super::*;
use anyhow::{ensure, Context, Result};
use speech_setup::package_catalogue as pkg;
use std::sync::OnceLock;

const ENGINE: &str = "qwen3-tts-engine";
const ABI: &str = "7";

#[derive(serde::Deserialize)]
struct Platform {
    baseline: String,
    archive: String,
    native: String,
    libraries: Vec<String>,
}

// Publication and runtime consume the same ABI 7 layout, independent of
// URLs, archive hashes and the location of a particular installation.
fn platform(host: &Host) -> Option<&'static Platform> {
    match (host.os.as_str(), host.arch.as_str(), host.backend.as_str()) {
        ("windows" | "linux", "x86_64", "cpu" | "cuda12" | "cuda13" | "vulkan")
        | ("macos", "aarch64", "metal") => {}
        _ => return None,
    }
    static LAYOUTS: OnceLock<std::collections::BTreeMap<String, Platform>> = OnceLock::new();
    LAYOUTS.get_or_init(|| serde_json::from_str(include_str!("qwen_native/layout.json"))
        .expect("invalid built-in Qwen layout")).get(&host.os)
}

fn module(host: &Host) -> Option<(&'static str, String)> {
    let windows = host.os == "windows";
    match host.backend.as_str() {
        "cuda12" | "cuda13" => {
            let id = if host.backend == "cuda12" { "qwen3-tts-cuda12" } else { "qwen3-tts-cuda13" };
            let name = if windows { "ggml-cuda.dll" } else { "libggml-cuda.so" };
            Some((id, format!("qwen3-tts/{}/{name}", host.backend)))
        }
        "vulkan" => {
            let name = if windows { "ggml-vulkan.dll" } else { "libggml-vulkan.so" };
            Some(("qwen3-tts-vulkan", format!("qwen3-tts/{name}")))
        }
        _ => None,
    }
}

pub(super) fn register(registry: &mut Registry) {
    let Some(target) = platform(&registry.host) else { return };
    let variant = format!("bundle-{}", registry.host.backend);
    let mut archive = file("engine", Root::Models, &target.archive, Extract::Flat, &[(&target.native, "native")]);
    for library in &target.libraries {
        archive.members.insert(library.clone(), library.clone());
    }
    registry.register(Some(ENGINE), Kind::Engine, "tts", "qwentts-native", ABI, &variant, archive);
    if let Some((id, path)) = module(&registry.host) {
        registry.register(Some(id), Kind::Engine, "tts", "qwen3-tts", "ggml", &variant,
            file("module", Root::Models, &path, Extract::None, &[]));
    }
}

#[derive(serde::Deserialize)]
struct Pins {
    files: Vec<pkg::FileEntry>,
}

impl Registry {
    pub(in crate::components) fn check_qwen_native(&self, plan: &pkg::Plan<'_>, doc: &pkg::Catalogue) -> Result<()> {
        static PINS: OnceLock<Result<Pins, serde_json::Error>> = OnceLock::new();
        for unit in &plan.units {
            if !matches!(unit.unit_id, ENGINE | "qwen3-tts-cuda12" | "qwen3-tts-cuda13"
                | "qwen3-tts-cuda" | "qwen3-tts-vulkan") {
                continue;
            }
            ensure!(unit.kind == Kind::Engine && unit.family == "tts", "unsupported_family");
            if unit.protocol == "qwen3-tts" && matches!(unit.build.variant.as_str(), "cuda" | "vulkan") {
                ensure!(!plan.units.iter().any(|other| other.unit_id == ENGINE), "qwen_module_conflict");
                continue;
            }
            let pins = PINS.get_or_init(|| {
                let mut pins: Pins = serde_json::from_str(include_str!(
                    "../../../../../../distribution/components-src/tts.json"
                ))?;
                for file in &mut pins.files {
                    file.contents.sort_by(|a, b| a.path.cmp(&b.path));
                }
                Ok(pins)
            }).as_ref().map_err(|error| anyhow::anyhow!("invalid Qwen pins: {error}"))?;
            self.check_native_unit(plan, doc, unit, &pins.files)?;
        }
        Ok(())
    }

    fn check_native_unit(&self, plan: &pkg::Plan<'_>, doc: &pkg::Catalogue, unit: &pkg::Selected<'_>,
        pins: &[pkg::FileEntry]) -> Result<()>
    {
        let target = platform(&self.host).context("backend_unavailable")?;
        let build = &unit.build;
        ensure!(build.os == self.host.os && build.arch == self.host.arch && build.backend == self.host.backend
            && build.variant == format!("bundle-{}", self.host.backend), "platform_required");
        ensure!(unit.release_id == target.baseline, "qwen_release");
        // Optional edges not requested by the caller have already been pruned from the plan.
        let declared = doc.units().iter().find(|u| u.unit_id == unit.unit_id)
            .and_then(|u| u.releases.iter().find(|r| r.release_id == unit.release_id))
            .and_then(|r| r.builds.iter().find(|b| b.os == build.os && b.arch == build.arch
                && b.backend == build.backend && b.variant == build.variant)).context("missing_build")?;
        ensure!(declared.needs == build.needs, "qwen_dependencies");
        let marker = if unit.unit_id == ENGINE {
            ensure!(unit.protocol == "qwentts-native" && unit.abi == ABI, "unsupported_abi");
            ensure!(build.needs.is_empty(), "qwen_dependencies");
            format!("qwen3-tts/{}", target.native)
        } else {
            let (id, path) = module(&self.host).context("backend_unavailable")?;
            ensure!(unit.unit_id == id && unit.protocol == "qwen3-tts" && unit.abi == "ggml", "backend_conflict");
            ensure!(matches!(build.needs.as_slice(), [need] if !need.optional && need.unit_id == ENGINE
                && need.abi == ABI && need.release_id == unit.release_id)
                && plan.units.iter().any(|base| base.unit_id == ENGINE && base.abi == ABI
                    && base.release_id == unit.release_id && base.build.variant == build.variant), "qwen_dependencies");
            path
        };
        let [role] = build.roles.as_slice() else { anyhow::bail!("layout_denied") };
        let pin = plan.files.iter().find(|f| f.file_id == role.file_id).context("missing_pin")?;
        ensure!(pin.marker.as_deref() == Some(marker.as_str()), "layout_denied");
        ensure!(pins.iter().any(|trusted| trusted.same_execution(pin)), "pin_mismatch");
        Ok(())
    }
}

#[cfg(test)]
mod tests;
