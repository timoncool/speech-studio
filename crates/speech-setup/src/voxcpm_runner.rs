use crate::{Component, ComponentStatus, Delivery, Extract, FileSpec, Marker, Requirement};
use std::path::Path;

pub const SUPPORTED: bool = cfg!(all(windows, target_arch = "x86_64", target_env = "msvc"));
pub const RUNNER: &str = "voxcpm-runner";
pub const MODEL_ID: &str = "voxcpm2-training-q8";
pub const MODEL_REVISION: &str = "c4e9349121809f40e16d9d1a7e254eff5aa7b2b5";
pub const MODEL: FileSpec = FileSpec {
    url: "https://huggingface.co/ml-rust/VoxCPM2-Q8_0-GGUF/resolve/c4e9349121809f40e16d9d1a7e254eff5aa7b2b5/VoxCPM2-Q8_0.gguf",
    dest_rel: "models/voxcpm2-training-q8/VoxCPM2-Q8_0.gguf",
    size: 2_814_248_320,
    sha256: "73c9c5c8a079f77fdda474b865b81b15f450b72a2dfd37a4c1dffc99dfcd9b68",
    extract: Extract::None,
};

pub(super) fn model() -> Component {
    Component {
        id: MODEL_ID,
        name: "ml-rust VoxCPM2 Q8_0".into(),
        purpose: "voxr · LoRA · AudioVAE + tokenizer".into(),
        delivery: Delivery::Download,
        requirement: Requirement::Optional,
        size: MODEL.size,
        files: &[MODEL],
        markers: &[Marker { rel: MODEL.dest_rel, expect: MODEL.size }],
        external_url: None,
    }
}

pub fn model_status(data: &Path, models: &Path, component: &Component) -> ComponentStatus {
    crate::inspect_status(data, models, component, true, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn pins() {
        let all = crate::manifest();
        assert!(!all.iter().any(|c| c.id == RUNNER));
        assert_eq!(all.iter().filter(|c| c.id == MODEL_ID).count(), usize::from(SUPPORTED));
        assert_eq!(MODEL.size, 2_814_248_320);
        assert_eq!(MODEL.sha256, "73c9c5c8a079f77fdda474b865b81b15f450b72a2dfd37a4c1dffc99dfcd9b68");
        assert_eq!(crate::mirror_url(MODEL.url),
            format!("https://hf-mirror.com/ml-rust/VoxCPM2-Q8_0-GGUF/resolve/{MODEL_REVISION}/VoxCPM2-Q8_0.gguf"));
        assert!(crate::component_selection(MODEL_ID).is_empty());
        assert!(all.iter().filter(|c| c.id != MODEL_ID).flat_map(|c| c.files)
            .all(|file| !file.dest_rel.eq_ignore_ascii_case(MODEL.dest_rel)));
    }

    #[test]
    fn repair() {
        const TINY: FileSpec = FileSpec {
            size: 3,
            url: "https://example.invalid/VoxCPM2-Q8_0.gguf",
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ..MODEL
        };
        let component = Component {
            files: &[TINY], size: TINY.size,
            markers: &[Marker { rel: TINY.dest_rel, expect: TINY.size }], ..model()
        };
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let models = data.join("models");
        let path = data.join(TINY.dest_rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"bad").unwrap();
        assert!(!model_status(data, &models, &component).installed);
        let part = crate::with_suffix(&path, ".part");
        fs::write(&part, b"abc").unwrap();
        let plan = crate::TransferPlan::full(data, &models, vec![component.clone()], &[MODEL_ID.into()]).unwrap();
        let install = |cancel, reject| crate::fetch_plan(&plan, &|| cancel, &|_| {}, || Ok((None, ())), || {
            assert_eq!(fs::read(&path).unwrap(), b"abc");
            if reject {
                return Err(crate::DlError::new("invalid_installation", "fixture rejection"));
            }
            Ok(())
        }, |_| ());
        assert!(install(true, false).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"bad");
        assert!(install(false, true).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"bad");
        assert_eq!(fs::read(&part).unwrap(), b"abc");
        install(false, false).unwrap();
        assert!(model_status(data, &models, &component).installed);
        install(false, false).unwrap();
        let external = data.join("external");
        assert!(!model_status(data, &external, &component).installed);
        let roots = crate::Roots::new(data, &external);
        let report = crate::import_from_dir_in(&roots, std::slice::from_ref(&component),
            &models, Some(MODEL_ID), true, false);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(model_status(data, &external, &component).installed);
        let imported = external.join(TINY.dest_rel.strip_prefix("models/").unwrap());
        fs::remove_file(&imported).unwrap();
        fs::write(&imported, b"bad").unwrap();
        assert!(!model_status(data, &external, &component).installed);
        let report = crate::import_from_dir_in(&roots, std::slice::from_ref(&component),
            &models, Some(MODEL_ID), true, false);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(fs::read(imported).unwrap(), b"abc");
        assert_eq!(fs::read(path).unwrap(), b"abc");
    }
}
