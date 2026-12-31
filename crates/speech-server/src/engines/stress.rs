use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use crate::app::component_sessions::{Lease, Sessions};
use super::models;

pub use speech_text::ruaccent::*;

pub fn installed(repo_root: &Path) -> bool {
    if !matches!(selection(&crate::app::models_root(repo_root)), Ok(None)) {
        // An explicit choice must reach the loader, including its installation diagnostics.
        return true;
    }
    crate::setup::manifest()
        .iter()
        .find(|c| c.id == COMPONENT)
        .is_some_and(|c| crate::setup::component_status(repo_root, c).installed)
}

pub(crate) fn selection(models_root: &Path) -> Result<Option<bool>, String> {
    let settings = models::try_load_selection(models_root).map_err(|e| format!("RUAccent: {e}"))?;
    match settings.get("ruaccent_version") {
        None => Ok(None),
        Some(version) if version == "v1" => Ok(None),
        Some(version) if version == "v2" => match settings.get("ruaccent_dictionary") {
            None => Ok(Some(false)),
            Some(flag) if flag == "0" => Ok(Some(false)),
            Some(flag) if flag == "1" => Ok(Some(true)),
            _ => Err("invalid ruaccent_dictionary".into()),
        },
        _ => Err("invalid ruaccent_version".into()),
    }
}

struct Package {
    root: PathBuf,
    small: Arc<Lease>,
    dictionary: Option<Arc<Lease>>,
}

impl Package {
    fn selected(models_root: &Path, dictionary: bool) -> Result<Self, String> {
        let repo = models::LAUNCH.get().filter(|launch| launch.library == models_root)
            .map(|launch| launch.root.as_path()).or_else(|| models_root.parent())
            .ok_or("ruaccent2-small: invalid library")?;
        let snapshot = match crate::jobs::current_components() {
            Some(job) if job.belongs_to(repo, models_root) => job,
            Some(_) => return Err("ruaccent2-small: generation_changed".into()),
            None => Sessions::pin_live(repo, models_root).map_err(|e| format!("ruaccent2-small: {e:#}"))?,
        };
        let (root, small) = models::pinned_tts_generation(&snapshot, "ruaccent2-small",
            "ruaccent2/homograph_small/ctx_multi.onnx")?.ok_or("install ruaccent2-small")?;
        let dictionary = if dictionary {
            Some(models::pinned_tts_generation(&snapshot, "ruaccent2-dictionary",
                "ruaccent2/dictionary/accents.json.gz")?.ok_or("install ruaccent2-dictionary")?.1)
        } else {
            None
        };
        Ok(Self { root: root.join("ruaccent2"), small, dictionary })
    }

    fn tag(&self) -> String {
        format!("ruaccent2-small:{}:{}", self.small.generation(),
            self.dictionary.as_ref().map_or("off", |d| d.generation()))
    }

    fn load(&self) -> Result<v2_text::Stresser, String> {
        let staging;
        let mut root = self.root.as_path();
        let mut members = Vec::new();
        for relative in [
            "stress_patch.json.gz", "stress_small/meta.json", "stress_small/model.onnx",
            "homograph_small/cands.json", "homograph_small/ctx_multi.onnx", "homograph_small/majority.json",
            "homograph_small/meta.json", "homograph_small/morph_pick.json.gz", "homograph_small/morphdict.json.gz",
            "homograph_small/tokenizer/tokenizer.json", "homograph_small/tokenizer/tokenizer_config.json",
            "homograph_small/var_table.npy", "homograph_small/variants.json",
        ] {
            let path = self.small.lookup(&format!("models/ruaccent2/{relative}")).map_err(|e| e.to_string())?;
            if path != root.join(relative) {
                return Err(format!("ruaccent2-small: invalid member {relative}"));
            }
            members.push((relative, path));
        }
        if let Some(dictionary) = &self.dictionary {
            // The text loader expects one tree, but the dictionary has its own immutable generation.
            let relative = "dictionary/accents.json.gz";
            members.push((relative, dictionary.lookup(&format!("models/ruaccent2/{relative}")).map_err(|e| e.to_string())?));
            staging = tempfile::tempdir().map_err(|e| e.to_string())?;
            root = staging.path();
            for (relative, path) in members {
                crate::jobs::check_cancelled()?;
                let target = root.join(relative);
                std::fs::create_dir_all(target.parent().unwrap()).and_then(|_| std::fs::copy(path, target))
                    .map_err(|e| format!("ruaccent2: {relative}: {e}"))?;
            }
        }
        let options = v2_text::Options { use_dictionary: self.dictionary.is_some(), ..Default::default() };
        crate::jobs::check_cancelled()?;
        let model = v2_text::Stresser::load(root, options, &crate::app::ort_session)?;
        for lease in std::iter::once(&self.small).chain(&self.dictionary) {
            lease.confirm(lease.generation(), true).map_err(|e| format!("ruaccent2: {e:#}"))?;
        }
        Ok(model)
    }
}

pub(crate) fn model_tag(models_root: &Path) -> String {
    match selection(models_root).and_then(|choice| choice.map(|dict| Package::selected(models_root, dict)).transpose()) {
        Ok(None) => {
            let model = omograph_model(models_root);
            // Keep the legacy key when there is no overlay. A user can replace
            // the dictionary in place, keeping both its size and timestamp.
            let root = dir(models_root);
            if model == "tiny2" && (!root.join("nn/nn_omograph/tiny2/model.onnx").is_file()
                || !root.join("nn/nn_omograph/tiny2/tokenizer.json").is_file()) {
                return model;
            }
            match std::fs::read(root.join("user/yo_words.json.gz")) {
                Ok(bytes) => format!("{model}:yo:{}", blake3::hash(&bytes)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => model,
                Err(e) => format!("!ruaccent:yo:{}", e.kind()),
            }
        }
        Ok(Some(package)) => package.tag(),
        Err(error) => format!("!ruaccent:{error}"),
    }
}

static CACHE: Mutex<Option<(PathBuf, String, Arc<v2_text::Stresser>)>> = Mutex::new(None);

pub enum Selected {
    Legacy(Arc<Stresser>),
    Small(Arc<v2_text::Stresser>),
}

impl Selected {
    pub fn annotate(&self, text: &str) -> Result<Stressed, String> {
        match self {
            Self::Legacy(model) => model.annotate(text),
            Self::Small(model) => {
                crate::jobs::check_cancelled()?;
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| model.annotate(text)))
                    .map_err(|_| "ruaccent2-small: inference panic".to_string()).and_then(|result| result);
                if result.is_err() {
                    let mut cache = CACHE.lock().map_err(|_| "ruaccent2-small: cache lock")?;
                    if cache.as_ref().is_some_and(|(_, _, current)| Arc::ptr_eq(current, model)) {
                        *cache = None;
                    }
                }
                crate::jobs::check_cancelled()?;
                result.map(v2_text::Analysis::into_stressed)
            }
        }
    }
}

pub fn shared(models_root: &Path) -> Result<Selected, String> {
    if let Some(dictionary) = selection(models_root)? {
        crate::jobs::check_cancelled()?;
        let package = Package::selected(models_root, dictionary)?;
        let tag = package.tag();
        let mut cache = CACHE.lock().map_err(|_| "ruaccent2-small: cache lock")?;
        if let Some((root, key, model)) = cache.as_ref() {
            if root == &package.root && key == &tag {
                return Ok(Selected::Small(model.clone()));
            }
        }
        let model = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| package.load()))
            .map_err(|_| "ruaccent2-small: runtime panic")??;
        let model = Arc::new(model);
        *cache = Some((package.root, tag, model.clone()));
        return Ok(Selected::Small(model));
    }
    let generation = crate::jobs::current_components().as_ref().map(pinned_weights).transpose()?.flatten();
    let root = generation.as_ref().map_or(models_root, |(root, _)| root.as_path());
    let stresser = speech_text::ruaccent::shared(root, &crate::app::ort_session)?;
    if let Some((_, lease)) = generation {
        lease.confirm(lease.generation(), false).map_err(|e| format!("ruaccent: {e:#}"))?;
    }
    Ok(Selected::Legacy(stresser))
}

pub(crate) fn pinned_weights(snapshot: &crate::app::component_sessions::JobSnapshot)
    -> Result<Option<(std::path::PathBuf, Arc<crate::app::component_sessions::Lease>)>, String>
{
    use super::models::pinned_tts_generation;
    let big = pinned_tts_generation(snapshot, "ruaccent-omograph-big",
        "ruaccent/nn/nn_omograph/big_poetry/model.onnx")?;
    let (generation, expected) = match big {
        Some(weights) => (Some(weights), "big_poetry"),
        None => (pinned_tts_generation(snapshot, COMPONENT, "ruaccent/dictionary/accents.json.gz")?, "tiny2"),
    };
    if let Some((root, lease)) = &generation {
        for member in ["dictionary/accents.json.gz", "nn/nn_accent/model.onnx",
            &format!("nn/nn_omograph/{expected}/model.onnx"),
            &format!("nn/nn_omograph/{expected}/tokenizer.json")] {
            lease.lookup(&format!("models/{DIR}/{member}")).map_err(|e| format!("ruaccent: {e:#}"))?;
        }
        if omograph_model(root) != expected {
            return Err(format!("ruaccent: selected generation requires {expected}"));
        }
    }
    Ok(generation)
}

#[cfg(test)]
mod ru2_host {
    use super::*;
    use crate::app::{component_sessions::{Action, Request}, Downloads};
    use crate::components::packages::Snapshot;
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use std::fs;

    #[test]
    fn settings_are_opt_in_and_reject_invalid_choices() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path();
        assert_eq!(selection(models).unwrap(), None);
        for (key, value) in [("ruaccent_version", "v2"), ("ruaccent_dictionary", "1")] {
            assert!(models::is_selection_key(key));
            assert!(models::is_selection_value(key, value));
            assert!(!models::is_selection_value(key, "invalid"));
            models::set_selection(models, key, value).unwrap();
        }
        assert_eq!(selection(models).unwrap(), Some(true));
        models::set_selection(models, "ruaccent_version", "invalid").unwrap();
        assert!(shared(models).err().unwrap().contains("ruaccent_version"));
    }

    #[test]
    fn selected_generations_bind_dictionary_and_reject_broken_package() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let models = root.join("models");
        let mut doc: Value = serde_json::from_str(include_str!("../../../../distribution/components-src/tts.json")).unwrap();
        doc.as_object_mut().unwrap().remove("bindings");
        doc.as_object_mut().unwrap().remove("extensions");
        doc.as_object_mut().unwrap().remove("proofs");
        for file in doc["files"].as_array_mut().unwrap() {
            let name = file["path"].as_str().unwrap().to_owned();
            if !name.starts_with("ruaccent2/") { continue; }
            let path = models.join(&name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, name.as_bytes()).unwrap();
            file["bytes"] = json!(name.len());
            file["sha256"] = json!(Sha256::digest(name.as_bytes()).iter()
                .map(|byte| format!("{byte:02x}")).collect::<String>());
        }
        let snapshot = Snapshot::fixture(serde_json::from_value(doc.clone()).unwrap());
        let sessions = crate::model_storage::sessions(root);
        sessions.set_fixture(snapshot.clone());
        let downloads = Downloads::open(root);
        let install = |variant: &str| {
            let id = format!("ruaccent2-{variant}");
            let unit = doc["units"].as_array().unwrap().iter().find(|unit| unit["unit_id"] == id).unwrap();
            let plan = sessions.prepare(Request {
                unit_id: id, release_id: unit["releases"][0]["release_id"].as_str().unwrap().into(),
                variant: variant.into(), digest: snapshot.digest(), action: Action::Update, offline: true,
            }).unwrap();
            assert!(plan.execute(&downloads).unwrap().is_none());
            plan.generation().to_owned()
        };
        let legacy = model_tag(&models);
        models::set_selection(&models, "ruaccent_version", "v2").unwrap();
        let small = install("small");
        let plain = model_tag(&models);
        assert_eq!(plain, format!("ruaccent2-small:{small}:off"));
        models::set_selection(&models, "ruaccent_dictionary", "1").unwrap();
        assert_eq!(shared(&models).err().unwrap(), "install ruaccent2-dictionary");
        let dictionary = install("dictionary");
        assert_eq!(model_tag(&models), format!("ruaccent2-small:{small}:{dictionary}"));
        assert!(shared(&models).err().unwrap().contains("stress_patch.json.gz"));
        models::set_selection(&models, "ruaccent_dictionary", "0").unwrap();
        assert_eq!(model_tag(&models), plain);
        assert!(shared(&models).err().unwrap().contains("stress_patch.json.gz"));
        models::set_selection(&models, "ruaccent_version", "v1").unwrap();
        assert_eq!(model_tag(&models), legacy);
    }
}
