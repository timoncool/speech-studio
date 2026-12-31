use super::Build;
use speech_setup::package_catalogue::{Adapter, Extract, FileRule, Host, Kind, Root, Unit};

mod analysis;
mod audio;
mod runtime;
mod tools;
pub(super) mod trainer;
mod tts;
mod voices;

pub(super) fn direct_consumer(id: &str) -> Option<(&'static str, &'static str)> {
    match id {
        "langid" => Some(("langid", analysis::LANGID)),
        "parakeet" => Some(("parakeet", analysis::PARAKEET)),
        "qwen3-tts-cuda" | "qwen3-tts-cuda12" | "qwen3-tts-cuda13" if !cfg!(target_os = "macos") => {
            Some(("qwen3-tts-cuda", tts::CUDA))
        }
        _ => None,
    }
}

pub(super) struct Registry {
    pub host: Host,
    owners: Vec<Option<&'static str>>,
}

impl Registry {
    pub fn new(build: Build, units: &[Unit]) -> Self {
        let backend = match build {
            Build::Cpu => "cpu",
            Build::Vulkan => "vulkan",
            Build::Cuda12 => "cuda12",
            Build::Cuda13 => "cuda13",
            Build::Metal => "metal",
        };
        let mut features = std::collections::BTreeSet::new();
        features.extend(dub_core::runtime::macos::features().map(str::to_owned));
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") {
            features.insert("avx2".into());
        }
        let driver = if matches!(build, Build::Cuda12 | Build::Cuda13)
            && units.iter().flat_map(|unit| &unit.releases).flat_map(|release| &release.builds)
                .any(|candidate| candidate.requirements.min_driver.is_some())
        {
            speech_sys::hw::gpu_report().driver_version.as_deref()
                .and_then(|s| s.split('.').map(str::parse).collect::<Result<Vec<u32>, _>>().ok())
        } else {
            None
        };
        let mut registry = Self {
            host: Host {
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
                backend: backend.into(),
                variants: Default::default(),
                features,
                driver,
                libc: speech_setup::glibc_version().map(|(major, minor)| vec![major, minor]),
                adapters: Vec::new(),
            },
            owners: Vec::new(),
        };
        audio::register(&mut registry, build);
        tts::register(&mut registry, build);
        runtime::register(&mut registry);
        analysis::register(&mut registry);
        tools::register(&mut registry);
        voices::register(&mut registry);
        registry
    }

    pub(super) fn register(&mut self, owner: Option<&'static str>, kind: Kind, family: &str, protocol: &str,
        abi: &str, variant: &str, file: FileRule)
    {
        self.owners.push(owner);
        self.host.adapters.push(Adapter {
            kind, family: family.into(), protocol: protocol.into(), abi: abi.into(),
            variant: variant.into(), training: None, files: vec![file],
        });
    }

    pub fn accepts(&self, index: usize, unit: &Unit) -> bool {
        if speech_setup::retired_engine(&unit.unit_id) { return false; }
        match self.owners[index] {
            Some(owner) => owner == unit.unit_id,
            None => unit.unit_id != speech_setup::voxcpm_runner::RUNNER
                && !runtime::reserved_cuda_id(&unit.unit_id)
                && direct_consumer(&unit.unit_id).is_none()
                && !self.owners.iter().flatten().any(|owner| *owner == unit.unit_id),
        }
    }
}

fn file(role: &str, root: Root, path: &str, extract: Extract, members: &[(&str, &str)]) -> FileRule {
    FileRule {
        role: role.into(), root, path: path.into(), extract,
        members: members.iter().map(|&(path, role)| (path.into(), role.into())).collect(),
    }
}
