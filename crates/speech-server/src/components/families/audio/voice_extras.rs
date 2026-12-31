use super::*;
use speech_setup::{package_catalogue as pkg, FileSpec, FISH_AUDIO_FILE, VOXCPM2_FILE};

const MODELS: &[(&str, &FileSpec)] = &[
    ("fish-audio", &FISH_AUDIO_FILE),
    ("voxcpm2", &VOXCPM2_FILE),
];

const UPSTREAM: &str = "https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/";

fn revision(url: &str) -> Option<(&str, &str)> {
    let (sha, path) = url.strip_prefix(UPSTREAM)?.split_once('/')?;
    (sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .then_some((sha, path))
}

// Validate the original declaration: the generic resolver strips optional edges.
// Return only the concrete transport path for this release, never a wildcard.
fn approved<'a>(doc: &'a pkg::Catalogue, id: &str, pin: &FileSpec, r: &pkg::Release) -> Option<&'a str> {
    let (withdrawn, upstream_path) = revision(pin.url).expect("pinned revision");
    if r.withdrawn || r.release_id == withdrawn || r.order <= 1
        || r.version.eq_ignore_ascii_case(&withdrawn[..12]) || r.version.eq_ignore_ascii_case(withdrawn)
        || r.protocol != id || r.abi != "gguf" { return None; }
    let [b] = r.builds.as_slice() else { return None };
    let [role] = b.roles.as_slice() else { return None };
    if b.variant != "q8_0" || b.os != "any" || b.arch != "any" || b.backend != "any"
        || !b.needs.is_empty() || role.role != "weights" { return None; }
    let f = doc.files().iter().find(|f| f.file_id == role.file_id)?;
    if f.role != role.role || f.root != Root::Models || f.marker.as_deref() != Some(f.path.as_str())
        || f.extract != Extract::None || !f.contents.is_empty() || !f.mirrors.is_empty() { return None; }

    let path = pin.dest_rel.strip_prefix("models/")?;
    if f.url == pin.url {
        // A new signed delivery cannot change what the original URL denotes.
        if f.path != path || f.bytes != pin.size || f.sha256 != pin.sha256 { return None; }
    } else {
        let (commit, source) = revision(&f.url)?;
        if source != upstream_path || commit.bytes().all(|b| b == b'0')
            || f.path != format!("modules/{id}/{}/{path}", r.release_id)
            || f.bytes == 0 || f.sha256.len() != 64 || f.sha256.bytes().all(|b| b == b'0')
        { return None; }
    }
    Some(&f.path)
}

impl Registry {
    pub(in crate::components) fn register_voice_extras(&mut self, doc: &pkg::Catalogue, build: Build) {
        if super::release_acpp::descriptor(&self.host, build).is_none() { return; }
        #[cfg(test)]
        tests::register_fixtures(self, build);
        for &(id, pin) in MODELS {
            if id == "fish-audio" && !matches!(build, Build::Cuda12 | Build::Cuda13) { continue; }
            let Some(unit) = doc.units().iter().find(|u| u.unit_id == id
                && u.kind == Kind::Model && u.family == "audio") else { continue };
            let mut seen = std::collections::BTreeSet::new();
            for release in &unit.releases {
                let Some(path) = approved(doc, id, pin, release) else { continue };
                if seen.insert(path) {
                    self.register(Some(id), Kind::Model, "audio", id, "gguf", "q8_0",
                        file("weights", Root::Models, path, Extract::None, &[]));
                }
            }
        }
    }

    // A neighbouring release may share a permitted file layout. It must never
    // inherit approval merely because the same adapter accepted that layout.
    pub(in crate::components) fn check_voice_release(doc: &pkg::Catalogue, plan: &pkg::Plan<'_>) -> anyhow::Result<()> {
        for entry in &plan.units {
            let Some(&(id, pin)) = MODELS.iter().find(|&&(id, _)| id == entry.unit_id) else { continue };
            if entry.build.variant != "q8_0" { continue; }
            let release = doc.units().iter().find(|u| u.unit_id == id)
                .and_then(|u| u.releases.iter().find(|r| r.release_id == entry.release_id));
            anyhow::ensure!(release.and_then(|r| approved(doc, id, pin, r)).is_some(), "unapproved_voice");
        }
        Ok(())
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
    use super::super::tests::catalogue;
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
        let mut doc = catalogue();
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
        let published: pkg::Catalogue = serde_json::from_value(catalogue()).unwrap();
        let doc = document();
        assert_eq!(doc["units"].as_array().unwrap().len(), 2);
        for &(id, pin) in MODELS {
            assert!(speech_setup::component_selection(id).is_empty());
            let model = published.units().iter().find(|unit| unit.unit_id == id).unwrap();
            let active = model.releases.iter().filter(|release| !release.withdrawn).collect::<Vec<_>>();
            assert_eq!(active.len(), 1);
            assert_eq!(approved(&published, id, pin, active[0]), pin.dest_rel.strip_prefix("models/"));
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
                .is_ok_and(|catalogue| catalogue.units()[0].releases.iter().filter(|r| !r.withdrawn)
                    .all(|r| approved(&catalogue, id, pin, r).is_some()));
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

    fn versioned(doc: &mut Value, id: &str, pin: &FileSpec, index: usize, data: &[u8]) {
        let release = &mut doc["units"][0]["releases"][index];
        let name = release["release_id"].as_str().unwrap().to_owned();
        release["builds"][0]["roles"][0]["file_id"] = json!(name);
        let leaf = pin.dest_rel.strip_prefix("models/").unwrap();
        let path = format!("modules/{id}/{name}/{leaf}");
        let url = format!("{UPSTREAM}{index:040x}/{}", revision(pin.url).unwrap().1);
        doc["files"].as_array_mut().unwrap().push(json!({
            "file_id":name,"role":"weights","root":"models","path":path,"marker":path,
            "url":url,"extract":"none","bytes":data.len(),"sha256":digest(data)
        }));
    }

    #[test]
    fn new_weights_require_the_same_reader_and_their_own_exact_revision() {
        for &(id, pin) in MODELS {
            let mut doc = releases(id, pin);
            versioned(&mut doc, id, pin, 2, b"replacement");
            let valid = |doc: &Value| serde_json::from_value::<pkg::Catalogue>(doc.clone())
                .is_ok_and(|cat| cat.units()[0].releases.iter().find(|r| r.order == 3)
                    .and_then(|r| approved(&cat, id, pin, r)).is_some());
            assert!(valid(&doc));
            let (revoked, path) = revision(pin.url).unwrap();
            for url in [
                format!("{UPSTREAM}main/{path}"),
                format!("{UPSTREAM}{}/{path}", "A".repeat(40)),
                format!("{UPSTREAM}{}/{path}", "a".repeat(39)),
                format!("{UPSTREAM}{}/other/{path}", "a".repeat(40)),
                format!("{UPSTREAM}{}/{}.other", "a".repeat(40), path),
                format!("https://example.org/resolve/{}/{path}", "a".repeat(40)),
                pin.url.into(),
            ] {
                let mut bad = doc.clone();
                bad["files"][1]["url"] = json!(url);
                assert!(!valid(&bad), "{url}");
            }
            for (pointer, value) in [
                ("/units/0/releases/2/release_id", json!("renamed")),
                ("/units/0/releases/2/version", json!(&revoked[..12])),
                ("/files/1/sha256", json!("0".repeat(64))),
                ("/files/1/sha256", json!("")),
                ("/files/1/bytes", json!(0)),
                ("/files/1/marker", Value::Null),
                ("/files/1/root", json!("tools")),
            ] {
                let mut bad = doc.clone();
                *bad.pointer_mut(pointer).unwrap() = value;
                assert!(!valid(&bad), "{pointer}");
            }
            let mut bad = doc.clone();
            let wrong = bad["files"][1]["path"].as_str().unwrap().replace("delivery-3", "delivery-2");
            bad["files"][1]["path"] = json!(wrong);
            bad["files"][1]["marker"] = json!(wrong);
            assert!(!valid(&bad));

            let build = if id == "fish-audio" { Build::Cuda13 }
                else { Build::for_this_mac().unwrap_or(Build::Cpu) };
            if build.server().is_none() || std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some() {
                continue;
            }
            let resolve = |doc: &Value, release: &str| snapshot(doc).resolve(build, &[id.into()],
                &std::collections::BTreeMap::from([(id.into(), release.into())]), Default::default());
            assert_eq!(resolve(&doc, "delivery-2").unwrap().bytes(), pin.size);
            let update = resolve(&doc, "delivery-3").unwrap();
            assert_eq!(update.files().len(), 1);
            assert_eq!(update.files()[0].sha256, digest(b"replacement"));
            assert!(resolve(&bad, "delivery-3").is_err());
            assert_eq!(resolve(&bad, "delivery-2").unwrap().bytes(), pin.size);

            // The neighbour has the very same approved file_id and layout.
            let mut shared = releases(id, pin);
            let active = shared["units"][0]["releases"].as_array_mut().unwrap();
            active.remove(0);
            active[1]["version"] = json!(&revoked[..12]);
            assert!(resolve(&shared, "delivery-3").is_err());
            assert!(resolve(&shared, "delivery-2").is_ok());
            let mut optional = releases(id, pin);
            optional["units"][0]["releases"][2]["builds"][0]["needs"] = json!([{
                "unit_id":"hidden","release_id":"older","abi":"v1","optional":true
            }]);
            assert!(resolve(&optional, "delivery-3").is_err());
            assert!(resolve(&optional, "delivery-2").is_ok());
        }
    }

    #[test]
    fn versioned_weights_verify_before_switch_and_keep_the_logical_name() {
        if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some()
            || Build::for_this_mac().unwrap_or(Build::Cpu).server().is_none() { return; }
        install_versions("voxcpm2", &VOXCPM2_FILE);
        if matches!(speech_setup::build::build_for("gpu"), Ok(Build::Cuda12 | Build::Cuda13)) {
            install_versions("fish-audio", &FISH_AUDIO_FILE);
        }
    }

    fn install_versions(id: &str, pin: &FileSpec) {
        let mut doc = releases(id, pin);
        doc["files"] = json!([]);
        versioned(&mut doc, id, pin, 1, b"first");
        versioned(&mut doc, id, pin, 2, b"second");
        let profile = tempfile::tempdir().unwrap();
        let import = tempfile::tempdir().unwrap();
        let sessions = crate::model_storage::sessions(profile.path());
        let downloads = crate::app::Downloads::open(profile.path());
        sessions.set_fixture(snapshot(&doc));
        let prepare = |release: &str, action| sessions.prepare(Request {
            unit_id: id.into(), release_id: release.into(), variant: "q8_0".into(),
            digest: sessions.catalogue().digest(), action, offline: true,
        }).unwrap();
        let write = |index: usize, data: &[u8]| {
            let path = import.path().join("models").join(doc["files"][index]["path"].as_str().unwrap());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        write(0, b"first");
        prepare("delivery-2", Action::Install).import_from_dir(import.path()).unwrap();
        prepare("delivery-2", Action::Select).execute(&downloads).unwrap();
        let old = sessions.pin().unwrap().acquire(id).unwrap();
        let original = old.lookup(pin.dest_rel).unwrap();
        assert!(original.ends_with(pin.dest_rel));
        assert!(old.isolated_audio());
        let update = prepare("delivery-3", Action::Update);
        assert_eq!(update.local_bytes().unwrap(), 0);
        assert_eq!(update.transfer().unwrap().bytes(), 6);
        for data in [b"short".as_slice(), b"SECOND"] {
            write(1, data);
            assert!(update.import_from_dir(import.path()).is_err());
            assert_eq!(sessions.pin().unwrap().acquire(id).unwrap().generation(), old.generation());
        }
        write(1, b"second");
        update.import_from_dir(import.path()).unwrap();
        assert_eq!(fs::read(&original).unwrap(), b"first");
        assert_eq!(json!(update.status().unwrap())["pending"], update.generation());
        drop(old);
        let current = sessions.pin().unwrap().acquire(id).unwrap();
        let changed = current.lookup(pin.dest_rel).unwrap();
        assert!(changed.ends_with(pin.dest_rel));
        assert_ne!(changed, original);
        assert_eq!(fs::read(&changed).unwrap(), b"second");
        if id == "fish-audio" {
            let (path, bytes, sha) = current.fish_weights().unwrap();
            assert_eq!(path, changed);
            assert_eq!(bytes, 6);
            assert_eq!(sha, digest(b"second"));
        } else {
            assert!(current.fish_weights().is_err());
        }
        drop(current);
        prepare("delivery-2", Action::Rollback).execute(&downloads).unwrap();
        assert_eq!(sessions.pin().unwrap().acquire(id).unwrap().lookup(pin.dest_rel).unwrap(), original);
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
        let registry = Registry::new(build, &[]);
        let asset = super::super::release_acpp::descriptor(&registry.host, build).unwrap();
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
