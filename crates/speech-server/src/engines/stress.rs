use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use crate::app::component_sessions::{Lease, Sessions};
use super::models;

pub use speech_text::ruaccent::*;
use v2_text::Tier;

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

fn snapshot_for(models_root: &Path) -> Result<crate::app::component_sessions::JobSnapshot, String> {
    let repo = models::LAUNCH.get().filter(|launch| launch.library == models_root)
        .map(|launch| launch.root.as_path()).or_else(|| models_root.parent())
        .ok_or("ruaccent2: invalid library")?;
    match crate::jobs::current_components() {
        Some(job) if job.belongs_to(repo, models_root) => Ok(job),
        Some(_) => Err("ruaccent2: generation_changed".into()),
        None => Sessions::pin_live(repo, models_root).map_err(|e| format!("ruaccent2: {e:#}")),
    }
}

// Setup installs verified files directly into the library; component updates can
// instead pin an immutable generation. Never mix files from two model tiers.
fn flat_version(root:&Path, ids:&[&str]) -> Option<String> {
    static FILES: std::sync::LazyLock<std::collections::HashMap<&'static str, Vec<(&'static str,u64)>>> =
        std::sync::LazyLock::new(|| crate::setup::manifest().iter().filter(|c| c.id.starts_with("ruaccent2-"))
            .map(|c|(c.id,c.files.iter().filter_map(|f|Some((f.dest_rel.strip_prefix("models/")?,f.size))).collect())).collect());
    let mut key=blake3::Hasher::new();
    for id in ids {
        let files=FILES.get(id)?;
        if files.is_empty(){return None;}
        for (path,size) in files {
            let meta=root.join(path).symlink_metadata().ok()?;
            if !meta.is_file() || meta.len()!=*size {return None;}
            key.update(path.as_bytes());
            key.update(&meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos().to_le_bytes());
        }
    }
    Some(format!("local-{}",key.finalize().to_hex()))
}

fn local_tier(root:&Path,tier:Tier)->Option<String>{
    let stress=if tier==Tier::Large {"ruaccent2-stress-big"} else {"ruaccent2-stress-small"};
    flat_version(root,&[&format!("ruaccent2-{}",tier.name()),stress,"ruaccent2-patch"])
}

pub(crate) fn selection(models_root: &Path) -> Result<Option<(Tier,bool)>, String> {
    let settings = models::try_load_selection(models_root).map_err(|e| format!("RUAccent: {e}"))?;
    let version = settings.get("ruaccent_version").map(|v| v.as_str().unwrap_or(""));
    let tier = match version {
        Some("v1") => return Ok(None),
        Some("v2") => Tier::Small, // persisted by earlier versions
        Some("medium") => Tier::Medium,
        Some("large") => Tier::Large,
        None => {
            if !models_root.is_dir() { return Ok(None); }
            let snapshot = snapshot_for(models_root)?;
            let Some(tier) = [Tier::Large, Tier::Medium, Tier::Small].into_iter()
                .find(|tier| snapshot.acquire(&format!("ruaccent2-{}", tier.name())).is_ok() || local_tier(models_root,*tier).is_some()) else { return Ok(None); };
            tier
        }
        _ => return Err("invalid ruaccent_version".into()),
    };
    let dict = match settings.get("ruaccent_dictionary").map(|v| v.as_str().unwrap_or("")) {
        None => version.is_none() && (flat_version(models_root,&["ruaccent2-dictionary"]).is_some() || snapshot_for(models_root)?.acquire("ruaccent2-dictionary").is_ok()),
        Some("0") => false,
        Some("1") => true,
        _ => return Err("invalid ruaccent_dictionary".into()),
    };
    Ok(Some((tier, dict)))
}

struct Package {
    root: PathBuf,
    tier: Tier,
    weights: Option<Arc<Lease>>,
    key: String,
    dictionary_file: Option<PathBuf>,
    dictionary: Option<Arc<Lease>>,
}

impl Package {
    fn selected(models_root: &Path, (tier, dictionary): (Tier,bool)) -> Result<Self, String> {
        let snapshot = snapshot_for(models_root)?;
        let unit = format!("ruaccent2-{}",tier.name());
        let member = format!("ruaccent2/homograph_{}/ctx_multi.onnx",tier.name());
        let (root, weights, generation) = match models::pinned_tts_generation(&snapshot, &unit, &member)? {
            Some((root,lease)) => (root,Some(lease.clone()),lease.generation().to_owned()),
            None => (models_root.to_owned(),None,local_tier(models_root,tier).ok_or_else(||format!("install {unit}"))?),
        };
        let relative = "ruaccent2/dictionary/accents.json.gz";
        let (dictionary, dictionary_file, dict_key) = if dictionary {
            match models::pinned_tts_generation(&snapshot, "ruaccent2-dictionary",relative)? {
                Some((dir,lease)) => (Some(lease.clone()),Some(dir.join(relative)),lease.generation().to_owned()),
                None => (None,Some(models_root.join(relative)),flat_version(models_root,&["ruaccent2-dictionary"])
                    .ok_or("install ruaccent2-dictionary")?),
            }
        } else { (None,None,"off".to_owned()) };
        let key=format!("{unit}:{generation}:{dict_key}");
        Ok(Self { root:root.join("ruaccent2"),tier,weights,dictionary,dictionary_file,key })
    }

    fn tag(&self) -> String { self.key.clone() }

    fn load(&self) -> Result<v2_text::Stresser, String> {
        let root = &self.root;
        let homograph = format!("homograph_{}", self.tier.name());
        let stress = self.tier.stress();
        for (dir, files) in [
            ("", &["stress_patch.json.gz"][..]),
            (stress, &["meta.json", "model.onnx"][..]),
            (homograph.as_str(), &["cands.json","ctx_multi.onnx","majority.json","meta.json",
                "morph_pick.json.gz","morphdict.json.gz","tokenizer/tokenizer.json",
                "tokenizer/tokenizer_config.json","var_table.npy","variants.json"][..]),
        ] {
            for file in files {
                let relative = if dir.is_empty() { file.to_string() } else { format!("{dir}/{file}") };
                let Some(weights)=&self.weights else { continue };
                let path = weights.lookup(&format!("models/ruaccent2/{relative}")).map_err(|e| e.to_string())?;
                if path != root.join(&relative) { return Err(format!("ruaccent2: invalid member {relative}")); }
            }
        }
        let dictionary_file = self.dictionary_file.clone();
        let options = v2_text::Options { tier:self.tier, use_dictionary: dictionary_file.is_some(), dictionary_file, ..Default::default() };
        crate::jobs::check_cancelled()?;
        let model = v2_text::Stresser::load(root, options, &crate::app::ort_session)?;
        for lease in self.weights.iter().chain(&self.dictionary) {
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
    V2(Arc<v2_text::Stresser>),
}

impl Selected {
    pub fn annotate(&self, text: &str) -> Result<Stressed, String> {
        match self {
            Self::Legacy(model) => model.annotate(text),
            Self::V2(model) => {
                crate::jobs::check_cancelled()?;
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| model.annotate(text)))
                    .map_err(|_| "ruaccent2: inference panic".to_string()).and_then(|result| result);
                if result.is_err() {
                    let mut cache = CACHE.lock().map_err(|_| "ruaccent2: cache lock")?;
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
        let mut cache = CACHE.lock().map_err(|_| "ruaccent2: cache lock")?;
        if let Some((root, key, model)) = cache.as_ref() {
            if root == &package.root && key == &tag {
                return Ok(Selected::V2(model.clone()));
            }
        }
        let model = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| package.load()))
            .map_err(|_| "ruaccent2: runtime panic")??;
        let model = Arc::new(model);
        *cache = Some((package.root, tag, model.clone()));
        return Ok(Selected::V2(model));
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
    fn settings_preserve_legacy_and_reject_invalid_choices() {
        let root = tempfile::tempdir().unwrap();
        let models = &root.path().join("models");
        assert_eq!(selection(models).unwrap(), None);
        for (key, value) in [("ruaccent_version", "v2"), ("ruaccent_dictionary", "1")] {
            assert!(models::is_selection_key(key));
            assert!(models::is_selection_value(key, value));
            assert!(!models::is_selection_value(key, "invalid"));
            models::set_selection(models, key, value).unwrap();
        }
        assert_eq!(selection(models).unwrap(), Some((Tier::Small,true)));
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
        let large = install("large");
        assert_eq!(model_tag(&models), format!("ruaccent2-large:{large}:off"));
        let medium = install("medium");
        models::set_selection(&models,"ruaccent_version","medium").unwrap();
        assert_eq!(model_tag(&models), format!("ruaccent2-medium:{medium}:off"));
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
