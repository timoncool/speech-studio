use super::*;
use acpp_server::asset::Build as Server;
use crate::installed::storage::Roots;
use std::os::windows::fs::OpenOptionsExt;

const CUDA: &str = "transcribe-engine";
const CPU: &str = "transcribe-engine-cpu";
const VULKAN: &str = "transcribe-engine-vulkan";

pub(super) fn pair_member(rel: &str) -> bool {
    let Some((dir, name)) = rel.rsplit_once('/') else { return false };
    if !matches!(name.to_uppercase().as_str(), "TRANSCRIBE_ENGINE.DLL" | "TRANSCRIBE_ENGINE.DLL.JSON") {
        return false;
    }
    [CUDA, CPU, VULKAN].iter().any(|id| dir.eq_ignore_ascii_case(&format!("models/{id}")))
}

struct Pin {
    url: &'static str,
    size: u64,
    sha256: &'static str,
}

struct Build {
    archive: FileSpec,
    marker: Marker,
    legacy_id: &'static str,
    server: Server,
    direct: [Pin; 2],
}

// The historical URLs identify receipts only. Earlier direct builds issued none.
fn replacement(server: Server) -> Option<Build> {
    let legacy_id = match server {
        Server::Cpu => CPU,
        Server::Cuda13 => CUDA,
        Server::Vulkan => VULKAN,
        _ => return None,
    };
    let direct = match legacy_id {
        CUDA => [
            Pin {
                url: "https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.1.3/transcribe_engine.dll",
                size: 144406016,
                sha256: "e38b5d275449cd1453e09e1e40560e9da07f8d5715b1bc8403facb3b7b9b9009",
            },
            Pin {
                url: "https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.1.4/transcribe_engine.dll",
                size: 144430592,
                sha256: "b4d4cfef4a3a5802cd2426b539de86758a7f92c0acbeb4ea5ade917bff7ac380",
            },
        ],
        CPU => [
            Pin {
                url: "https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.1.3/transcribe_engine-cpu.dll",
                size: 3558912,
                sha256: "64df1c98b5b6da2b77e6102f3c852adcb2e285336fc49085f7ee63cfddc0855c",
            },
            Pin {
                url: "https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.1.4/transcribe_engine-cpu.dll",
                size: 3560960,
                sha256: "c39fa05fd6762fa8a29199a8d90765cab5c7afdfec1bd5dcdfd7bcf1cfc6af9a",
            },
        ],
        VULKAN => [
            Pin {
                url: "https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.1.3/transcribe_engine-vulkan.dll",
                size: 48806400,
                sha256: "a82e53b5f09293a6c3577229397a800230bfd0cac821782b1be6e21e576253d5",
            },
            Pin {
                url: "https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.1.4/transcribe_engine-vulkan.dll",
                size: 48807936,
                sha256: "5b0d2d194ebb838d18f4145f418a141321748c89a41f6ba8692e200597ca5bf8",
            },
        ],
        _ => return None,
    };
    let parts = platform::server_parts(server);
    let [archive] = parts.files else { return None };
    let &[marker] = parts.markers else { return None };
    Some(Build { archive: archive.clone(), marker, legacy_id, server, direct })
}

#[cfg(test)]
pub(super) struct TestPins {
    archive: FileSpec,
    direct: FileSpec,
}

#[cfg(test)]
pub(crate) struct TestRoot<'a> {
    pub(super) repo_root: &'a Path,
    pub(super) test_pins: Option<TestPins>,
}

#[cfg(test)]
impl<'a> From<&'a Path> for TestRoot<'a> {
    fn from(repo_root: &'a Path) -> Self {
        Self { repo_root, test_pins: None }
    }
}

#[cfg(test)]
impl<'a> From<(&'a Path, &FileSpec, &FileSpec)> for TestRoot<'a> {
    fn from((repo_root, archive, direct): (&'a Path, &FileSpec, &FileSpec)) -> Self {
        Self { repo_root, test_pins: Some(TestPins { archive: archive.clone(), direct: direct.clone() }) }
    }
}

impl Build {
    fn accepts(&self, c: &Component, f: &FileSpec, root: &Path, written: &[PathBuf]) -> bool {
        let pin = &self.archive;
        let matches = |file: &FileSpec| {
            file.extract == Extract::Flat && pin.extract == Extract::Flat && file.dest_rel == pin.dest_rel
                && file.size == pin.size && file.sha256 == pin.sha256 && file.url == pin.url
        };
        c.id == crate::build::component(self.server) && c.delivery == Delivery::Download
            && c.size == pin.size && matches(f) && matches!(c.files, [file] if matches(file))
            && matches!(c.markers, [m] if m.rel == self.marker.rel && m.expect == self.marker.expect)
            && written.contains(&root.join(self.marker.rel))
    }

    fn confirmed(&self, bytes: &[u8], rel: &str) -> Option<&Pin> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Direct {
            sha256: String,
            url: String,
            files: [Member; 1],
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Member {
            path: String,
            size: u64,
        }
        // serde's derived struct deserializer also accepts positional arrays.
        let json: Value = serde_json::from_slice(bytes).ok()?;
        if !json["files"][0].is_object() {
            return None;
        }
        let record: Direct = serde_json::from_slice(bytes).ok()?;
        let [file] = record.files;
        self.direct.iter().find(|pin| {
            file.path == rel && file.size == pin.size && record.url == pin.url && record.sha256 == pin.sha256
        })
    }
}

fn targets(root: &Path, roots: &Roots, rels: &[String; 2]) -> Result<Option<[PathBuf; 2]>, DlError> {
    let paths = rels.each_ref().map(|rel| root.join(rel));
    if rels.iter().zip(&paths).any(|(rel, path)| roots.target(rel) != *path) {
        return Ok(None);
    }
    for (rel, path) in rels.iter().zip(&paths) {
        let Some(meta) = inspect(root, path)? else { return Ok(None) };
        if linked(&meta) || !meta.is_file() || meta.permissions().readonly() {
            return Ok(None);
        }
        roots.checked(rel)?;
        match File::options().read(true).share_mode(0).open(path) {
            Ok(_) => {}
            Err(e) if matches!(e.raw_os_error(), Some(32 | 33)) => {
                tracing::warn!("busy legacy engine file {}: {e}", path.display());
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        }
        if !single_link(path)? {
            return Ok(None);
        }
    }
    Ok(Some(paths))
}

pub(super) fn retire(
    install: &mut Installation, tx: &mut Transaction, component: &Component, f: &FileSpec, written: &[PathBuf],
) -> Result<bool, DlError> {
    if retired_engine(component.id) || retired_file(f)
        || written.iter().any(|path| path.strip_prefix(install.root).is_ok_and(|rel| {
            retired_path(&rel.to_string_lossy().replace('\\', "/"))
        }))
    {
        return Err(invalid(format!("retired engine: {}", component.id)));
    }
    let Some(server) = [Server::Cpu, Server::Cuda13, Server::Vulkan].into_iter()
        .find(|&server| crate::build::component(server) == component.id) else { return Ok(false) };
    let Some(engine) = replacement(server) else { return Ok(false) };
    #[cfg(test)]
    let engine = {
        let mut engine = engine;
        if let Some(test) = &install.test_pins {
            engine.archive.size = test.archive.size;
            engine.archive.sha256 = test.archive.sha256;
            for pin in &mut engine.direct {
                if pin.url == test.direct.url {
                    pin.size = test.direct.size;
                    pin.sha256 = test.direct.sha256;
                }
            }
        }
        engine
    };
    let root = install.root;
    if !engine.accepts(component, f, root, written) {
        return Ok(false);
    }
    let rel = format!("models/{}/transcribe_engine.dll", engine.legacy_id);
    let rels = [rel.clone(), format!("{rel}.json")];
    let roots = Roots::resolve(root);
    let Some([dll, record]) = targets(root, &roots, &rels)? else { return Ok(false) };
    // The replacement archive lives under tools, outside the old model directory.
    let old_dir = key(dll.parent().unwrap());
    for other in install.all.iter().flat_map(|c| c.files).filter(|file| file.extract != Extract::None) {
        let dest = roots.target(other.dest_rel);
        let Some(dir) = dest.parent() else { continue };
        if !Path::new(&old_dir).starts_with(key(dir)) {
            continue;
        }
        if let Some(previous) = receipt(&roots, other)? {
            if previous.record.files.iter().any(|x| rels.iter().any(|name| name.eq_ignore_ascii_case(&x.path))) {
                return Ok(false);
            }
        }
    }
    let protected = protect(root, install.all, f)?;
    for path in [&dll, &record] {
        let name = key(path);
        if protected.contains(&name) || install.reserved.contains(&name) || install.names.0.contains_key(&name)
            || written.iter().any(|dest| key(dest) == name) {
            return Ok(false);
        }
    }
    let bytes = fs::read(&record)?;
    let Some(pin) = engine.confirmed(&bytes, &rel) else { return Ok(false) };
    if fs::metadata(&dll)?.len() != pin.size || digest(&dll, install.cancel)? != pin.sha256 {
        return Ok(false);
    }
    checkpoint(install.cancel)?;

    // stage_path remembers the first snapshot. Deny writes and renames across both
    // snapshots and the second proof; retire and apply must use these same snapshots.
    let changed = || invalid(format!("legacy engine changed: {rel}"));
    if targets(root, &roots, &rels)?.is_none() {
        return Err(changed());
    }
    {
        let _dll_guard = File::options().read(true).share_mode(1).open(&dll)?;
        let _record_guard = File::options().read(true).share_mode(1).open(&record)?;
        for path in [&dll, &record] {
            install.names.reserve(path, false).map_err(invalid)?;
            tx.stage_path(path)?;
        }
        if !regular(root, &dll)?.is_some_and(|m| m.len() == pin.size) || regular(root, &record)?.is_none()
            || !single_link(&dll)? || !single_link(&record)? || fs::read(&record)? != bytes
            || digest(&dll, install.cancel)? != pin.sha256 {
            return Err(changed());
        }
    }
    tx.retire(&dll)?;
    checkpoint(install.cancel)?;
    tx.retire(&record)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_receipted_windows_releases_bind_their_own_backend() {
        let releases = [
            (CUDA, "0.1.0", "", 144462848, "3dd4a84a225797dd54de41f9a542f5b402270e7ae766348b7882e8d0154b279b"),
            (CUDA, "0.1.1", "", 144513536, "80b90f1294f7d63dfb658fb5ebc6e06627d3d97931a2552bb8553deb7eeb9b52"),
            (CPU, "0.1.1", "-cpu", 3666432, "92511dcc9490fb4deb75c0d31c78de21ee826e50d90db1ffbeeff23865602be4"),
            (CUDA, "0.1.3", "", 144406016, "e38b5d275449cd1453e09e1e40560e9da07f8d5715b1bc8403facb3b7b9b9009"),
            (CPU, "0.1.3", "-cpu", 3558912, "64df1c98b5b6da2b77e6102f3c852adcb2e285336fc49085f7ee63cfddc0855c"),
            (VULKAN, "0.1.3", "-vulkan", 48806400, "a82e53b5f09293a6c3577229397a800230bfd0cac821782b1be6e21e576253d5"),
            (CUDA, "0.1.4", "", 144430592, "b4d4cfef4a3a5802cd2426b539de86758a7f92c0acbeb4ea5ade917bff7ac380"),
            (CPU, "0.1.4", "-cpu", 3560960, "c39fa05fd6762fa8a29199a8d90765cab5c7afdfec1bd5dcdfd7bcf1cfc6af9a"),
            (VULKAN, "0.1.4", "-vulkan", 48807936, "5b0d2d194ebb838d18f4145f418a141321748c89a41f6ba8692e200597ca5bf8"),
        ];
        for (id, server) in [(CUDA, Server::Cuda13), (CPU, Server::Cpu), (VULKAN, Server::Vulkan)] {
            let engine = replacement(server).unwrap();
            let rel = format!("models/{id}/transcribe_engine.dll");
            assert!(pair_member(&rel.to_uppercase()));
            assert!(pair_member(&format!("{rel}.JSON")));
            for (backend, version, suffix, size, sha256) in releases {
                let url = format!("https://github.com/timoncool/transcribe.cpp/releases/download/engine-{version}/transcribe_engine{suffix}.dll");
                let bytes = serde_json::to_vec(&json!({"url":url,"sha256":sha256,"files":[{"path":rel,"size":size}]})).unwrap();
                assert_eq!(engine.confirmed(&bytes, &rel).is_some(),
                    backend == id && matches!(version, "0.1.3" | "0.1.4"), "{id}: {url}");
            }
        }
        assert!(replacement(Server::Cuda12).is_none());
    }

    #[test]
    fn eng_remove_only_exact_server_and_staged_executable_authorize_migration() {
        let root = Path::new("data");
        for (id, server) in [(CUDA, Server::Cuda13), (CPU, Server::Cpu), (VULKAN, Server::Vulkan)] {
            let parts = platform::server_parts(server);
            let engine = replacement(server).unwrap();
            let c = &Component {
                id: crate::build::component(server), name: id.into(), purpose: String::new(), requirement: Requirement::Required,
                delivery: Delivery::Download, size: parts.size, files: parts.files, markers: parts.markers, external_url: None,
            };
            let f = &c.files[0];
            let written: Vec<_> = c.markers.iter().map(|m| root.join(m.rel)).collect();
            assert!(engine.accepts(c, f, root, &written));
            assert!(!engine.accepts(c, f, root, &written[1..]));
            assert!(!engine.accepts(c, f, root, &[root.join("tools/other/audiocpp_server.exe")]));
            for other in [
                FileSpec { url: "https://example.invalid/", ..f.clone() },
                FileSpec { dest_rel: "models/transcribe-engine/other.zip", ..f.clone() },
                FileSpec { sha256: "other", ..f.clone() },
                FileSpec { size: f.size + 1, ..f.clone() },
                FileSpec { extract: Extract::Tree, ..f.clone() },
            ] {
                assert!(!engine.accepts(c, &other, root, &written));
            }
            for other in [
                Component { markers: &c.markers[1..], ..c.clone() },
                Component { delivery: Delivery::Bundled, ..c.clone() },
                Component { id, ..c.clone() },
                Component { id: crate::build::component(Server::Cuda12), ..c.clone() },
                Component { id: "other", ..c.clone() },
            ] {
                assert!(!engine.accepts(&other, f, root, &written));
            }
        }
    }

    #[test]
    fn separate_profile_never_authorizes_either_pair() {
        let tmp = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let roots = Roots::new(root, external.path());
        let rel = format!("models/{CPU}/transcribe_engine.dll");
        let rels = [rel.clone(), format!("{rel}.json")];
        for name in &rels {
            for path in [root.join(name), roots.target(name)] {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, name).unwrap();
            }
        }
        assert!(targets(root, &roots, &rels).unwrap().is_none());
        assert!(targets(root, &Roots::new(root, &root.join("models")), &rels).unwrap().is_some());
        for name in &rels {
            for path in [root.join(name), roots.target(name)] {
                assert_eq!(fs::read(path).unwrap(), name.as_bytes());
            }
        }
    }
}
