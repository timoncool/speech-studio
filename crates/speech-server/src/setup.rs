pub use speech_setup::*;

/// The setup manifest with the active verified remote catalogue applied over the built-in pins.
/// The transform is registered into speech-setup itself, so this is manifest() exactly once, not twice.
pub fn manifest() -> Vec<Component> {
    crate::components::register_manifest_transform();
    speech_setup::manifest()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{remove_components, setup_status};
    use std::path::{Path, PathBuf};

    fn comp(id: &str) -> Component {
        manifest().into_iter().find(|c| c.id == id).unwrap_or_else(|| panic!("нет компонента {id}"))
    }

    fn temp_root(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dub-setup-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Файл нужного размера без записи содержимого (для проверок по размеру, не по хэшу).
    fn sized(path: &Path, size: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(path).unwrap().set_len(size).unwrap();
    }

    #[test]
    fn eng_remove_recognition_weights_match_the_shared_catalogue() {
        use acpp_server::recognition::{LANGID, MODELS, VAD};
        assert!(!MODELS.is_empty());
        for m in MODELS {
            let c = comp(m.component);
            assert_eq!(c.delivery, Delivery::Download);
            let [f] = c.files else { panic!("{}: one file", c.id) };
            assert!(matches!(f.extract, Extract::None));
            assert_eq!((f.url, f.size, f.sha256), (m.download.url, m.download.size, m.download.sha256), "{}", c.id);
            assert_eq!(std::path::Path::new(f.dest_rel), std::path::Path::new("models").join(m.dir).join(m.file), "{}", c.id);
        }
        for h in [&VAD, &LANGID] {
            let c = comp(h.id);
            assert_eq!(c.delivery, Delivery::Download);
            let [f] = c.files else { panic!("{}: one file", c.id) };
            assert!(matches!(f.extract, Extract::None));
            assert_eq!((f.url, f.size, f.sha256), (h.download.url, h.download.size, h.download.sha256), "{}", c.id);
            assert_eq!(std::path::Path::new(f.dest_rel), std::path::Path::new("models").join(h.dir).join(h.file), "{}", c.id);
        }
    }

    #[test]
    fn eng_remove_eng_setup_migration_only_offers_pinned_servers() {
        use acpp_server::asset::Build;
        let all = manifest();
        // Historical inventory names must not leak into the public catalogue under another id.
        for c in &all {
            assert!(!c.id.starts_with("transcribe-engine"));
            for path in c.files.iter().flat_map(|f| [f.url, f.dest_rel]).chain(c.markers.iter().map(|m| m.rel)) {
                let lower = path.to_ascii_lowercase();
                assert!(!lower.contains("transcribe.cpp") && !lower.contains("transcribe-engine") && !lower.contains("transcribe_server") && !lower.contains("transcribe-server"), "{}: {path}", c.id);
            }
        }
        let automatic = build::build();
        let card = build::build_for("gpu").ok();
        for b in [Build::Cuda13, Build::Cuda12, Build::Vulkan, Build::Cpu, Build::Metal] {
            let id = build::component_for(b, automatic);
            let component = all.iter().find(|c| c.id == id);
            let Some(asset) = b.server() else {
                assert!(component.is_none(), "{id}");
                continue;
            };
            if matches!(b, Build::Cuda13 | Build::Cuda12) && Some(b) != card {
                assert!(component.is_none(), "{id}");
                continue;
            }
            let c = component.unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(c.delivery, Delivery::Download);
            assert_eq!(c.requirement, if b == automatic { Requirement::Required } else { Requirement::Optional });
            let [f] = c.files else { panic!("{id}: one archive") };
            assert_eq!((f.url, f.size, f.sha256), (asset.url, asset.size, asset.sha256), "{id}");
            assert!(matches!(f.extract, Extract::Flat));
            let dir = Path::new("tools").join(b.folder());
            let archive = if cfg!(windows) { "_server.zip" } else { "_server.tar.gz" };
            let program = if cfg!(windows) { "audiocpp_server.exe" } else { "audiocpp_server" };
            assert_eq!(Path::new(f.dest_rel), dir.join(archive));
            assert!(c.markers.iter().any(|m| Path::new(m.rel) == dir.join(program) && m.expect == 0), "{id}");
        }
    }

    #[test]
    fn audiocpp_update_preserves_the_installed_generation_until_commit() {
        use sha2::{Digest, Sha256};
        use std::fs;
        use std::io::{Cursor, Write};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let models = root.join("models");
        let server = root.join("tools/audiocpp-cpu/audiocpp_server.exe");
        let library = server.with_file_name("ggml.dll");
        let active = models.join("active.json");
        let generation = |version: &[u8]| {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for name in ["audiocpp_server.exe", "ggml.dll"] {
                zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(version).unwrap();
            }
            let bytes = zip.finish().unwrap().into_inner();
            let pin = FileSpec {
                url: "https://example.invalid/server.zip",
                dest_rel: "tools/audiocpp-cpu/_server.zip",
                size: bytes.len() as u64,
                sha256: Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect::<String>().leak(),
                extract: Extract::Flat,
            };
            let component = Component {
                id: "audiocpp-cpu", name: "audio.cpp".into(), purpose: String::new(),
                requirement: Requirement::Required, delivery: Delivery::Download,
                size: pin.size, files: vec![pin].leak(), external_url: None,
                markers: &[Marker { rel: "tools/audiocpp-cpu/audiocpp_server.exe", expect: 0 }],
            };
            let plan = TransferPlan::full(root, &models, vec![component], &["audiocpp-cpu".into()]).unwrap();
            (plan, bytes)
        };
        let (old, original) = generation(b"old");
        let (next, update) = generation(b"new");
        let part = part_path(root, next.pins()[0]);
        fs::create_dir_all(part.parent().unwrap()).unwrap();
        let install = |plan: &TransferPlan, selection: &[u8], verify: &dyn Fn() -> Result<(), DlError>| {
            fetch_plan(plan, &|| false, &|_| {}, || Ok((Some(selection.to_vec()), ())), verify, |_| ())
        };
        let check = |plan: &TransferPlan, version: &[u8], selection: &[u8]| {
            recover_installation(root, &models).unwrap();
            assert!(plan.intact(&|| false).unwrap());
            assert_eq!(fs::read(&server).unwrap(), version);
            assert_eq!(fs::read(&library).unwrap(), version);
            assert_eq!(fs::read(&active).unwrap(), selection);
        };
        let previous = br#"{"version":1}"#;
        let current = br#"{"version":2}"#;
        fs::write(&part, original).unwrap();
        install(&old, previous, &|| Ok(())).unwrap();
        check(&old, b"old", previous);

        let mut oversized = next.components()[0].clone();
        oversized.size = 1 << 60;
        oversized.files = vec![FileSpec { size: oversized.size, ..next.pins()[0].clone() }].leak();
        let over_budget = TransferPlan::full(root, &models, vec![oversized], next.ids()).unwrap();
        assert_eq!(over_budget.check_space().unwrap_err().code, "disk_space");
        check(&old, b"old", previous);

        let mut corrupt = update.clone();
        corrupt[0] ^= 1;
        for (data, code) in [(&update[..update.len() / 2], "size_mismatch"), (&corrupt[..], "hash_mismatch")] {
            fs::write(&part, data).unwrap();
            fs::write(part.with_extension("part.done"), 0u64.to_le_bytes()).unwrap();
            let error = install(&next, current, &|| panic!("invalid archive published")).unwrap_err();
            assert_eq!(error.code, code);
            assert!(!part.exists());
            check(&old, b"old", previous);
        }

        fs::write(&part, &update).unwrap();
        let error = install(&next, current, &|| {
            assert_eq!(fs::read(&server).unwrap(), b"new");
            assert_eq!(fs::read(&active).unwrap(), current);
            Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into())
        }).unwrap_err();
        assert_eq!(error.code, "disk_space");
        check(&old, b"old", previous);
        assert_eq!(fs::read(&part).unwrap(), update);

        install(&next, current, &|| Ok(())).unwrap();
        assert!(!part.exists());
        check(&next, b"new", current);
        check(&next, b"new", current);
    }

    #[test]
    fn an_empty_root_reports_every_download_missing_with_its_size() {
        let root = temp_root("empty");
        let st = setup_status(&root);
        for c in st.components.iter().filter(|c| c.delivery == Delivery::Download && c.id != "ffmpeg") {
            assert!(!c.installed, "{} установлен в пустом корне", c.id);
            assert_eq!(c.bytes_on_disk, 0, "{}", c.id);
            assert!(c.space_needed >= c.size, "{}: места меньше размера закачки", c.id);
        }
        assert!(!st.ready);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn removal_frees_the_files_and_the_partial_download() {
        let root = temp_root("remove");
        let all = manifest();
        let tiny = all.iter().find(|c| c.id == "langid").unwrap();
        for f in tiny.files {
            sized(&root.join(f.dest_rel), f.size);
        }
        let leftover = part_path(&root, &all.iter().find(|c| c.id == "roformer-q4").unwrap().files[0],
        );
        sized(&leftover, 1000);
        assert!(component_status(&root, tiny).installed);

        let r = remove_components(&root, &["langid".to_string(), "roformer-q4".to_string()],
        ).unwrap();
        assert_eq!(r.removed, vec!["langid".to_string(), "roformer-q4".to_string()]);
        assert_eq!(r.freed_bytes, tiny.size + 1000);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert!(!component_status(&root, tiny).installed);
        assert!(!root.join("models/langid-voxlingua107").exists(), "пустой каталог модели снят");
        assert!(root.join("models").is_dir(), "models/ остаётся");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn removal_refuses_what_the_app_does_not_install() {
        let root = temp_root("refuse");
        if cfg!(windows) {
            assert_eq!(remove_components(&root, &["vcruntime".to_string()]).unwrap_err().code, "not_removable");
        }
        if !cfg!(target_os = "macos") {
            assert_eq!(remove_components(&root, &["nvidia-driver".to_string()]).unwrap_err().code, "not_removable");
        }
        assert_eq!(remove_components(&root, &["nope".to_string()]).unwrap_err().code, "unknown_component");
        let _busy = try_claim(&["roformer-q5".to_string()]).unwrap();
        assert_eq!(remove_components(&root, &["roformer-q5".to_string()]).unwrap_err().code, "busy");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn all_installed_on_this_machine() {
        // Манифест против реального диска. repo_root — из SPEECH_STUDIO_ROOT (задаётся в CI/приёмке), иначе
        // CARGO_MANIFEST_DIR/../..; без models/ тест пропускается.
        let repo_root = std::env::var("SPEECH_STUDIO_ROOT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
            });
        if !repo_root.join("models").is_dir() {
            eprintln!("skip: нет {}/models (не приёмочная машина)", repo_root.display());
            return;
        }
        let st = setup_status(&repo_root);
        let mut broken = Vec::new();
        for c in &st.components {
            // Драйвер зависит от железа; опциональные кванты — взаимозаменяемые альтернативы дефолту.
            if c.delivery == Delivery::External || c.requirement == Requirement::Optional {
                continue;
            }
            if !c.installed {
                broken.push(format!("{} (missing: {:?})", c.id, c.missing));
            }
        }
        assert!(broken.is_empty(), "не установлены компоненты: {broken:?}");
    }
}
