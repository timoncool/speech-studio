use super::*;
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
    markers: [Marker; 2],
    direct: [Pin; 2],
}

// Earlier direct builds did not issue receipts; even their genuine hashes cannot establish ownership.
fn build(id: &str) -> Option<Build> {
    let (parts, direct) = match id {
        CUDA => (platform::TRANSCRIBE_ENGINE, [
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
        ]),
        CPU => (platform::TRANSCRIBE_ENGINE_CPU, [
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
        ]),
        VULKAN => (platform::TRANSCRIBE_ENGINE_VULKAN, [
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
        ]),
        _ => return None,
    };
    let [archive] = parts.files else { return None };
    let &[entry, ggml] = parts.markers else { return None };
    Some(Build { archive: archive.clone(), markers: [entry, ggml], direct })
}

#[cfg(test)]
pub(super) struct TestPins {
    archive: FileSpec,
    direct: FileSpec,
    library_size: u64,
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
impl<'a> From<(&'a Path, &FileSpec, &FileSpec, u64)> for TestRoot<'a> {
    fn from((repo_root, archive, direct, library_size): (&'a Path, &FileSpec, &FileSpec, u64)) -> Self {
        Self { repo_root, test_pins: Some(TestPins { archive: archive.clone(), direct: direct.clone(), library_size }) }
    }
}

impl Build {
    fn accepts(&self, c: &Component, f: &FileSpec, root: &Path, written: &[PathBuf]) -> bool {
        let pin = &self.archive;
        c.delivery == Delivery::Download && c.files.len() == 1 && c.size == pin.size
            && f.extract == Extract::Flat && pin.extract == Extract::Flat
            && f.dest_rel == format!("models/{}/_engine.zip", c.id) && f.dest_rel == pin.dest_rel
            && f.size == pin.size && f.sha256 == pin.sha256 && f.url == pin.url
            && c.markers.len() == 2
            && ["transcribe.dll", "transcribe-ggml.dll"].iter().all(|name| {
                let rel = format!("models/{}/{name}", c.id);
                written.contains(&root.join(&rel)) && self.markers.iter().any(|pin| {
                    pin.rel == rel && c.markers.iter().any(|m| m.rel == rel && m.expect == pin.expect)
                })
            })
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
    let Some(engine) = build(component.id) else { return Ok(false) };
    #[cfg(test)]
    let engine = {
        let mut engine = engine;
        if let Some(test) = &install.test_pins {
            engine.archive.size = test.archive.size;
            engine.archive.sha256 = test.archive.sha256;
            engine.markers[0].expect = test.library_size;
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
    let rel = format!("models/{}/transcribe_engine.dll", component.id);
    let rels = [rel.clone(), format!("{rel}.json")];
    let roots = Roots::resolve(root);
    let Some([dll, record]) = targets(root, &roots, &rels)? else { return Ok(false) };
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
        for id in [CUDA, CPU, VULKAN] {
            let engine = build(id).unwrap();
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
        for id in ["transcribe-engine-cuda12", "TRANSCRIBE-ENGINE", "cuda-runtime", "other"] {
            assert!(build(id).is_none());
        }
    }

    #[test]
    fn current_archive_and_both_staged_markers_are_required() {
        let root = Path::new("data");
        for (id, parts) in [
            (CUDA, platform::TRANSCRIBE_ENGINE),
            (CPU, platform::TRANSCRIBE_ENGINE_CPU),
            (VULKAN, platform::TRANSCRIBE_ENGINE_VULKAN),
        ] {
            let engine = build(id).unwrap();
            let c = &Component {
                id, name: id.into(), purpose: String::new(), requirement: Requirement::Required,
                delivery: Delivery::Download, size: parts.size, files: parts.files, markers: parts.markers, external_url: None,
            };
            let f = &c.files[0];
            let written: Vec<_> = c.markers.iter().map(|m| root.join(m.rel)).collect();
            assert!(engine.accepts(c, f, root, &written));
            assert!(!engine.accepts(c, f, root, &written[1..]));
            assert!(!engine.accepts(c, f, root, &written[..1]));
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
