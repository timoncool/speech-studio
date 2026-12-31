use super::*;

fn refused(unit: &Unit, release: &Release, code: &'static str) -> Error {
    Error {
        code,
        unit_id: Some(unit.unit_id.clone()),
        release_id: Some(release.release_id.clone()),
    }
}

fn meets(actual: Option<&[u32]>, minimum: Option<&[u32]>) -> bool {
    let Some(required) = minimum else { return true };
    let Some(version) = actual.filter(|v| !v.is_empty()) else { return false };
    version.iter().copied().chain(std::iter::repeat(0)).take(required.len()).ge(required.iter().copied())
}

impl Host {
    /// The Metal compute choice does not change the CPU runtime used by ORT.
    pub fn macos_cpu_ort(&self) -> bool {
        self.macos_shared_cpu()
    }

    pub fn macos_shared_cpu(&self) -> bool {
        self.os == "macos" && self.arch == "aarch64" && matches!(self.backend.as_str(), "cpu" | "metal")
    }
}

impl FileRule {
    fn permits(&self, unit: &Unit, release: &Release, file: &FileEntry) -> bool {
        let mut release_seen = false;
        let matches = self.path.split('/').map(|segment| match segment {
            "{unit_id}" => unit.unit_id.as_str(),
            "{release_id}" if !release_seen => {
                release_seen = true;
                release.release_id.as_str()
            }
            other => other,
        }).eq(file.path.split('/'));
        self.role == file.role && self.root == file.root && self.extract == file.extract
            && matches
            && self.members.len() == file.contents.len()
            && file.contents.iter().all(|m| self.members.get(&m.path) == Some(&m.role))
    }
}

struct Resolver<'a, 'h> {
    host: &'h Host,
    accepts: &'h dyn Fn(usize, &Unit) -> bool,
    requested: BTreeSet<&'a str>,
    exact: BTreeMap<&'a str, &'a Release>,
    units: BTreeMap<&'a str, &'a Unit>,
    files: BTreeMap<&'a str, &'a FileEntry>,
    chosen: BTreeMap<&'a str, Selected<'a>>,
    order: Vec<&'a str>,
}

impl<'a> Resolver<'a, '_> {
    fn select(&self, unit: &'a Unit, release: &'a Release) -> Result<&'a Build, Error> {
        let fail = |code| refused(unit, release, code);
        if release.withdrawn {
            return Err(fail("withdrawn"));
        }
        let mut adapters: Vec<_> = self.host.adapters.iter().enumerate()
            .filter(|(index, a)| a.kind == unit.kind && a.family == unit.family && (self.accepts)(*index, unit))
            .map(|(_, a)| a).collect();
        if adapters.is_empty() {
            return Err(fail("unsupported_family"));
        }
        adapters.retain(|a| a.protocol == release.protocol);
        if adapters.is_empty() {
            return Err(fail("unsupported_protocol"));
        }
        adapters.retain(|a| a.abi == release.abi);
        if adapters.is_empty() {
            return Err(fail("unsupported_abi"));
        }
        let mut builds: Vec<_> = release.builds.iter().collect();
        builds.retain(|b| b.os == "any" || b.os == self.host.os);
        if builds.is_empty() {
            return Err(fail("os_unavailable"));
        }
        builds.retain(|b| b.arch == "any" || b.arch == self.host.arch);
        if builds.is_empty() {
            return Err(fail("arch_unavailable"));
        }
        // Only these two Apple silicon packages have a CPU slot shared with Metal.
        let shared_cpu = matches!((unit.unit_id.as_str(), unit.kind, release.protocol.as_str()),
            ("onnxruntime", Kind::Runtime, "onnxruntime")
            | ("bsroformer-engine-cpu", Kind::Engine, "bsroformer-cli"));
        let backend = if self.host.macos_shared_cpu() && shared_cpu {
            "cpu"
        } else {
            &self.host.backend
        };
        builds.retain(|b| b.backend == "any" || b.backend == backend);
        if builds.is_empty() {
            return Err(fail("backend_unavailable"));
        }
        if let Some(wanted) = self.host.variants.get(&unit.unit_id) {
            builds.retain(|b| &b.variant == wanted);
        }
        builds.retain(|b| adapters.iter().any(|a| a.variant == b.variant));
        let build = match builds.as_slice() {
            [] => return Err(fail("variant_unavailable")),
            [one] => *one,
            _ => return Err(fail("ambiguous_variant")),
        };
        let req = &build.requirements;
        // Older catalogues can omit the deployment target. Known archive bytes
        // still require their minimum, whatever their file ID or delivery URL.
        if self.host.os == "macos" && build.roles.iter().any(|r| {
            crate::macos_archive_target(&self.files[r.file_id.as_str()].sha256)
                .is_some_and(|target| !self.host.features.contains(target))
        }) {
            return Err(fail("missing_feature"));
        }
        if !req.features.iter().all(|f| self.host.features.contains(f)) {
            return Err(fail("missing_feature"));
        }
        if !meets(self.host.driver.as_deref(), req.min_driver.as_deref()) {
            return Err(fail("driver_required"));
        }
        if !meets(self.host.libc.as_deref(), req.min_libc.as_deref()) {
            return Err(fail("libc_required"));
        }
        adapters.retain(|a| a.variant == build.variant && a.training == req.training);
        if adapters.is_empty() {
            return Err(fail("unsupported_training"));
        }
        if !adapters.iter().any(|a| {
            a.files.len() == build.roles.len() && build.roles.iter().all(|r| {
                a.files.iter().any(|rule| rule.permits(unit, release, self.files[r.file_id.as_str()]))
            })
        }) {
            return Err(fail("layout_denied"));
        }
        Ok(build)
    }

    /// Once a root release is chosen, every edge below it is exact. Use an
    /// explicit stack: the depth of the dependency chain is publisher input.
    fn expand(&mut self, root: &'a Unit, candidate: &'a Release) -> Result<(), Error> {
        enum Visit<'a> {
            Enter(&'a Unit, &'a Release),
            Leave(&'a Unit, &'a Release, &'a Build),
        }
        let mut stack = vec![Visit::Enter(root, candidate)];
        let mut active = BTreeSet::new();
        while let Some(step) = stack.pop() {
            match step {
                Visit::Enter(unit, release) => {
                    if self.exact.get(unit.unit_id.as_str()).is_some_and(|r| r.release_id != release.release_id) {
                        return Err(refused(unit, release, "version_conflict"));
                    }
                    if let Some(previous) = self.chosen.get(unit.unit_id.as_str()) {
                        if previous.release_id != release.release_id {
                            return Err(refused(unit, release, "version_conflict"));
                        }
                        continue;
                    }
                    if !active.insert(&unit.unit_id) {
                        return Err(refused(unit, release, "dependency_cycle"));
                    }
                    let build = self.select(unit, release)?;
                    stack.push(Visit::Leave(unit, release, build));
                    for need in build.needs.iter().rev() {
                        if need.optional && !self.requested.contains(need.unit_id.as_str()) {
                            continue;
                        }
                        let dependency = self.units.get(need.unit_id.as_str())
                            .ok_or_else(|| refused(unit, release, "unknown_dependency"))?;
                        let pin = dependency.releases.iter().find(|r| r.release_id == need.release_id)
                            .ok_or_else(|| refused(unit, release, "missing_release"))?;
                        if pin.abi != need.abi {
                            return Err(refused(dependency, pin, "dependency_abi"));
                        }
                        stack.push(Visit::Enter(dependency, pin));
                    }
                }
                Visit::Leave(unit, release, build) => {
                    active.remove(&unit.unit_id);
                    let mut build = build.clone();
                    build.needs.retain(|n| !n.optional || self.requested.contains(n.unit_id.as_str()));
                    self.order.push(&unit.unit_id);
                    self.chosen.insert(&unit.unit_id, Selected {
                        unit_id: &unit.unit_id,
                        kind: unit.kind,
                        family: &unit.family,
                        label: &unit.label,
                        release_id: &release.release_id,
                        version: &release.version,
                        order: release.order,
                        protocol: &release.protocol,
                        abi: &release.abi,
                        build,
                        pinned: unit.unit_id != root.unit_id || self.exact.contains_key(unit.unit_id.as_str()),
                        skipped: Vec::new(),
                    });
                }
            }
        }
        Ok(())
    }

    fn rewind(&mut self, checkpoint: usize) {
        for id in self.order.drain(checkpoint..) {
            self.chosen.remove(id);
        }
    }

    /// Roots have priority in stable id order. Only a conflicting exact pin
    /// can require reconsidering an earlier root's otherwise usable release.
    fn solve(mut self) -> Result<Plan<'a>, Error> {
        let roots: Vec<_> = self.requested.iter().map(|id| self.units[id]).collect();
        let mut checkpoints = vec![0; roots.len()];
        let mut skipped: Vec<Vec<Skipped>> = vec![Vec::new(); roots.len()];
        let mut index = 0;
        while index < roots.len() {
            let unit = roots[index];
            checkpoints[index] = self.order.len();
            if self.chosen.contains_key(unit.unit_id.as_str()) {
                index += 1;
                continue;
            }
            let candidate = match self.exact.get(unit.unit_id.as_str()) {
                Some(pin) => skipped[index].is_empty().then_some(*pin),
                None => unit.releases.get(skipped[index].len()),
            };
            if let Some(release) = candidate {
                match self.expand(unit, release) {
                    Ok(()) => {
                        self.chosen.get_mut(unit.unit_id.as_str()).unwrap().skipped = skipped[index].clone();
                        index += 1;
                    }
                    Err(cause) => {
                        self.rewind(checkpoints[index]);
                        skipped[index].push(Skipped { release_id: &release.release_id, cause });
                    }
                }
                continue;
            }
            let rejected = std::mem::take(&mut skipped[index]);
            let Some(conflict) = rejected.iter().find(|s| s.cause.code == "version_conflict") else {
                return Err(rejected[0].cause.clone());
            };
            loop {
                if index == 0 {
                    return Err(conflict.cause.clone());
                }
                index -= 1;
                if checkpoints[index] < self.order.len() {
                    let release_id = self.chosen[roots[index].unit_id.as_str()].release_id;
                    self.rewind(checkpoints[index]);
                    skipped[index].push(Skipped { release_id, cause: conflict.cause.clone() });
                    break;
                }
            }
        }

        let mut units = Vec::new();
        let mut files = BTreeMap::new();
        for id in self.order {
            let selected = self.chosen.remove(id).unwrap();
            for role in &selected.build.roles {
                let file = self.files[role.file_id.as_str()];
                files.insert(file.file_id.as_str(), file);
            }
            units.push(selected);
        }
        let bytes = files.values().try_fold(0u64, |total, f| total.checked_add(f.bytes))
            .ok_or_else(|| Error::new("size_overflow"))?;
        Ok(Plan { units, files: files.into_values().collect(), bytes })
    }
}

impl Catalogue {
    pub fn resolve(&self, host: &Host, requested: &[String]) -> Result<Plan<'_>, Error> {
        self.resolve_exact(host, requested, &BTreeMap::new())
    }

    pub fn resolve_exact(&self, host: &Host, requested: &[String], releases: &BTreeMap<String, String>)
        -> Result<Plan<'_>, Error>
    {
        self.resolve_scoped(host, requested, releases, |_, _| true)
    }

    /// A local consumer may restrict a host adapter to one installed component.
    pub fn resolve_scoped(&self, host: &Host, requested: &[String], releases: &BTreeMap<String, String>,
        accepts: impl Fn(usize, &Unit) -> bool) -> Result<Plan<'_>, Error>
    {
        let units: BTreeMap<_, _> = self.0.units.iter().map(|u| (u.unit_id.as_str(), u)).collect();
        let mut roots = BTreeSet::new();
        for id in requested {
            let unit = units.get(id.as_str()).ok_or_else(|| Error::new("unknown_unit"))?;
            roots.insert(unit.unit_id.as_str());
        }
        let mut exact = BTreeMap::new();
        for (id, release) in releases {
            if !roots.contains(id.as_str()) {
                return Err(Error::new("unknown_unit"));
            }
            let unit = units[id.as_str()];
            let pin = unit.releases.iter().find(|r| r.release_id == *release)
                .ok_or_else(|| Error::new("missing_release"))?;
            exact.insert(unit.unit_id.as_str(), pin);
        }
        Resolver {
            accepts: &accepts,
            exact,
            host,
            requested: roots,
            units,
            files: self.0.files.iter().map(|f| (f.file_id.as_str(), f)).collect(),
            chosen: BTreeMap::new(),
            order: Vec::new(),
        }.solve()
    }
}
