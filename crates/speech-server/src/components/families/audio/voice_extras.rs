use super::*;
use speech_setup::{package_catalogue as pkg, FileSpec, FISH_AUDIO_FILE, VOXCPM2_FILE};

const MODELS: &[(&str, &FileSpec)] = &[
    ("fish-audio", &FISH_AUDIO_FILE),
    ("voxcpm2", &VOXCPM2_FILE),
];

// A catalogue can authorize a new delivery, not restore the withdrawn revision
// or change what the Q8_0 reader will open. Check the unexpanded declaration:
// optional needs are otherwise discarded by the generic resolver.
fn approved(doc: &pkg::Catalogue, id: &str, pin: &FileSpec) -> bool {
    let Some(unit) = doc.units().iter().find(|u| u.unit_id == id) else { return false };
    let withdrawn = pin.url.split_once("/resolve/").and_then(|(_, s)| s.split_once('/'))
        .expect("pinned revision").0;
    let path = pin.dest_rel.strip_prefix("models/").expect("model root");
    let mut active = unit.releases.iter().filter(|r| !r.withdrawn).peekable();
    unit.kind == Kind::Model && unit.family == "audio" && active.peek().is_some() && active.all(|r| {
        let [b] = r.builds.as_slice() else { return false };
        let [role] = b.roles.as_slice() else { return false };
        r.release_id != withdrawn && r.order > 1 && r.protocol == id && r.abi == "gguf"
            && b.variant == "q8_0" && b.os == "any" && b.arch == "any" && b.backend == "any"
            && b.needs.is_empty() && role.role == "weights"
            && doc.files().iter().any(|f| f.file_id == role.file_id && f.role == "weights"
                && f.root == Root::Models && f.path == path && f.marker.as_deref() == Some(path)
                && f.extract == Extract::None && f.contents.is_empty() && f.mirrors.is_empty()
                && f.bytes == pin.size && f.sha256 == pin.sha256 && f.url == pin.url)
    })
}

impl Registry {
    pub(in crate::components) fn register_voice_extras(&mut self, doc: &pkg::Catalogue, build: Build) {
        if super::release_acpp::descriptor(&self.host, build).is_none() { return; }
        #[cfg(test)]
        tests::register_fixtures(self, build);
        for &(unit, pin) in MODELS {
            if unit == "fish-audio" && !matches!(build, Build::Cuda12 | Build::Cuda13) { continue; }
            if !approved(doc, unit, pin) { continue; }
            self.register(Some(unit), Kind::Model, "audio", unit, "gguf", "q8_0",
                file("weights", Root::Models, pin.dest_rel.strip_prefix("models/").expect("model root"),
                    Extract::None, &[]));
        }
    }

    pub(in crate::components) fn check_voice_slots(plan: &pkg::Plan<'_>) -> anyhow::Result<()> {
        for entry in &plan.units {
            // The wildcard provider adapter may never take a reserved model slot,
            // even when no model adapter was eligible on this host.
            if MODELS.iter().any(|&(id, _)| entry.unit_id == id || entry.protocol == id) {
                anyhow::ensure!(entry.unit_id == entry.protocol && entry.kind == Kind::Model
                    && entry.family == "audio" && entry.abi == "gguf", "unsupported_voice");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::component_sessions::{Action, Request};
    use crate::components::packages::Snapshot;
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use std::{env::consts::{ARCH, OS}, fs};

    thread_local! {
        pub(super) static OFFLINE_IMPORT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static LOCAL_SERVER: std::cell::Cell<Option<(&'static str, Build)>> = const { std::cell::Cell::new(None) };
    }

    // Keep the miniature legacy dependency/rollback fixtures on their own
    // variant. They cannot authorize a real q8_0 release.
    pub(super) fn register_fixtures(registry: &mut Registry, build: Build) {
        for &(unit, pin) in MODELS {
            let local = LOCAL_SERVER.get() == Some((unit, build))
                && (unit != "fish-audio" || matches!(build, Build::Cuda12 | Build::Cuda13));
            if local || (OFFLINE_IMPORT.get() && build == Build::Cpu) {
                registry.register(Some(unit), Kind::Model, "audio", unit, "gguf", "cpu",
                    file("weights", Root::Models, pin.dest_rel.strip_prefix("models/").unwrap(), Extract::None, &[]));
            }
        }
    }

    fn source() -> Value {
        serde_json::from_str(include_str!(
            "../../../../../../distribution/components-src/audio.json"
        )).unwrap()
    }

    fn document() -> Value {
        let mut doc = source();
        for field in ["proofs", "bindings", "extensions"] {
            doc.as_object_mut().unwrap().remove(field).unwrap();
        }
        doc["units"].as_array_mut().unwrap().retain(|u| MODELS.iter().any(|&(id, _)| u["unit_id"] == id));
        for unit in doc["units"].as_array_mut().unwrap() {
            unit["releases"].as_array_mut().unwrap().retain(|r| r["withdrawn"] == true);
        }
        doc["files"] = json!([]);
        doc
    }

    fn snapshot(doc: &Value) -> Snapshot {
        Snapshot::fixture(serde_json::from_value(doc.clone()).unwrap())
    }

    #[test]
    fn pins_are_unique_optional_and_not_permission_to_install() {
        let src = source();
        let doc = document();
        assert_eq!(doc["units"].as_array().unwrap().len(), 2);
        for &(id, pin) in MODELS {
            assert!(speech_setup::component_selection(id).is_empty());
            let unit = doc["units"].as_array().unwrap().iter().find(|u| u["unit_id"] == id).unwrap();
            let release = &unit["releases"][0];
            let revision = pin.url.split("/resolve/").nth(1).unwrap().split('/').next().unwrap();
            assert_eq!(release["release_id"], revision);
            assert_eq!(release["withdrawn"], true);
            let reason: Value = serde_json::from_str(release["reason"].as_str().unwrap()).unwrap();
            assert_eq!(reason["code"], "missing_release");
            assert_eq!(reason["rights"], "rights_unconfirmed");
            for lang in ["en", "ru", "zh", "es", "pt", "fr"] {
                assert!(!reason[lang].as_str().unwrap().is_empty());
                assert!(!unit["label"][lang].as_str().unwrap().is_empty());
            }
            assert_eq!(release["builds"], json!([]));
            assert_eq!(reason["role"], "weights");
            assert_eq!(reason["variant"], "q8_0");
            assert_eq!(reason["dest_rel"], pin.dest_rel);
            assert_eq!(reason["bytes"], pin.size);
            assert_eq!(reason["sha256"], pin.sha256);
            assert_eq!(pin.extract, speech_setup::Extract::None);
            assert!(!src["bindings"].as_array().unwrap().iter().any(|b| b["id"] == id));
        }
        for value in [doc, local_document()] {
            for backend in [Build::Cpu, Build::Cuda12, Build::Cuda13, Build::Vulkan, Build::Metal] {
                for &(id, _) in MODELS {
                    assert!(snapshot(&value).resolve(backend, &[id.into()], &Default::default(), Default::default()).is_err());
                }
            }
        }
    }

    fn releases(id: &str, pin: &FileSpec) -> Value {
        let mut doc = document();
        doc["units"].as_array_mut().unwrap().retain(|u| u["unit_id"] == id);
        let path = pin.dest_rel.strip_prefix("models/").unwrap();
        doc["files"] = json!([{
            "file_id":"delivery","role":"weights","root":"models","path":path,"marker":path,
            "url":pin.url,"extract":"none","bytes":pin.size,"sha256":pin.sha256
        }]);
        for order in [2, 3] {
            let version = format!("delivery-{order}");
            doc["units"][0]["releases"].as_array_mut().unwrap().push(json!({
                "release_id":version,"version":version,"order":order,"protocol":id,"abi":"gguf",
                "builds":[{"os":"any","arch":"any","backend":"any","variant":"q8_0","needs":[],
                    "roles":[{"role":"weights","file_id":"delivery"}]}]
            }));
        }
        doc
    }

    #[test]
    fn only_a_new_pinned_model_revision_can_be_selected_without_a_server() {
        for &(id, pin) in MODELS {
            let doc = releases(id, pin);
            let snap = snapshot(&doc);
            for build in [Build::Cpu, Build::Cuda12, Build::Cuda13, Build::Vulkan, Build::Metal] {
                let resolve = |revision: &str| snap.resolve(build, &[id.into()],
                    &std::collections::BTreeMap::from([(id.into(), revision.to_owned())]), Default::default());
                assert!(resolve(doc["units"][0]["releases"][0]["release_id"].as_str().unwrap()).is_err());
                let supported = build.server().is_some()
                    && std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_none()
                    && (id != "fish-audio" || matches!(build, Build::Cuda12 | Build::Cuda13));
                for version in ["delivery-2", "delivery-3"] {
                    let plan = resolve(version);
                    if !supported { assert!(plan.is_err()); continue; }
                    let plan = plan.unwrap();
                    assert_eq!(plan.choices().len(), 1);
                    assert_eq!(plan.choices()[0].unit_id, id);
                    assert_eq!(plan.choices()[0].variant, "q8_0");
                    assert_eq!(plan.files().len(), 1);
                    assert_eq!(plan.files()[0].sha256, pin.sha256);
                    assert_eq!(plan.bytes(), pin.size);
                }
            }
            let parsed = |value: Value| serde_json::from_value::<pkg::Catalogue>(value)
                .is_ok_and(|catalogue| approved(&catalogue, id, pin));
            assert!(parsed(doc.clone()));
            let mut revoked = doc.clone();
            let old = revoked["units"][0]["releases"].as_array_mut().unwrap().remove(0);
            revoked["units"][0]["releases"][0]["release_id"] = old["release_id"].clone();
            assert!(!parsed(revoked));
            for (pointer, value) in [
                ("/units/0/releases/1/protocol", json!("audio8")),
                ("/units/0/releases/1/abi", json!("v1")),
                ("/units/0/releases/1/builds/0/variant", json!("bundle-cuda13")),
                ("/units/0/releases/1/builds/0/roles/0/role", json!("server")),
                ("/units/0/releases/1/builds/0/needs", json!([{
                    "unit_id":"hidden","release_id":"older","abi":"v1","optional":true
                }])),
                ("/files/0/path", json!("other/model.gguf")),
                ("/files/0/marker", Value::Null),
                ("/files/0/role", json!("program")),
                ("/files/0/sha256", json!(digest(b"not the reviewed file"))),
                ("/files/0/bytes", json!(pin.size - 1)),
                ("/files/0/url", json!("https://example.org/other.gguf")),
            ] {
                let mut bad = doc.clone();
                *bad.pointer_mut(pointer).unwrap() = value;
                assert!(!parsed(bad), "accepted {id}: {pointer}");
            }
        }
    }

    #[test]
    fn model_only_receipt_does_not_select_or_install_a_server() {
        if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some()
            || Build::for_this_mac().unwrap_or(Build::Cpu).server().is_none() { return; }
        let root = tempfile::tempdir().unwrap();
        let sessions = crate::model_storage::sessions(root.path());
        sessions.set_fixture(snapshot(&releases("voxcpm2", &VOXCPM2_FILE)));
        let plan = sessions.prepare(Request {
            unit_id: "voxcpm2".into(), release_id: "delivery-2".into(), variant: "q8_0".into(),
            digest: sessions.catalogue().digest(), action: Action::Install, offline: true,
        }).unwrap();
        assert_eq!(plan.selection().files().len(), 1);
        assert_eq!(plan.selection().bytes(), VOXCPM2_FILE.size);
        let job = sessions.pin().unwrap();
        assert!(!job.has_voice_server(Build::Cpu));
        assert!(job.acquire("voxcpm2").is_err());
        assert!(!crate::engines::voxcpm::available(root.path(), &root.path().join("models")));
    }

    fn digest(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn local_document() -> Value {
        let mut doc = document();
        for &(id, pin) in MODELS {
            let data = format!("{id}-weights");
            let path = pin.dest_rel.strip_prefix("models/").unwrap();
            doc["files"].as_array_mut().unwrap().push(json!({
                "file_id":data,"role":"weights","root":"models","path":path,"marker":path,
                "url":pin.url,"extract":"none","bytes":data.len(),"sha256":digest(data.as_bytes())
            }));
            let unit = doc["units"].as_array_mut().unwrap().iter_mut().find(|u| u["unit_id"] == id).unwrap();
            let release = &mut unit["releases"][0];
            release["builds"] = json!([{
                "os":"any","arch":"any","backend":"any","variant":"q8_0",
                "roles":[{"role":"weights","file_id":data}]
            }]);
            release["withdrawn"] = json!(false);
            release["reason"] = Value::Null;
            release["release_id"] = json!("local");
            release["version"] = json!("local");
        }
        doc
    }

    fn with_server(build: Build, backend: &str) -> Value {
        let mut doc = local_document();
        let asset = build.server().unwrap();
        for unit in doc["units"].as_array_mut().unwrap() {
            unit["releases"][0]["builds"][0]["variant"] = json!("cpu");
        }
        let engine = format!("audiocpp-{backend}");
        let program = if cfg!(windows) { "audiocpp_server.exe" } else { "audiocpp_server" };
        let archive = if cfg!(windows) { "_server.zip" } else { "_server.tar.gz" };
        for unit in doc["units"].as_array_mut().unwrap() {
            unit["releases"][0]["builds"][0]["needs"] = json!([
                {"unit_id":engine,"release_id":"local","abi":"v1"}
            ]);
        }
        doc["files"].as_array_mut().unwrap().push(json!({
            "file_id":"server","role":"server","root":"tools","path":format!("{}/{archive}", build.folder()),
            "url":asset.url,"bytes":asset.size,"sha256":asset.sha256,"extract":"flat",
            "marker":format!("{}/{program}", build.folder()),
            "contents":[{"path":program,"role":"program","bytes":5,"sha256":digest(b"local")}]
        }));
        doc["units"].as_array_mut().unwrap().push(json!({
            "unit_id":engine,"kind":"engine","family":"audio","label":source()["units"][0]["label"],
            "releases":[{"release_id":"local","version":"local","order":1,"protocol":"audiocpp","abi":"v1",
                "builds":[{"os":OS,"arch":ARCH,"backend":backend,"variant":"server",
                    "roles":[{"role":"server","file_id":"server"}]}]}]
        }));
        doc
    }

    #[test]
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    fn server_dependency_device_and_layout_are_exact() {
        for (build, backend) in [(Build::Cuda13, "cuda13"), (Build::Cpu, "cpu")] {
            let doc = with_server(build, backend);
            let resolve = |value: &Value, id: &str| snapshot(value).resolve(build, &[id.into()],
                &Default::default(), Default::default());
            for &(id, _) in MODELS {
                LOCAL_SERVER.set(Some((id, build)));
                let plan = resolve(&doc, id);
                if id == "fish-audio" && build == Build::Cpu {
                    assert!(plan.is_err());
                    continue;
                }
                let plan = plan.unwrap();
                assert_eq!(plan.choices().len(), 2);
                assert_eq!(plan.choices()[0].unit_id, format!("audiocpp-{backend}"));
                assert_eq!(plan.choices()[1].unit_id, id);
                let other = if id == "fish-audio" { "voxcpm2" } else { "fish-audio" };
                assert!(resolve(&doc, other).is_err());
                for field in ["release_id", "abi"] {
                    let mut bad = doc.clone();
                    let unit = bad["units"].as_array_mut().unwrap().iter_mut().find(|u| u["unit_id"] == id).unwrap();
                    unit["releases"][0]["builds"][0]["needs"][0][field] = json!("unconfirmed");
                    assert!(resolve(&bad, id).is_err());
                }
                for field in ["os", "arch", "backend"] {
                    let mut bad = doc.clone();
                    // Unknown operating systems are rejected by parse; an actual
                    // incompatible OS still reaches the resolver and must fail there.
                    if field == "os" {
                        bad["units"][2]["releases"][0]["builds"][0]["os"] = json!("other");
                        assert!(serde_json::from_value::<speech_setup::package_catalogue::Catalogue>(bad.clone()).is_err());
                        bad["units"][2]["releases"][0]["builds"][0]["os"] = json!("macos");
                    } else {
                        bad["units"][2]["releases"][0]["builds"][0][field] = json!("other");
                    }
                    assert!(resolve(&bad, id).is_err());
                }
                let mut bad = doc.clone();
                bad["units"][2]["releases"][0]["withdrawn"] = json!(true);
                assert!(resolve(&bad, id).is_err());
                let mut bad = doc.clone();
                let file = bad["files"].as_array_mut().unwrap().iter_mut()
                    .find(|f| f["file_id"] == format!("{id}-weights")).unwrap();
                file["path"] = json!("other/weights.gguf");
                file["marker"] = file["path"].clone();
                assert!(resolve(&bad, id).is_err());

                let mut swapped = doc.clone();
                let roles = &mut swapped["units"].as_array_mut().unwrap().iter_mut()
                    .find(|u| u["unit_id"] == id).unwrap()["releases"][0]["builds"][0]["roles"];
                roles[0]["file_id"] = json!(if id == "fish-audio" { "voxcpm2-weights" } else { "fish-audio-weights" });
                assert!(resolve(&swapped, id).is_err());
            }
            LOCAL_SERVER.set(None);
        }
    }

    #[test]
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    fn offline_receipts_survive_cancel_hold_switch_and_rollback() {
        let profile = tempfile::tempdir().unwrap();
        let import = tempfile::tempdir().unwrap();
        let sessions = crate::model_storage::sessions(profile.path());
        let downloads = crate::app::Downloads::open(profile.path());
        let mut doc = with_server(Build::Cpu, "cpu");
        let program = import.path().join("tools").join(doc["files"][2]["marker"].as_str().unwrap());
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(program, b"local").unwrap();
        OFFLINE_IMPORT.set(true);
        sessions.set_fixture(snapshot(&doc));
        let prepare = |id: &str, release: &str, action| sessions.prepare(Request {
            unit_id: id.into(), release_id: release.into(), variant: "cpu".into(),
            digest: sessions.catalogue().digest(), action, offline: true,
        }).unwrap();

        for &(id, pin) in MODELS {
            let path = import.path().join(pin.dest_rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let install = prepare(id, "local", Action::Install);
            assert_eq!(json!(install.status().unwrap())["verified"], false);
            let transfer = install.transfer().unwrap();
            let cancelled = speech_setup::fetch_plan(&transfer, &|| true, &|_| (), || Ok((None, ())),
                || panic!("published after cancellation"), |_| ()).unwrap_err();
            assert_eq!(cancelled.code, speech_setup::CANCELLED);
            assert_eq!(json!(install.status().unwrap())["verified"], false);
            let bytes = format!("{id}-weights");
            for invalid in [bytes[..3].to_owned(), bytes.to_uppercase()] {
                fs::write(&path, invalid).unwrap();
                assert!(install.import_from_dir(import.path()).is_err());
                assert_eq!(json!(install.status().unwrap())["verified"], false);
            }
            fs::write(&path, bytes).unwrap();
            install.import_from_dir(import.path()).unwrap();
            let installed = json!(install.status().unwrap());
            assert_eq!(installed["verified"], true);
            assert!(installed["selected"].is_null());
            assert_eq!(installed["in_use"], json!([]));
            assert!(sessions.pin().unwrap().acquire(id).is_err());
            prepare(id, "local", Action::Select).execute(&downloads).unwrap();
        }

        let (id, pin) = MODELS[1];
        let old = prepare(id, "local", Action::Update);
        let job = sessions.pin().unwrap();
        let lease = job.acquire(id).unwrap();
        let original = lease.lookup(pin.dest_rel).unwrap();
        assert_eq!(lease.generation(), old.generation());
        assert!(lease.lookup(FISH_AUDIO_FILE.dest_rel).is_err());
        for busy in [id, "audiocpp-cpu"] {
            let error = downloads.begin_mutation(Some(&[busy.into()])).err().unwrap();
            assert_eq!(error.code, "busy");
        }
        let fish_ids = ["fish-audio".to_owned()];
        let removal = downloads.begin_mutation(Some(&fish_ids)).unwrap();
        assert!(job.acquire("fish-audio").is_err());
        assert_eq!(lease.lookup(pin.dest_rel).unwrap(), original);
        drop(removal);

        let previous_digest = sessions.catalogue().digest();
        let releases = doc["units"][1]["releases"].as_array_mut().unwrap();
        let mut next = releases[0].clone();
        next["release_id"] = json!("next");
        next["version"] = json!("next");
        next["order"] = json!(2);
        releases.push(next);
        sessions.set_fixture(snapshot(&doc));
        assert_ne!(sessions.catalogue().digest(), previous_digest);
        let stale = sessions.prepare(Request {
            unit_id: id.into(), release_id: "next".into(), variant: "cpu".into(),
            digest: previous_digest, action: Action::Update, offline: true,
        });
        assert_eq!(stale.err().unwrap().to_string(), "digest_changed");
        let update = prepare(id, "next", Action::Update);
        assert_eq!(update.selection().choices().last().unwrap().release_id, "next");
        assert_eq!(update.local_bytes().unwrap(), update.selection().bytes());
        assert_eq!(json!(update.status().unwrap())["verified"], false);
        prepare(id, "local", Action::Hold).execute(&downloads).unwrap();
        let held = prepare(id, "next", Action::Update).import_from_dir(import.path()).unwrap_err();
        assert_eq!(held.to_string(), "held");
        assert_eq!(json!(old.status().unwrap())["held"], true);
        prepare(id, "local", Action::Unhold).execute(&downloads).unwrap();
        prepare(id, "next", Action::Update).import_from_dir(import.path()).unwrap();
        let pending = json!(update.status().unwrap());
        assert_eq!(pending["verified"], true);
        assert_eq!(pending["pending"], update.generation());
        assert_eq!(pending["in_use"], json!([old.generation()]));
        assert_eq!(job.acquire(id).unwrap().generation(), old.generation());
        assert_eq!(fs::read(&original).unwrap(), b"voxcpm2-weights");
        drop(lease);
        drop(job);

        let current = sessions.pin().unwrap().acquire(id).unwrap();
        assert_eq!(current.generation(), update.generation());
        assert_eq!(json!(update.status().unwrap())["previous"], old.generation());
        assert_ne!(current.lookup(pin.dest_rel).unwrap(), original);
        assert!(current.confirm(old.generation(), true).is_err());
        current.confirm(update.generation(), true).unwrap();
        drop(current);
        prepare(id, "local", Action::Rollback).execute(&downloads).unwrap();
        let resumed = sessions.pin().unwrap().acquire(id).unwrap();
        assert_eq!(resumed.lookup(pin.dest_rel).unwrap(), original);
        resumed.confirm(old.generation(), true).unwrap();
        let fish = sessions.pin().unwrap().acquire("fish-audio").unwrap();
        assert_eq!(fs::read(fish.lookup(FISH_AUDIO_FILE.dest_rel).unwrap()).unwrap(), b"fish-audio-weights");
        OFFLINE_IMPORT.set(false);
    }

    #[test]
    fn removing_one_setup_file_preserves_the_other() {
        let root = tempfile::tempdir().unwrap();
        for &(id, pin) in MODELS {
            let path = root.path().join(pin.dest_rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, id).unwrap();
        }
        let downloads = crate::app::Downloads::open(root.path());
        let ids = ["fish-audio".to_owned()];
        let _removal = downloads.begin_mutation(Some(&ids)).unwrap();
        let report = speech_setup::remove_files(root.path(), &ids, |_| Vec::new()).unwrap();
        assert!(report.errors.is_empty());
        assert_eq!(report.removed, ids);
        assert!(!root.path().join(FISH_AUDIO_FILE.dest_rel).try_exists().unwrap());
        assert_eq!(fs::read(root.path().join(VOXCPM2_FILE.dest_rel)).unwrap(), b"voxcpm2");
    }
}
