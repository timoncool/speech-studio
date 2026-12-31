use super::*;
use crate::voices::{voxcpm_process as process, voxcpm_train as train};
use serde_json::json;
use std::{cell::RefCell, ffi::OsString, fs};

#[test]
fn old_params_and_strict_modes() {
    let old: tts_host::Params = serde_json::from_str("{}").unwrap();
    assert!(serde_json::to_value(&old).unwrap().get("voxcpm_adapter").is_none());
    let parse = |value| serde_json::from_value::<tts_host::Params>(json!({"voxcpm_adapter": value}))
        .map_err(|error| error.to_string()).and_then(|params| params.checked().map(|_| params));
    for bad in [
        json!(null), json!({"mode":"other"}), json!({"mode":"use","adapter_id":""}),
        json!({"mode":"off","scale":1}), json!({"mode":"inherit","adapter_id":"a"}),
        json!({"mode":"use","adapter_id":"../a"}), json!({"mode":"use","adapter_id":"C:\\a"}),
        json!({"mode":"use","adapter_id":"a","scale":0}), json!({"mode":"use","adapter_id":"a","scale":2}),
        json!({"mode":"use","adapter_id":"a","scale":null}), json!({"mode":"use","adapter_id":"a","path":"a"}),
    ] {
        assert!(parse(bad.clone()).is_err(), "{bad}");
    }
    assert_eq!(parse(json!({"mode":"inherit"})).unwrap(), old);
    let selected = parse(json!({"mode":"use","adapter_id":"version-1","scale":1})).unwrap();
    assert_eq!(selected.voxcpm_adapter.id(), Some("version-1"));
    assert_eq!(serde_json::from_value::<tts_host::Params>(serde_json::to_value(&selected).unwrap()).unwrap(), selected);
}

#[derive(Clone)]
pub(crate) struct Runner {
    pub(crate) model: PathBuf,
    pub(crate) calls: Arc<Mutex<Vec<Vec<OsString>>>>,
    pub(crate) loaded: Arc<Mutex<Option<u32>>>,
    pub(crate) after_output: Arc<Mutex<Option<Box<dyn FnOnce() -> Result<(), process::Error> + Send>>>>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Runner>> = const { RefCell::new(None) };
}

impl Runner {
    pub(crate) fn current(repo: &Path) -> Option<Self> {
        ACTIVE.with_borrow(|active| active.as_ref().filter(|driver| driver.model.parent() == Some(repo)).cloned())
    }

    pub(crate) fn check(&self, device: &str) -> Result<(), String> {
        if device != "cpu" || fs::read(&self.model).map_err(|_| "model_missing")? != b"fixture" {
            return Err("snapshot_changed".into());
        }
        Ok(())
    }

    pub(crate) fn run(&self, plan: train::Plan, op: train::Operation<'_>,
        capture: impl FnOnce(process::Artifact, &mut fs::File) -> Result<(), process::Error>,
    ) -> Result<(), process::Error> {
        let train::Operation::Clone { out, reference: Some(reference), adapter: Some(adapter), .. } = op else {
            panic!("expected a reference and verified weights")
        };
        assert!(reference.is_file() && adapter.path.is_file());
        self.calls.lock().unwrap().push(plan.args.clone());
        fs::create_dir(out.parent().unwrap()).unwrap();
        fs::write(out, crate::audio::wavio::encode_wav(&[0.2; 9600], 48000, 1)).unwrap();
        if let Some(change) = self.after_output.lock().unwrap().take() { change()?; }
        let lines: Vec<_> = (*self.loaded.lock().unwrap()).into_iter().map(|count| (train::Stream::Stderr, format!(
            "LoRA: targets=[\"q_proj\", \"v_proj\"] rank=1 alpha=2 -> 120 projection(s) adapted, {count} tensor(s) loaded"
        ))).collect();
        process::simulated_exit(&plan, op, &lines, |_| Ok(()))?;
        capture(process::Artifact::Wav, &mut fs::File::open(out).unwrap())
    }
}

pub(crate) async fn setup() -> (tempfile::TempDir, AppState, Runner, Choice) {
    let (root, service, request) = crate::voices::voxcpm_runs::tests::setup(false);
    let mut state = AppState::new(root.path());
    service.attach_fixture(&mut state, false);
    let runs = Arc::get_mut(state.voxcpm.as_mut().unwrap()).unwrap();
    runs.release.can_compare = true;
    runs.release.programs[1].name = "voxcpm_clone.exe";
    let runs = state.voxcpm.as_ref().unwrap();
    let run = runs.create(request).await.unwrap();
    assert_eq!(state.jobs.wait(&run.job_id, 15).await.unwrap()["status"], "done");
    let saved = runs.read(&run.run_id).unwrap();
    let driver = Runner { model: root.path().join("model.gguf"), calls: Default::default(),
        loaded: Arc::new(Mutex::new(Some(240))), after_output: Default::default() };
    fs::write(&driver.model, b"fixture").unwrap();
    ACTIVE.set(Some(driver.clone()));
    register(&state);
    (root, state, driver, Choice::Use { adapter_id: saved.adapter_ids[0].clone(), scale: None })
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
#[cfg(windows)]
async fn replacement_with_same_length_and_time_invalidates_version() {
    let (root, state, _, choice) = setup().await;
    let id = choice.id().unwrap();
    let route = Route::capture(root.path(), &state.models_root, id).unwrap();
    let runs = state.voxcpm.as_ref().unwrap();
    let path = {
        let snapshot = runs.library.open(id, &runs.profile).unwrap();
        snapshot.verified(1.).unwrap().path.to_owned()
    };
    let modified = path.metadata().unwrap().modified().unwrap();
    let mut bytes = fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&path, bytes).unwrap();
    fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
    assert!(route.verify().is_err());
    assert!(route.pin().is_err());
}

#[tokio::test]
async fn fresh_wav_requires_full_load() {
    let (root, state, driver, choice) = setup().await;
    let route = Route::capture(root.path(), &state.models_root, choice.id().unwrap()).unwrap();
    let reference = root.path().join("project.wav");
    fs::write(&reference, crate::audio::wavio::encode_wav(&[0.1; 16000], 16000, 1)).unwrap();
    let params = tts_host::Params::default();
    let req = tts_host::Request {
        pace: 1., text: "Test", lang: "en", ref_wav: Some(&reference), ref_text: None,
        preset: None, instruct: None, params: &params, recommended: &params, fresh_seed: 37, live: None,
    };
    for count in [Some(239), None] {
        *driver.loaded.lock().unwrap() = count;
        assert_eq!(route.synth(&req).err().as_deref(), Some("adapter_load_failed"));
    }
    *driver.loaded.lock().unwrap() = Some(240);
    let result = route.synth(&req).unwrap();
    assert_eq!((result.sr, result.samples.len(), result.seed), (48000, 9600, 37));
    let calls = driver.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    for (flag, value) in [("--ref", reference.as_os_str()), ("--gguf", driver.model.as_os_str()),
        ("--lora-rank", "1".as_ref()), ("--lora-alpha", "2".as_ref()), ("--lora-targets", "q_proj,v_proj".as_ref())] {
        assert!(calls[2].windows(2).any(|pair| pair[0] == flag && pair[1] == value));
    }
}
