//! Independently delivered implementations of stable Speech interfaces. A catalogue
//! can name new providers; it cannot specify the executable to run, arguments,
//! working directory, model type or where in the user's profile to write.
//! Versioned layouts are deliberately distinct from the old single-file ABI.
use super::{Build, Choice, Registry};
use crate::engines::acpp;
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use speech_setup::package_catalogue::{self as pkg, Extract, FileRule, Kind, Root};
use std::collections::{BTreeMap, BTreeSet};

mod llama;
mod ffmpeg;

const WEIGHTS: &str = "portable-q8_0";
const MODULES: &str = "modules/{unit_id}/{release_id}";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Binding {
    pub slot: String,
    pub logical: String,
    pub member: String,
}

fn program(os: &str) -> &'static str {
    if os == "windows" { "audiocpp_server.exe" } else { "audiocpp_server" }
}

// Select an execution interface, not a product ID. A secondary card may need
// a different runtime from the one chosen automatically for card zero.
pub(crate) fn backend(variant: &str) -> Result<Build> {
    use crate::engines::hw::{local_inventory, Availability};
    use speech_sys::hw::CudaBuild;
    let build = match variant {
        "bundle-cpu" => return Ok(Build::Cpu),
        "bundle-cuda12" => Build::Cuda12,
        "bundle-cuda13" => Build::Cuda13,
        "bundle-vulkan" => Build::Vulkan,
        "bundle-metal" => Build::Metal,
        _ => anyhow::bail!("unknown_backend"),
    };
    let inv = local_inventory();
    let supported = match build {
        Build::Metal => Build::for_this_mac().is_some(),
        Build::Vulkan => matches!(&inv.vulkan, Availability::Available(cards) if !cards.is_empty()),
        Build::Cuda12 | Build::Cuda13 => matches!(&inv.cuda, Availability::Available(devices)
            if devices.cards.iter().any(|c| matches!((build, c.cuda_build),
                // cuda_build is the preferred build, not the only compatible
                // runtime. A card eligible for 13 also meets the 12 threshold.
                (Build::Cuda12, Some(_)) | (Build::Cuda13, Some(CudaBuild::Cuda13))))),
        Build::Cpu => true,
    };
    ensure!(supported, "backend_unavailable");
    Ok(build)
}

fn library(os: &str, path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    match os {
        "windows" => p.ends_with(".dll"),
        "macos" => p.ends_with(".dylib"),
        "linux" => p.ends_with(".so") || p.split_once(".so.").is_some_and(|(_, suffix)|
            suffix.split('.').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))),
        _ => false,
    }
}

fn server_layout(file: &pkg::FileEntry, os: &str) -> bool {
    let executable = program(os);
    let Some((parent, _)) = file.path.rsplit_once('/') else { return false };
    file.role == "server" && file.root == Root::Tools && file.extract == Extract::Flat
        && file.marker.as_deref() == Some(format!("{parent}/{executable}").as_str())
        && file.contents.iter().any(|m| m.path == executable && m.role == "program")
        && file.contents.iter().all(|m| {
            if m.path == executable { return m.role == "program"; }
            !m.path.contains('/') && m.role == m.path.to_ascii_lowercase()
                && (m.path == "LICENSE" || library(os, &m.path))
        })
}

pub(super) fn register(registry: &mut Registry, doc: &pkg::Catalogue, build: Build) {
    llama::register(registry, doc, build);
    ffmpeg::register(registry, doc);
    // The environment override is a developer's explicit choice, not a managed server.
    if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_none() {
        let os = registry.host.os.clone();
        let archive = if os == "windows" { "_server.zip" } else { "_server.tar.gz" };
        let template = format!("{MODULES}/{os}-{}/{}/{archive}", registry.host.arch, build.folder());
        let variant = format!("bundle-{}", registry.host.backend);
        let layouts: BTreeSet<BTreeMap<_, _>> = doc.files().iter()
            .filter(|file| server_layout(file, &os))
            .map(|f| f.contents.iter().map(|m| (m.path.clone(), m.role.clone())).collect())
            .collect();
        for members in layouts {
            for owner in [Some(acpp::server_unit(build)), None] {
                registry.register(owner, Kind::Engine, "audio", "audiocpp", "v1", &variant,
                    FileRule {
                        role: "server".into(), root: Root::Tools, path: template.clone(), extract: Extract::Flat,
                        members: members.clone(),
                    });
            }
        }
    }
    if doc.units().iter().any(|u| u.kind == Kind::Model && u.family == "audio" &&
        u.releases.iter().any(|r| r.protocol == "audio8" && r.builds.iter().any(|b| b.variant == WEIGHTS))) {
        for owner in [Some("audio8"), None] {
            registry.register(owner, Kind::Model, "audio", "audio8", "gguf", WEIGHTS,
                FileRule {
                    role: "weights".into(), root: Root::Models,
                    path: format!("{MODULES}/audio8/{}", speech_engines::audio8::GGUF),
                    extract: Extract::None, members: Default::default(),
                });
        }
    }
}

pub(super) fn check(plan: &pkg::Plan<'_>, host: &pkg::Host, build: Build) -> Result<()> {
    llama::check(plan, host, build)?;
    for entry in &plan.units {
        let b = &entry.build;
        if llama::reserved(entry.unit_id) && entry.protocol != "llama-server" {
            anyhow::bail!("unsupported_family");
        }
        let server = entry.family == "audio" && entry.protocol == "audiocpp" && b.variant.starts_with("bundle-");
        let model = entry.family == "audio" && entry.protocol == "audio8" && b.variant == WEIGHTS;
        if !server && !model { continue; }
        // Nothing in these self-contained interfaces interprets dependency-supplied files.
        ensure!(plan.units.len() == 1 && b.needs.is_empty(), "unexpected_dependencies");
        if server {
            ensure!(b.os == host.os && b.arch == host.arch && b.backend == host.backend, "platform_required");
            ensure!(plan.files.len() == 1 && server_layout(plan.files[0], &host.os), "layout_denied");
            // A provider may not impersonate a different legacy slot.
            let reserved = [Build::Cpu, Build::Cuda12, Build::Cuda13, Build::Metal, Build::Vulkan]
                .into_iter().find(|&other| acpp::server_unit(other) == entry.unit_id);
            ensure!(reserved.is_none_or(|slot| slot == build), "backend_conflict");
        }
    }
    Ok(())
}

pub(crate) fn binding(choice: &Choice, build: Build) -> Option<Binding> {
    if choice.family == "analysis" && choice.kind == Kind::Engine && choice.protocol == "llama-server"
        && choice.abi == "openai-v1" && choice.variant.starts_with("bundle-") {
        let slot = speech_setup::llama_unit(build);
        let os = std::env::consts::OS;
        let suffix = format!("{slot}/{}", llama::program(os));
        return Some(Binding {
            slot: slot.into(), logical: format!("tools/{suffix}"),
            member: format!("tools/modules/{}/{}/{os}-{}/{suffix}",
                choice.unit_id, choice.release_id, std::env::consts::ARCH),
        });
    }
    if choice.family != "audio" { return None; }
    let (slot, root, suffix, platform) = match (choice.kind, choice.protocol.as_str(), choice.abi.as_str()) {
        (Kind::Engine, "audiocpp", "v1") if choice.variant.starts_with("bundle-") => (
            acpp::server_unit(build), "tools", format!("{}/{}", build.folder(), program(std::env::consts::OS)),
            format!("{}-{}/", std::env::consts::OS, std::env::consts::ARCH),
        ),
        (Kind::Model, "audio8", "gguf") if choice.variant == WEIGHTS => (
            "audio8", "models", format!("audio8/{}", speech_engines::audio8::GGUF), String::new(),
        ),
        _ => return None,
    };
    Some(Binding {
        slot: slot.into(), logical: format!("{root}/{suffix}"),
        member: format!("{root}/modules/{}/{}/{platform}{suffix}", choice.unit_id, choice.release_id),
    })
}
