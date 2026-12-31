use super::*;
use crate::app::component_sessions::tinyasr as packs;

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod next_acpp;
mod next_transcribe;
mod release_acpp;
#[cfg(test)]
mod release_transcribe;
mod voice_extras;

#[cfg(test)]
mod tests;

#[cfg(test)]
static ARCHIVED_FIXTURES: std::sync::LazyLock<std::sync::Mutex<
    std::collections::BTreeMap<[u8; 32], crate::components::packages::Snapshot>
>> = std::sync::LazyLock::new(Default::default);

impl crate::components::packages::Snapshot {
    pub(crate) fn tinyasr_server_supported() -> bool {
        if let Some(path) = std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER") {
            return std::path::Path::new(&path).is_file();
        }
        let build = Build::for_this_mac().unwrap_or(Build::Cpu);
        release_acpp::descriptor(&Registry::new(build, &[]).host, build).is_some()
    }

    pub(crate) fn tinyasr_archive(&self) -> anyhow::Result<Vec<u8>> {
        use sha2::{Digest, Sha256};
        let current = crate::components::current();
        #[cfg(test)]
        if self.digest() != Self::current().digest() {
            // Fixture snapshots have no signed serialization. Preserve the whole
            // immutable document, including pins unreachable from this request.
            ARCHIVED_FIXTURES.lock().unwrap().insert(self.digest(), self.clone());
            return Ok([b"fixture\n".as_slice(), &self.digest()].concat());
        }
        anyhow::ensure!(<[u8; 32]>::from(Sha256::digest(&current.json)) == self.digest(), "digest_changed");
        Ok([current.signature.trim_ascii(), b"\n", &current.json].concat())
    }

    pub(crate) fn tinyasr_archived(&self, path: &std::path::Path, unit: &str, release: &str)
        -> anyhow::Result<(crate::components::packages::Selection, Unit)>
    {
        use crate::components::{snapshot_parts, verify, LIMIT};
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(path)?.take((2 * LIMIT + 2) as u64).read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() <= 2 * LIMIT + 1, "invalid_catalogue_size");
        let (json, signature) = snapshot_parts(&bytes)?;
        let metadata = |units: &[Unit]| -> anyhow::Result<Unit> {
            let source = units.iter().find(|u| u.unit_id == unit)
                .ok_or_else(|| anyhow::anyhow!("missing_unit"))?;
            let mut installed: Unit = serde_json::from_value(serde_json::to_value(source)?)?;
            installed.releases.retain(|r| r.release_id == release);
            let [declared] = installed.releases.as_slice() else { anyhow::bail!("missing_release") };
            packs::validate_declaration(declared)?;
            Ok(installed)
        };
        #[cfg(test)]
        if signature == b"fixture" {
            let digest: [u8; 32] = json.try_into()?;
            let archived = ARCHIVED_FIXTURES.lock().unwrap().get(&digest).cloned()
                .ok_or_else(|| anyhow::anyhow!("missing_fixture"))?;
            let installed = metadata(archived.units().ok_or_else(|| anyhow::anyhow!("packages_absent"))?)?;
            let selection = archived.resolve(Build::Cpu, &[unit.into()],
                &std::collections::BTreeMap::from([(unit.into(), release.into())]),
                std::collections::BTreeMap::from([(unit.into(), "q4_0".into())]))?;
            return Ok((selection, installed));
        }
        let doc = verify(json, signature)?.packages.ok_or_else(|| anyhow::anyhow!("packages_absent"))?;
        let installed = metadata(doc.units())?;
        let mut registry = Registry::new(Build::Cpu, doc.units());
        registry.host.variants.insert(unit.into(), "q4_0".into());
        let plan = doc.resolve_scoped(&registry.host, &[unit.into()],
            &std::collections::BTreeMap::from([(unit.into(), release.into())]),
            |i, u| registry.accepts(i, u))?;
        let selection = crate::components::packages::Selection::from_plan(plan, self.digest());
        Ok((selection, installed))
    }
}

pub(super) fn register(registry: &mut Registry, build: Build) {
    for &(unit, path, _) in packs::PACKS {
        registry.register(Some(unit), Kind::Model, "audio", "tinyasr", "gguf", "q4_0",
            file("weights", Root::Models, path, Extract::None, &[]));
    }
    // Model-only requests use a portable backend even on Metal-only hosts.
    // Restrict executable registration separately from signed weight layouts.
    if matches!(build, Build::Cuda12 | Build::Cuda13) {
        use crate::components::amphion;
        for approval in amphion::approvals() {
            registry.owners.push(Some(amphion::UNIT));
            registry.host.adapters.push(approval.adapter());
        }
    }
    next_transcribe::register_weights(registry);
    register_models(registry);
    registry.register_profiles("audio");
    let Some(asset) = release_acpp::descriptor(&registry.host, build) else { return };
    if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_none() {
        release_acpp::register(registry, build, asset);
    }
}

fn register_models(registry: &mut Registry) {
    registry.register(Some("audio8"), Kind::Model, "audio", "audio8", "gguf", "q8_0",
        file("weights", Root::Models, &format!("audio8/{}", speech_engines::audio8::GGUF), Extract::None, &[]));
    for (unit, quant) in [("higgs", "q8_0"), ("higgs-q6_k", "q6_k"), ("higgs-q4_k_m", "q4_k_m")] {
        bundle(registry, unit, "higgs", "gguf", quant, &format!("higgs-{quant}"), &[
            ("weights", &format!("{quant}.gguf")),
            ("config", "config.json"),
            ("chat-template", "chat_template.jinja"),
            ("tokenizer", "tokenizer.json"),
            ("tokenizer-config", "tokenizer_config.json"),
            ("higgs-audio-v2-tokenizer-config", "higgs_audio_v2_tokenizer_config.json"),
        ]);
    }
    bundle(registry, "crisperwhisper-turbo", "crisperwhisper", "safetensors", "turbo",
        speech_engines::acpp::CRISPERWHISPER_DIR, &[
            ("license", "LICENSE.md"),
            ("readme", "README.md"),
            ("added-tokens", "added_tokens.json"),
            ("config", "config.json"),
            ("generation-config", "generation_config.json"),
            ("merges", "merges.txt"),
            ("weights", "model.safetensors"),
            ("normalizer", "normalizer.json"),
            ("preprocessor-config", "preprocessor_config.json"),
            ("special-tokens-map", "special_tokens_map.json"),
            ("tokenizer", "tokenizer.json"),
            ("tokenizer-config", "tokenizer_config.json"),
            ("vocab", "vocab.json"),
        ]);
}

#[cfg(test)]
mod tinyasr {
    use super::*;
    use crate::app::component_sessions::{Action, Request, Sessions};
    use crate::components::packages::Snapshot;
    use serde_json::json;
    fn pack_sha(bytes:&[u8]) -> String {
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }
    use sha2::{Digest, Sha256};
    use std::fs;

    const NEXT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const LATEST: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn one_portable_weights_adapter_per_pack() {
        assert_eq!(packs::PACKS.len(), 12);
        assert_eq!(packs::languages_for(packs::FILE_MODEL), ["en", "ru", "uk"]);
        assert!(packs::languages().contains(&"uz-Cyrl"));
        for backend in [Build::Cpu, Build::Cuda13, Build::Metal] {
            let registry = Registry::new(backend, &[]);
            let adapters = registry.host.adapters.iter().zip(&registry.owners)
                .filter(|(a, _)| a.protocol == "tinyasr").collect::<Vec<_>>();
            assert_eq!(adapters.len(), packs::PACKS.len());
            let mut names = std::collections::BTreeSet::new();
            for &(unit, path, pin) in packs::PACKS {
                assert!(names.insert(unit));
                assert_eq!(path, format!("TinyASR-GGUF/{unit}-q4_0.gguf"));
                assert!(pin.0 > 0 && pin.1.len() == 64 && pin.1.bytes().all(|b| b.is_ascii_hexdigit()));
                let &(adapter, _) = adapters.iter().find(|(_, owner)| **owner == Some(unit)).unwrap();
                assert_eq!(adapter.kind, Kind::Model);
                assert_eq!(adapter.family, "audio");
                assert_eq!(adapter.abi, "gguf");
                assert_eq!(adapter.variant, "q4_0");
                let [weights] = adapter.files.as_slice() else { panic!("expected one GGUF") };
                assert_eq!(weights.role, "weights");
                assert_eq!(weights.root, Root::Models);
                assert_eq!(weights.path, path);
                assert_eq!(weights.extract, Extract::None);
            }
        }
    }

    fn catalogue(revision: &str, bytes: u64, hash: &str) -> serde_json::Value {
        let unit = packs::FILE_MODEL;
        let name = format!("{unit}-q4_0.gguf");
        let path = format!("TinyASR-GGUF/{name}");
        json!({"format":1,"files":[{
            "file_id":"test-weights","role":"weights","root":"models","path":path,"marker":path,
            "url":format!("https://huggingface.co/amx-community/TinyASR-GGUF/resolve/{revision}/{name}"),
            "bytes":bytes,"sha256":hash,"extract":"none"
        }],"units":[{
            "unit_id":unit,"kind":"model","family":"audio",
            "label":{"en":"Test","ru":"Тест","zh":"测试","es":"Prueba","fr":"Test","pt":"Teste"},
            "releases":[{"release_id":revision,"version":"1","order":1,"protocol":"tinyasr","abi":"gguf",
                "builds":[{"os":"any","arch":"any","backend":"any","variant":"q4_0","needs":[],
                    "roles":[{"role":"weights","file_id":"test-weights"}]}]}]
        }]})
    }

    fn prepare(sessions: &std::sync::Arc<Sessions>, doc: serde_json::Value, action: Action)
        -> anyhow::Result<crate::app::component_sessions::Plan>
    {
        let release_id = doc["units"][0]["releases"][0]["release_id"].as_str().unwrap().to_owned();
        sessions.set_fixture(Snapshot::fixture(serde_json::from_value(doc).unwrap()));
        sessions.prepare(Request {
            unit_id: packs::FILE_MODEL.into(), release_id, variant: "q4_0".into(),
            digest: sessions.catalogue().digest(), action, offline: true,
        })
    }

    #[test]
    fn rejects_substituted_initial_pin_revision_and_source() {
        let profile = tempfile::tempdir().unwrap();
        let sessions = Sessions::open(profile.path());
        let pin = packs::PACKS.iter().find(|p| p.0 == packs::FILE_MODEL).unwrap().2;
        let initial = catalogue(packs::FIRST_REVISION, pin.0 as u64, pin.1);
        prepare(&sessions, initial.clone(), Action::Install).unwrap();
        for id in ["tinyasr-engine", "tinyasr-silero"] {
            let mut optional = initial.clone();
            optional["units"][0]["releases"][0]["builds"][0]["needs"] = json!([
                {"unit_id":id,"release_id":"unused","abi":"gguf","optional":true}
            ]);
            assert_eq!(prepare(&sessions, optional, Action::Install).err().unwrap().to_string(),
                "invalid TinyASR declaration");
        }
        let mut changed = initial;
        changed["files"][0]["sha256"] = json!(pack_sha(b"foreign"));
        assert!(prepare(&sessions, changed, Action::Install).is_err());
        for rev in ["short", NEXT] {
            let mut doc = catalogue(rev, pin.0 as u64, pin.1);
            if rev == NEXT {
                doc["units"][0]["releases"][0]["release_id"] = json!(LATEST);
            }
            assert!(prepare(&sessions, doc, Action::Install).is_err());
        }
        for field in ["url", "marker", "mirrors"] {
            let mut doc = catalogue(NEXT, pin.0 as u64, pin.1);
            doc["files"][0][field] = match field {
                "marker" => json!(null),
                "mirrors" => json!(["https://example.org/model.gguf"]),
                _ => json!("https://example.org/model.gguf"),
            };
            assert!(prepare(&sessions, doc, Action::Install).is_err());
        }
    }

    #[test]
    fn retired_ids_cannot_bind_a_wildcard_model() {
        let profile = tempfile::tempdir().unwrap();
        let sessions = Sessions::open(profile.path());
        for unit in ["other-model", "tinyasr-engine", "tinyasr-silero"] {
            let mut doc = catalogue(NEXT, 5, &pack_sha(b"GGUF1"));
            let path = format!("modules/{unit}/{NEXT}/audio8/{}", speech_engines::audio8::GGUF);
            doc["files"][0]["path"] = json!(path);
            doc["files"][0]["marker"] = json!(path);
            doc["units"][0]["unit_id"] = json!(unit);
            doc["units"][0]["releases"][0]["protocol"] = json!("audio8");
            doc["units"][0]["releases"][0]["builds"][0]["variant"] = json!("portable-q8_0");
            sessions.set_fixture(Snapshot::fixture(serde_json::from_value(doc).unwrap()));
            let result = sessions.prepare(Request {
                unit_id: unit.into(), release_id: NEXT.into(), variant: "portable-q8_0".into(),
                digest: sessions.catalogue().digest(), action: Action::Install, offline: true,
            });
            if unit == "other-model" {
                result.unwrap();
            } else {
                assert!(result.is_err(), "{unit}");
            }
        }
    }

    #[test]
    fn independent_packs_reuse_archived_bytes_and_rollback_to_the_previous_key() {
        let profile = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let sessions = crate::model_storage::sessions(profile.path());
        let downloads = crate::app::Downloads::open(profile.path());
        let unit = packs::FILE_MODEL;
        let other = "tinyasr-en-fa";
        let source = folder.path().join("models/TinyASR-GGUF");
        fs::create_dir_all(&source).unwrap();
        let hash = pack_sha(b"GGUF1");
        let mut doc = catalogue(NEXT, 5, &hash);
        let sibling: serde_json::Value = serde_json::from_str(&doc.to_string()
            .replace(unit, other).replace("test-weights", "other-weights")).unwrap();
        doc["units"].as_array_mut().unwrap().push(sibling["units"][0].clone());
        doc["files"].as_array_mut().unwrap().push(sibling["files"][0].clone());
        let mut extra = doc["files"][0].clone();
        extra["file_id"] = json!("unused-pin");
        extra["path"] = json!("unused.gguf");
        extra["marker"] = json!("unused.gguf");
        doc["files"].as_array_mut().unwrap().push(extra);
        let request = |id: &str, release: &str, action| sessions.prepare(Request {
            unit_id: id.into(), release_id: release.into(), variant: "q4_0".into(),
            digest: sessions.catalogue().digest(), action, offline: true,
        }).unwrap();
        let first = prepare(&sessions, doc.clone(), Action::Update).unwrap();
        let path = source.join(format!("{unit}-q4_0.gguf"));
        fs::write(&path, b"GGUF1").unwrap();
        first.import_from_dir(folder.path()).unwrap();
        fs::remove_file(path).unwrap();
        assert!(!packs::active(&sessions.pin().unwrap(), other));
        let sibling = request(other, NEXT, Action::Update);
        assert_eq!(sibling.transfer().unwrap().pins().len(), 1);
        fs::write(source.join(format!("{other}-q4_0.gguf")), b"GGUF1").unwrap();
        sibling.import_from_dir(folder.path()).unwrap();

        let manage = |id: &str, generation: &str| {
            for action in ["hold", "unhold"] {
                let rows = crate::app::component_sessions::package_rows(profile.path()).unwrap();
                let mut matches = rows.iter().filter(|r| r["unitId"] == id && r["releaseId"] == NEXT);
                let row = matches.next().unwrap();
                assert!(matches.next().is_none());
                assert_eq!(row["selectedReleaseId"], NEXT);
                assert_eq!(row["installedReleaseId"], NEXT);
                assert_eq!(row["label"]["ru"], "Тест");
                assert_eq!(row["downloadBytes"], 0);
                assert!(row["actions"].as_array().unwrap().contains(&json!(action)));
                let target = serde_json::from_value(json!({
                    "unitId": id, "releaseId": NEXT, "variant": "q4_0",
                    "digest": row["digest"], "action": action, "offline": true
                })).unwrap();
                assert!(downloads.package_for(target, None, None).unwrap().is_none());
                assert_eq!(sessions.pin().unwrap().acquire(id).unwrap().generation(), generation);
            }
        };
        doc["files"][0]["file_id"] = json!("renamed");
        doc["units"][0]["releases"][0]["builds"][0]["roles"][0]["file_id"] = json!("renamed");
        sessions.set_fixture(Snapshot::fixture(serde_json::from_value(doc).unwrap()));
        manage(unit, first.generation());
        let renamed = request(unit, NEXT, Action::Update);
        assert_ne!(renamed.generation(), first.generation());
        assert_eq!(renamed.local_bytes().unwrap(), 5);
        renamed.execute(&downloads).unwrap();
        let mut next = catalogue(LATEST, 5, &hash);
        next["units"][0]["releases"][0]["order"] = json!(2);
        let update = prepare(&sessions, next, Action::Update).unwrap();
        manage(other, sibling.generation());
        let rows = crate::app::component_sessions::package_rows(profile.path()).unwrap();
        assert_eq!(rows.iter().filter(|r| r["releaseId"] == NEXT && r["unitId"] == unit).count(), 1);
        assert!(rows.iter().any(|r| r["releaseId"] == LATEST && r["downloadBytes"] == 0
            && r["selectedReleaseId"] == NEXT));
        assert_eq!(update.local_bytes().unwrap(), 5);
        update.execute(&downloads).unwrap();
        assert_eq!(sessions.pin().unwrap().acquire(unit).unwrap().generation(), update.generation());
        let rollback = request(unit, NEXT, Action::Rollback);
        assert_eq!(rollback.generation(), renamed.generation());
        rollback.execute(&downloads).unwrap();
        assert_eq!(sessions.pin().unwrap().acquire(unit).unwrap().generation(), renamed.generation());
        assert_eq!(sessions.pin().unwrap().acquire(other).unwrap().generation(), sibling.generation());
    }

    #[test]
    fn offline_update_waits_for_last_lease_and_rejects_tampering() {
        let profile = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let sessions = crate::model_storage::sessions(profile.path());
        let unit = packs::FILE_MODEL;
        let source = folder.path().join(format!("models/TinyASR-GGUF/{unit}-q4_0.gguf"));
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        let fixture = |rev: &str, data: &[u8]| catalogue(rev, data.len() as u64, &pack_sha(data));
        let first_doc = fixture(NEXT, b"GGUF1");
        let first = prepare(&sessions, first_doc, Action::Update).unwrap();
        assert_eq!(first.transfer().unwrap().pins().len(), 1);
        fs::write(&source, b"GGUF1").unwrap();
        first.import_from_dir(folder.path()).unwrap();
        let job = sessions.pin().unwrap();
        let lease = job.acquire(unit).unwrap();
        assert_eq!(lease.generation(), first.generation());
        let path = packs::model_path(&lease, NEXT, first.generation()).unwrap();
        assert!(packs::model_path(&lease, LATEST, first.generation()).is_err());
        assert!(packs::model_path(&lease, NEXT, "wrong").is_err());
        let files = packs::profile_files(&lease).unwrap();
        assert_eq!(files.as_array().unwrap().len(), 1);
        assert_eq!(files[0]["role"], "weights");
        assert_eq!(files[0]["bytes"], 5);
        #[cfg(speech_profile = "tinyasr")]
        {
            use crate::engines::{profiles, tinyasr};
            let mut routes = crate::components::capabilities::tinyasr_routes(Some(&job), true);
            tinyasr::with_components(&job, || {
                profiles::describe(&mut routes);
                for (route, stage) in routes.iter().zip(["asr", "live"]) {
                    assert_eq!(route["selectable"], true, "{route}");
                    assert_eq!(route["profile_stage"], stage);
                    assert_eq!(route["running"], false);
                    assert_eq!(route["packages"][0]["selected"], true);
                    assert_eq!(route["packages"][0]["generation"], first.generation());
                    assert_eq!(route["files"].as_array().unwrap().len(), 1);
                    assert_eq!(route["packages"][0]["route_id"], route["route_id"]);
                }
                assert_eq!(routes[1]["live_stage"], "asr");
                routes[0]["files"][0]["bytes"] = json!(1_000_000);
                profiles::describe(&mut routes);
                assert_eq!(routes[0]["selection_reason"], "generation_changed");
                assert_eq!(routes[1]["selectable"], true);
            });
            profiles::describe(&mut routes);
            assert_eq!(routes[1]["selectable"], false);
        }
        let mut next_doc = fixture(LATEST, b"GGUF2");
        next_doc["units"][0]["releases"][0]["order"] = json!(2);
        let second = prepare(&sessions, next_doc.clone(), Action::Update).unwrap();
        let selected = || sessions.pin().unwrap().acquire(unit).unwrap().generation().to_owned();
        let has_action = |release: &str, action: &str| {
            crate::app::component_sessions::package_rows(profile.path()).unwrap().iter().any(|row|
                row["unitId"] == unit && row["releaseId"] == release
                    && row["actions"].as_array().unwrap().contains(&json!(action)))
        };
        assert!(has_action(LATEST, "update"));
        let transfer = second.transfer().unwrap();
        assert_eq!(transfer.pins().len(), 1);
        let cancelled = speech_setup::fetch_plan(&transfer, &|| true, &|_| (), || Ok((None, ())),
            || panic!("cancelled before publication"), |_| ()).unwrap_err();
        assert_eq!(cancelled.code, speech_setup::CANCELLED);
        assert_eq!(selected(), first.generation());
        for bad in [b"GGUF?".as_slice(), b"oversize"] {
            fs::write(&source, bad).unwrap();
            assert!(second.import_from_dir(folder.path()).is_err());
            assert_eq!(selected(), first.generation());
            assert_eq!(second.status().unwrap().selected.as_deref(), Some(first.generation()));
        }
        fs::write(&source, b"GGUF2").unwrap();
        let mut changed = next_doc.clone();
        changed["units"][0]["releases"][0]["version"] = json!("2");
        prepare(&sessions, changed.clone(), Action::Update).unwrap();
        assert!(second.import_from_dir(folder.path()).is_err());
        let second = prepare(&sessions, next_doc.clone(), Action::Update).unwrap();
        second.import_from_dir(folder.path()).unwrap();
        assert!(packs::profile_busy(&lease));
        prepare(&sessions, changed, Action::Update).unwrap();
        assert_eq!(packs::drain_fixture(&sessions).unwrap_err().to_string(), "digest_changed");
        assert_eq!(second.status().unwrap().selected.as_deref(), Some(first.generation()));
        sessions.set_fixture(Snapshot::fixture(serde_json::from_value(next_doc.clone()).unwrap()));
        packs::drain_fixture(&sessions).unwrap();
        drop(job);
        assert_eq!(second.status().unwrap().selected.as_deref(), Some(first.generation()));
        assert_eq!(fs::read(packs::model_path(&lease, NEXT, first.generation()).unwrap()).unwrap(), b"GGUF1");
        drop(lease);
        assert_eq!(second.status().unwrap().selected.as_deref(), Some(second.generation()));
        let downloads = crate::app::Downloads::open(profile.path());
        let execute = |release: &str, action| sessions.prepare(Request {
            unit_id: unit.into(), release_id: release.into(), variant: "q4_0".into(),
            digest: sessions.catalogue().digest(), action, offline: true,
        }).unwrap().execute(&downloads);
        assert!(has_action(NEXT, "rollback"));
        execute(NEXT, Action::Rollback).unwrap();
        execute(NEXT, Action::Hold).unwrap();
        assert!(execute(LATEST, Action::Update).is_err());
        execute(NEXT, Action::Unhold).unwrap();
        assert_eq!(selected(), first.generation());
        let reopened = Sessions::open(profile.path());
        reopened.set_fixture(Snapshot::fixture(serde_json::from_value(next_doc).unwrap()));
        assert_eq!(reopened.pin().unwrap().acquire(unit).unwrap().generation(), first.generation());
        let proof = profile.path().join("models/.speech-generations")
            .join(first.generation()).join("catalogue.snapshot");
        let saved = fs::read(&proof).unwrap();
        fs::write(&proof, b"invalid\n{}").unwrap();
        assert!(sessions.pin().unwrap().acquire(unit).is_err());
        fs::write(proof, saved).unwrap();
        assert_eq!(selected(), first.generation());
        fs::write(path, b"GGUF?").unwrap();
        assert!(sessions.pin().unwrap().acquire(unit).is_err());
    }
}

fn bundle(registry: &mut Registry, unit: &'static str, protocol: &str, abi: &str, variant: &str,
    directory: &str, roles: &[(&str, &str)])
{
    registry.owners.push(Some(unit));
    registry.host.adapters.push(Adapter {
        kind: Kind::Model, family: "audio".into(), protocol: protocol.into(), abi: abi.into(),
        variant: variant.into(), training: None,
        files: roles.iter().map(|(role, name)| {
            file(role, Root::Models, &format!("{directory}/{name}"), Extract::None, &[])
        }).collect(),
    });
}
