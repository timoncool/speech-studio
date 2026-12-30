use super::*;
use crate::app::component_sessions::Lease;
use anyhow::{ensure, Context, Result};
use speech_setup::FileIdentity;
use std::sync::Arc;

pub(crate) struct Members {
    lease: Arc<Lease>,
    files: Vec<(String, FileIdentity)>,
}

impl Bundle {
    fn runtime_folder(build: Build) -> Result<&'static str> {
        match build {
            Build::Cuda12 => Ok("models/cuda12-runtime"),
            Build::Cuda13 => Ok("models/higgs-engine"),
            _ => anyhow::bail!("backend_unavailable"),
        }
    }

    pub(crate) fn runtime_directory(build: Build, mut lookup: impl FnMut(&str) -> Result<PathBuf>)
        -> Result<PathBuf>
    {
        let folder = Self::runtime_folder(build)?;
        let (version, fft) = if build == Build::Cuda12 { (12, 11) } else { (13, 12) };
        let mut directory = None;
        for (name, major) in [("cudart", version), ("cublas", version), ("cublasLt", version), ("cufft", fft)] {
            let file = if cfg!(windows) { format!("{name}64_{major}.dll") } else { format!("lib{name}.so.{major}") };
            let member = format!("{folder}/{file}");
            let path = lookup(&member)?;
            ensure!(path.ends_with(&member) && path.is_file(), "invalid_runtime");
            let parent = path.parent().context("invalid_runtime")?;
            ensure!(directory.get_or_insert_with(|| parent.to_owned()).as_path() == parent, "split_runtime");
        }
        directory.context("missing_runtime")
    }

    pub(crate) fn capture(snapshot: &JobSnapshot, root: &Path, models: &Path, build: Build,
        legacy_weights: Option<&str>) -> Result<Self>
    {
        ensure!(snapshot.belongs_to(root, models), "selection_changed");
        let asset = build.engine().context("backend_unavailable")?;
        let folder = asset.archive.rsplit_once('/').context("invalid_archive")?.0;
        let logical = format!("{folder}/{}", dub_sep::ENGINE_CLI_FILE);
        let mut managed = Vec::new();
        let mut acquire = |unit: &str, directory: &str| -> Result<Option<Arc<Lease>>> {
            let lease = match snapshot.acquire(unit) {
                Ok(lease) => lease,
                Err(error) if error.to_string() == "not_selected" => return Ok(None),
                Err(error) => return Err(error),
            };
            let files = lease.separation_files(unit, directory)?;
            managed.push(Members { lease: lease.clone(), files });
            Ok(Some(lease))
        };
        let program = acquire(build.component(), folder)?.map(|lease| lease.lookup(&logical)).transpose()?;
        let runtime = match build.runtime_component() {
            Some(unit) => acquire(unit, Self::runtime_folder(build)?)?
                .map(|lease| Self::runtime_directory(build, |member| lease.lookup(member))).transpose()?,
            None => None,
        };
        if managed.is_empty() {
            return Self::installed(root, models, build, legacy_weights);
        }
        let legacy_runtime = build.runtime_component().filter(|_| runtime.is_none());
        let mut bundle = Self::legacy_subset(root, models, build, legacy_weights, program, legacy_runtime)?;
        if let Some(path) = runtime {
            bundle.runtime_dirs.push(path);
        }
        bundle.managed = managed;
        Ok(bundle)
    }

    pub(super) fn paths(&self, root: &Path, models: &Path) -> Result<Vec<(PathBuf, &FileIdentity)>> {
        let mut paths = Vec::new();
        for (rel, identity) in &self.files {
            paths.push((speech_setup::MoveWriter::generation_source(root, models, rel)?, identity));
        }
        for members in &self.managed {
            for (rel, identity) in &members.files {
                paths.push((members.lease.lookup(rel)?, identity));
            }
        }
        Ok(paths)
    }

    pub(crate) fn check(&self, root: &Path, models: &Path) -> Result<()> {
        for (path, expected) in self.paths(root, models)? {
            let file = std::fs::File::open(path)?;
            ensure!(&speech_setup::opened_identity(&file)? == expected, "generation_changed");
        }
        Ok(())
    }
}
