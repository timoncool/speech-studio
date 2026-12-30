use super::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use speech_setup::voxcpm_runner::{ABI, MODEL_ID, MODEL_REVISION, REV, RUNNER};
use std::fs;

fn digest(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn catalogue() -> Value {
    let mut files = Vec::new();
    let mut releases = Vec::new();
    for (order, version, tag) in [(1, "0.14.0", "original"), (2, "0.14.0-r1", "current")] {
        let sha = digest(tag.as_bytes());
        let key = format!("voxcpm-{sha}");
        let folder = format!("{RUNNER}/{sha}");
        let contents: Vec<_> = [("program","voxcpm_clone.exe"), ("program","voxcpm_finetune.exe"),
            ("notice","NOTICE.txt"), ("license","THIRD-PARTY-LICENSES.txt"), ("license","voxr-license.txt")]
            .into_iter().map(|(role, name)| {
                let bytes = format!("{tag}-{name}");
                json!({"role":role,"path":name,"bytes":bytes.len(),"sha256":digest(bytes.as_bytes())})
            }).collect();
        files.push(json!({"file_id":key,"role":"bundle","root":"tools","extract":"flat",
            "path":format!("{folder}/{RUNNER}-0.14.0-{REV}-{ABI}.zip"),
            "url":format!("https://example.net/{tag}.zip"),"sha256":sha,"bytes":200,
            "marker":format!("{folder}/voxcpm_finetune.exe"),"contents":contents}));
        releases.push(json!({"release_id":tag,"order":order,"version":version,
            "protocol":"voxr-voxcpm2","abi":ABI,"builds":[{"os":"windows","arch":"x86_64","backend":"cuda13",
                "variant":"cuda13-sm89","roles":[{"role":"bundle","file_id":key}],
                "requirements":{"min_driver":[580],"training":{"base_revision":MODEL_REVISION,
                    "quant":"q8_0","resume_schema":1,"outputs":["lora-ab-qv-v1"]}}}]}));
    }
    json!({"format":1,"files":files,"units":[{"unit_id":RUNNER,"family":"tools","kind":"trainer",
        "label":{"en":"voxr","ru":"voxr","zh":"voxr","es":"voxr","pt":"voxr","fr":"voxr"},"releases":releases}]})
}

fn fixture(doc: &Value) -> Option<Snapshot> {
    speech_setup::package_catalogue::parse(&serde_json::to_vec(doc).unwrap()).ok().map(Snapshot::fixture)
}

fn plan(sessions: &Arc<Sessions>, release: &str, action: Action) -> Result<Plan> {
    sessions.prepare(Request { unit_id: RUNNER.into(), release_id: release.into(), variant: "cuda13-sm89".into(),
        digest: sessions.catalogue().digest(), offline:true, action })
}

fn stage(input: &Path, plan: &Plan) {
    for file in &plan.receipt.files {
        let path = input.join(&file.path);
        let leaf = path.file_name().unwrap().to_str().unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("{}-{leaf}", plan.receipt.release)).unwrap();
    }
}

#[test]
fn only_the_qualified_pair_can_repeat_archive_roles() {
    let valid = catalogue();
    assert!(fixture(&valid).is_some());
    for mutate in [
        (|f: &mut Value| f["contents"][0]["path"] = json!("other.exe")) as fn(&mut Value),
        |f| f["contents"][1]["sha256"] = f["contents"][0]["sha256"].clone(),
        |f| { f["contents"].as_array_mut().unwrap().pop(); },
        |f| f["contents"][3]["role"] = json!("program"),
        |f| f["contents"][4]["path"] = json!("nvcuda.dll"),
        |f| f["marker"] = json!(f["marker"].as_str().unwrap().replace("finetune","clone")),
        |f| f["path"] = json!(f["path"].as_str().unwrap().replace(REV, "not-the-runner")),
    ] {
        let mut doc = valid.clone();
        mutate(&mut doc["files"][0]);
        assert!(fixture(&doc).is_none(), "unqualified duplicate roles accepted");
    }
}

#[test]
fn training_abi_revision_and_driver_fail_closed() {
    for mutate in [
        (|r: &mut Value| r["abi"] = json!("windows-x64-msvc-cuda13-sm90")) as fn(&mut Value),
        |r| r["version"] = json!("0.14.0-r0"),
        |r| r["builds"][0]["requirements"]["min_driver"] = json!([99999]),
        |r| r["builds"][0]["requirements"]["training"]["base_revision"] = json!("other"),
        |r| r["builds"][0]["requirements"]["training"]["outputs"] = json!(["unknown"]),
        |r| { r["builds"][0]["requirements"].as_object_mut().unwrap().remove("min_driver"); },
    ] {
        let mut doc = catalogue();
        for release in doc["units"][0]["releases"].as_array_mut().unwrap() { mutate(release); }
        if let Some(snapshot) = fixture(&doc) { assert!(!snapshot.offers_voxr()); }
    }
}

#[tokio::test]
async fn trainer_activation_native_binding_lease_rollback_damage_and_repair() {
    let root = tempfile::tempdir().unwrap();
    let input = tempfile::tempdir().unwrap();
    let mut state = crate::AppState::new(root.path());
    let sessions = state.sessions.clone();
    sessions.set_fixture(fixture(&catalogue()).unwrap());
    let driver = speech_sys::hw::gpu_report().driver_version.as_deref()
        .and_then(|s| s.split('.').next()?.parse::<u32>().ok());
    if driver.is_none_or(|v| v < 580) {
        assert!(!sessions.catalogue().offers_voxr());
        assert!(plan(&sessions, "original", Action::Update).is_err());
        return;
    }
    assert!(sessions.catalogue().offers_voxr(), "compatible host: {driver:?}");
    let active = || sessions.pin().unwrap().training_asset(RUNNER);
    let bind = crate::voices::voxcpm_profile::applied::bind;
    bind(&mut state).unwrap();
    assert!(state.voxcpm.is_none());
    let first = plan(&sessions, "original", Action::Update).unwrap();
    stage(input.path(), &first);
    first.import_from_dir(input.path()).unwrap();
    assert!(first.status().unwrap().restart_required);
    sessions.drain(false).unwrap();
    assert!(active().unwrap().is_none());
    sessions.drain(true).unwrap();
    let (_, generation) = active().unwrap().unwrap();
    bind(&mut state).unwrap();
    let (model, release) = state.voxcpm.as_ref().unwrap().installed();
    assert_eq!(model, MODEL_ID);
    assert_eq!(release.revision, REV);
    let held = crate::voices::voxcpm_profile::applied::hold(root.path(), &state.models_root, release).unwrap();
    assert!(!first.status().unwrap().in_use.is_empty());
    assert!(plan(&sessions,"original",Action::Repair).unwrap().import_from_dir(input.path()).is_err());
    drop(held);
    let next = plan(&sessions, "current", Action::Update).unwrap();
    stage(input.path(), &next);
    next.import_from_dir(input.path()).unwrap();
    sessions.drain(true).unwrap();
    assert_ne!(active().unwrap().unwrap().1, generation);
    assert!(crate::voices::voxcpm_profile::applied::hold(root.path(), &state.models_root, release).is_err());
    plan(&sessions, "original", Action::Rollback).unwrap().execute(&state.downloads).unwrap();
    sessions.drain(true).unwrap();
    assert_eq!(active().unwrap().unwrap().1, generation);
    let file = first.receipt.files.iter().find(|f| f.path.ends_with("voxcpm_clone.exe")).unwrap();
    let clone = root.path().join(generation).join(&file.path);
    fs::write(&clone, vec![0u8;file.bytes as usize]).unwrap();
    assert!(active().is_err());
    assert!(first.status().unwrap().damaged);
    plan(&sessions, "original", Action::Repair).unwrap().import_from_dir(input.path()).unwrap();
    assert!(first.status().unwrap().verified);
    assert!(active().unwrap().is_some());
}
