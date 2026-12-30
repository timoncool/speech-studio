use super::{dir, module, module_component, Arc, Build, Path, PathBuf, DIR, LIBRARY};
use crate::app::component_sessions::Lease;

const ENGINE: &str = "qwen3-tts-engine";

pub(super) struct Selection {
    pub(super) path: PathBuf,
    build: Build,
    leases: Vec<Arc<Lease>>,
}

struct Members {
    library: Option<PathBuf>,
    backend: Option<PathBuf>,
}

fn members(
    unit: &str, build: Build, includes_engine: bool,
    mut lookup: impl FnMut(&str) -> Result<PathBuf, String>,
) -> Result<Members, String> {
    let library = if includes_engine {
        Some(lookup(&format!("models/{DIR}/{LIBRARY}"))?)
    } else {
        None
    };
    let backend = if unit == ENGINE {
        None
    } else {
        let name = module(build).ok_or("qwen3-tts: unexpected backend")?;
        let prefix = match (includes_engine, build) {
            (true, Build::Cuda12) => "cuda12/",
            (true, Build::Cuda13) => "cuda13/",
            _ => "",
        };
        Some(lookup(&format!("models/{DIR}/{prefix}{name}"))?)
    };
    Ok(Members { library, backend })
}

fn digest(path: &Path) -> Result<String, String> {
    speech_setup::sha256_file(path, &|| false)
        .map_err(|e| format!("qwen3-tts: {}: {e}", path.display()))?
        .ok_or_else(|| format!("qwen3-tts: verification cancelled: {}", path.display()))
}

fn select(
    root: &Path, build: Build, mut acquire: impl FnMut(&str) -> Result<Option<Members>, String>,
) -> Result<PathBuf, String> {
    let legacy = dir(root).join(LIBRARY);
    let standalone = acquire(ENGINE)?.map(|entry| entry.library.ok_or("qwen3-tts: missing engine")).transpose()?;
    let path = if let (Some(component), Some(name)) = (module_component(build), module(build)) {
        let specific = match build {
            Build::Cuda12 => Some("qwen3-tts-cuda12"),
            Build::Cuda13 => Some("qwen3-tts-cuda13"),
            _ => None,
        };
        let mut bundle = None;
        let mut projections = Vec::new();
        for unit in specific.into_iter().chain(std::iter::once(component)) {
            let Some(entry) = acquire(unit)? else { continue };
            let backend = entry.backend.ok_or("qwen3-tts: missing module")?;
            if let Some(path) = entry.library {
                // GGML opens only the flat sibling of the loaded library, never the logical CUDA path.
                if backend != path.with_file_name(name) || bundle.is_some() {
                    return Err("qwen3-tts: incompatible native module generation".into());
                }
                bundle = Some(path);
            } else {
                projections.push(backend);
            }
        }
        let path = match (bundle, standalone) {
            (Some(path), engine) => {
                if let Some(engine) = engine {
                    if digest(&engine)? != digest(&path)? {
                        return Err("qwen3-tts: conflicting native engines".into());
                    }
                }
                path
            }
            (None, Some(_)) => return Err(format!("qwen3-tts: missing compatible {name} bundle")),
            (None, None) => legacy,
        };
        let sibling = path.with_file_name(name);
        if !sibling.is_file() {
            return Err(format!("qwen3-tts: missing {}", sibling.display()));
        }
        for projected in projections {
            if digest(&sibling)? != digest(&projected)? {
                return Err("qwen3-tts: native module requires a matching projected library and restart".into());
            }
        }
        path
    } else {
        standalone.unwrap_or(legacy)
    };
    if !path.ends_with(Path::new(DIR).join(LIBRARY)) || !path.is_file() {
        return Err(format!("qwen3-tts: invalid library {}", path.display()));
    }
    Ok(path)
}

pub(super) fn resolve(root: &Path, build: Build) -> Result<Selection, String> {
    let snapshot = crate::jobs::current_components();
    let mut leases = Vec::new();
    let path = select(root, build, |unit| {
        let Some(snapshot) = &snapshot else { return Ok(None) };
        let lease = match snapshot.acquire(unit) {
            Ok(lease) => lease,
            Err(error) if error.to_string() == "not_selected" => return Ok(None),
            Err(error) => return Err(format!("{unit}: {error:#}")),
        };
        if !lease.includes(unit) {
            return Err(format!("qwen3-tts: generation does not include {unit}"));
        }
        let entry = members(unit, build, lease.includes(ENGINE), |member| {
            lease.lookup(member).map_err(|error| format!("{unit}: {error:#}"))
        })?;
        leases.push(lease);
        Ok(Some(entry))
    })?;
    Ok(Selection { path, build, leases })
}

impl Selection {
    pub(super) fn confirm(&self) -> Result<(), String> {
        for lease in &self.leases {
            lease.confirm(lease.generation(), false).map_err(|e| format!("qwen3-tts: {e:#}"))?;
        }
        Ok(())
    }

    pub(super) fn inspect(&self) -> Result<Resident, String> {
        let identity = |path: &Path| {
            let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            speech_setup::opened_identity(&file).map_err(|e| e.to_string())
        };
        let mut modules = Vec::new();
        if let Some(name) = module(self.build) {
            modules.push((self.build, identity(&self.path.with_file_name(name))?));
        }
        Ok(Resident { path: self.path.clone(), identity: identity(&self.path)?, modules })
    }
}

pub(super) struct Resident {
    path: PathBuf,
    identity: speech_setup::FileIdentity,
    modules: Vec<(Build, speech_setup::FileIdentity)>,
}

impl Resident {
    pub(super) fn check(&self, prior: &Self) -> Result<(), String> {
        if prior.path != self.path || prior.identity != self.identity || self.modules.iter().any(|new| {
            prior.modules.iter().any(|old| module(old.0) == module(new.0) && old != new)
        }) {
            return Err("qwen3-tts: restart required to switch the native library or module".into());
        }
        Ok(())
    }

    pub(super) fn remember(&mut self, next: Self) {
        for entry in next.modules {
            if !self.modules.contains(&entry) {
                self.modules.push(entry);
            }
        }
    }
}

#[cfg(test)]
#[path = "native_generation_tests.rs"]
mod tests;
