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

    /// The recognition models and their engine download the same files as dub_asr::tcpp names, so every program
    /// that keeps them takes them from its neighbour.
    #[test]
    fn transcribe_cpp_components_are_dub_asrs() {
        for m in crate::engines::tcpp_asr::MODELS {
            let c = comp(m.component);
            let [f] = c.files else { panic!("{}: one file", c.id) };
            assert_eq!((f.url, f.size, f.sha256), (m.download.url, m.download.size, m.download.sha256), "{}", c.id);
            assert_eq!(std::path::Path::new(f.dest_rel), std::path::Path::new("models").join(m.dir).join(m.file), "{}", c.id);
        }
        for h in [&dub_asr::tcpp::VAD, &dub_asr::tcpp::LANGID] {
            let c = comp(h.id);
            let [f] = c.files else { panic!("{}: one file", c.id) };
            assert_eq!((f.url, f.size, f.sha256), (h.download.url, h.download.size, h.download.sha256), "{}", c.id);
            assert_eq!(std::path::Path::new(f.dest_rel), std::path::Path::new("models").join(h.dir).join(h.file), "{}", c.id);
        }
        // the builds this platform ships: CUDA 13, Vulkan and the processor (not yet CUDA 12.9), on a Mac the processor's
        // slot alone
        let shipped = dub_asr::tcpp::Build::ALL
            .into_iter()
            .filter(|b| *b != dub_asr::tcpp::Build::Cuda12 && !(cfg!(target_os = "macos") && *b != dub_asr::tcpp::Build::Cpu));
        for b in shipped {
            let d = b.download();
            assert!(!manifest().iter().any(|c| c.id == b.dir()));
            let legacy = legacy_asr_parts(b).unwrap();
            let [f] = legacy.files else { panic!("{b:?}: one file") };
            assert_eq!((f.url, f.size, f.sha256), (d.url, d.size, d.sha256), "{b:?}");
            let file = dub_asr::tcpp::ARCHIVE.unwrap_or(dub_asr::tcpp::LIBRARY);
            assert_eq!(std::path::Path::new(f.dest_rel), std::path::Path::new("models").join(b.dir()).join(file), "{b:?}");
            let library = std::path::Path::new("models").join(b.dir()).join(dub_asr::tcpp::LIBRARY);
            assert!(legacy.markers.iter().any(|m| std::path::Path::new(m.rel) == library && m.expect == b.library_size()), "{b:?}");
        }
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
