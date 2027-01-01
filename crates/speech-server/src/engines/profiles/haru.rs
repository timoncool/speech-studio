//! Experimental audio.cpp s2s, converted from higurashi-ai/Haru-4B@8d6e83bcd3701a76fc27a764965665da1df7da78.
//! Keep the GGUF intact: LICENSE (Apache-2.0), LICENSE-MIT (codec), optional
//! THIRD_PARTY_NOTICES.md, config.json, haru-package.json, tokenizer.json and tokenizer_config.json.

use super::slots::{Handler, Registration, Route, Unit};
use acpp_server::Mode;

const PATH: &str = "Haru-4B-GGUF/Haru-4B-Q8_0.gguf";
#[cfg(test)]
const REVISION: &str = "579922bb7e8135b6343edf9c66fc33747d59e7da";

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route {
            engine: "audio.cpp",
            family: "haru",
            model: "haru_4b_q8_0",
            task: "duplex",
            mode: Mode::Streaming,
        },
        unit: Unit::Model { id: "haru", variant: "q8_0", files: &[("weights", PATH)] },
        protocol: "haru",
        abi: "gguf",
        verify: |row| {
            if row["release_id"].as_str().is_none_or(str::is_empty) || row["release_id"] != row["verified_release_id"] {
                return Err("generation_changed");
            }
            if row["variant"] != "q8_0" || row["actual_device"].as_str().is_none_or(str::is_empty)
                || row["session_options"]["haru.weight_type"] != "native"
                || row["output_rate"] != 24000 || row["files"] != serde_json::json!(["weights"]) {
                return Err("consumer_unavailable");
            }
            Ok(())
        },
        handler: Handler::Duplex(|_, _| Err("live_session_required")),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::component_sessions::{Action, Request, Sessions};
    use crate::components::packages::Snapshot;
    use crate::engines::profiles::{self, slots};
    use acpp_server::asset::Build;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use speech_setup::package_catalogue;
    use std::fs;

    fn source() -> Value {
        serde_json::from_str(include_str!(
            "../../../../../distribution/components-src/profiles/audio/haru.json"
        )).unwrap()
    }

    fn catalogue(source: &Value) -> Result<package_catalogue::Catalogue, package_catalogue::Error> {
        let doc = json!({"format":source["format"],"files":source["files"],"units":source["units"]});
        package_catalogue::parse(&serde_json::to_vec(&doc).unwrap())
    }

    #[test]
    fn production_binding_and_pin() {
        let source = source();
        assert_eq!(source["stages"], json!(["duplex"]));
        let doc = catalogue(&source).unwrap();
        assert_eq!(doc.units().len(), 1);
        assert_eq!(doc.units()[0].releases.len(), 1);
        assert_eq!(source["files"].as_array().unwrap().len(), 1);
        let snapshot = Snapshot::fixture(doc);
        for backend in [Build::Cpu, Build::Vulkan] {
            let plan = snapshot.resolve(backend, &["haru".into()], &Default::default(), Default::default()).unwrap();
            assert_eq!(plan.choices().len(), 1);
            assert_eq!(plan.choices()[0].release_id, REVISION);
            let [file] = plan.files() else { panic!("expected one GGUF") };
            assert_eq!(file.path, PATH);
            assert_eq!(file.role, "weights");
            assert_eq!(file.file_id, "haru-4b-q8_0");
            assert_eq!(file.marker_bytes(), Some(6_621_879_968));
            assert_eq!(file.sha256, "37d149ad367a0bee5304cd93bb8b0d86f043cddbfc8c2bef372455ee856578c8");
            assert_eq!(file.url, format!("https://huggingface.co/Jmica/Haru-GGUF-audiocpp/resolve/{REVISION}/Haru-4B-Q8_0.gguf"));
            assert_eq!(source["proofs"], json!([{"file_id":file.file_id,"url":file.url,
                "bytes":file.bytes,"sha256":file.sha256,"marker":file.path}]));
            assert_eq!(source["bindings"], json!([]));
            assert_eq!(source["extensions"], json!(["haru"]));
        }
    }

    #[test]
    fn rejects_foreign_layout_and_incomplete_catalogue() {
        for (pointer, value) in [
            ("/units/0/family", json!("tts")),
            ("/units/0/releases/0/protocol", json!("other")),
            ("/units/0/releases/0/builds/0/variant", json!("iq2")),
            ("/units/0/releases/0/builds/0/roles", json!([])),
            ("/files/0/path", json!("Haru-4B-GGUF/Haru-122B.gguf")),
            ("/files/0/path", json!("../model.gguf")),
            ("/files/0/role", json!("codec")),
            ("/files/0/sha256", json!("invalid")),
            ("/files", json!([])),
        ] {
            let mut bad = source();
            *bad.pointer_mut(pointer).unwrap() = value.clone();
            if pointer == "/files/0/path" {
                bad["files"][0]["marker"] = value;
            }
            if pointer == "/files/0/role" {
                bad["units"][0]["releases"][0]["builds"][0]["roles"][0]["role"] = json!("codec");
            }
            if let Ok(doc) = catalogue(&bad) {
                assert!(Snapshot::fixture(doc).resolve(Build::Cpu, &["haru".into()],
                    &Default::default(), Default::default()).is_err(), "{pointer}");
            }
        }
        for id in ["haru-4b-q8_0", "foreign"] {
            let mut bad = source();
            let mut duplicate = bad["files"][0].clone();
            duplicate["file_id"] = json!(id);
            bad["files"].as_array_mut().unwrap().push(duplicate);
            assert_eq!(catalogue(&bad).unwrap_err().code, "destination_conflict");
        }
    }

    #[test]
    fn duplex_only_and_probe_cannot_grant_a_session() {
        assert_eq!(slots::models("audio").filter(|(id, _)| *id == "haru").count(), 1);
        let mut row = json!({
            "engine":"audio.cpp","family":"haru","model":"haru_4b_q8_0","task":"duplex",
            "mode":Mode::Streaming,"planned_backend":"cpu","backend":"cpu","available":true,
            "installed":true,"running":true,"usable":true,"release_id":REVISION,"verified_release_id":REVISION,"generation":"one",
            "protocol":"haru","abi":"gguf","files":["weights"]
        });
        row["route_id"] = profiles::route_id(&row).into();
        let selection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        let routes = std::slice::from_ref(&row);
        assert!(slots::resolve::<slots::Live>("haru", routes, &selection, None).unwrap().is_none());
        assert!(slots::resolve::<slots::Tts>("haru", routes, &selection, None).unwrap().is_none());
        let previous = profiles::resolve_with(routes, &selection, None, |r| slots::package(r).is_some()).unwrap();
        for (field, value, reason) in [
            ("usable", json!(true), "consumer_unavailable"),
            ("available", json!(false), "unavailable"),
            ("backend", json!("vulkan"), "backend_conflict"),
            ("protocol", json!("foreign"), "unsupported_protocol"),
            ("generation", json!("two"), "generation_changed"),
        ] {
            let mut changed = row.clone();
            changed[field] = value;
            let old = (field == "generation").then_some(&previous);
            let result = slots::resolve::<slots::Duplex>("haru", std::slice::from_ref(&changed), &selection, old);
            assert_eq!(result.err(), Some(reason));
        }
        let mut ready = row.clone();
        ready["variant"] = json!("q8_0");
        ready["actual_device"] = json!("cpu");
        ready["session_options"] = json!({"haru.weight_type":"native"});
        ready["output_rate"] = json!(24000);
        let bound = slots::resolve::<slots::Duplex>("haru", std::slice::from_ref(&ready), &selection, None)
            .unwrap().unwrap();
        let mut switched = ready.clone();
        switched["release_id"] = json!("next");
        let verify = register()[0].verify;
        assert_eq!(verify(&switched), Err("generation_changed"));
        switched["verified_release_id"] = json!("next");
        assert_eq!(verify(&switched), Ok(()));
        ready["actual_device"] = json!("other");
        assert_eq!(slots::resolve::<slots::Duplex>("haru", &[ready], &selection, Some(bound.snapshot())).err(),
            Some("generation_changed"));
        slots::describe(std::slice::from_mut(&mut row));
        assert!(row.get("profile_slug").is_none());
    }

    #[test]
    fn offline_reuse_reverification_and_rollback() {
        let root = tempfile::tempdir().unwrap();
        let sessions = Sessions::open(root.path());
        let mut fixture = source();
        let bytes = b"abc";
        let hash: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        fixture["files"][0]["bytes"] = json!(bytes.len());
        fixture["files"][0]["sha256"] = json!(hash);
        let releases = fixture["units"][0]["releases"].as_array_mut().unwrap();
        releases[0]["release_id"] = json!("one");
        releases[0]["version"] = json!("1");
        let mut second = releases[0].clone();
        second["release_id"] = json!("two");
        second["version"] = json!("2");
        second["order"] = json!(2);
        releases.push(second);
        sessions.set_fixture(Snapshot::fixture(catalogue(&fixture).unwrap()));
        let plan = |release: &str, action| sessions.prepare(Request {
            unit_id: "haru".into(), release_id: release.into(), variant: "q8_0".into(),
            digest: sessions.catalogue().digest(), action, offline: true,
        }).unwrap();
        let downloads = crate::app::Downloads::open(root.path());
        let path = root.path().join("models").join(PATH);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let first = plan("one", Action::Update);
        fs::write(&path, bytes).unwrap();
        assert_eq!(first.local_bytes().unwrap(), 3);
        first.execute(&downloads).unwrap();
        let selected = || sessions.pin().unwrap().acquire("haru").unwrap().generation().to_owned();
        assert_eq!(selected(), first.generation());
        let next = plan("two", Action::Update);
        let donor = sessions.pin().unwrap().acquire("haru").unwrap().lookup(&format!("models/{PATH}")).unwrap();
        for corrupt in [b"ab".as_slice(), b"bad".as_slice()] {
            fs::write(&path, corrupt).unwrap();
            fs::write(&donor, corrupt).unwrap();
            assert_eq!(next.local_bytes().unwrap(), 0);
            assert!(next.execute(&downloads).is_err());
            assert!(sessions.pin().unwrap().acquire("haru").is_err());
            fs::write(&donor, bytes).unwrap();
            assert_eq!(selected(), first.generation());
        }
        assert_eq!(next.local_bytes().unwrap(), next.selection().bytes());
        assert!(next.execute(&downloads).unwrap().is_none());
        assert_eq!(fs::read(&path).unwrap(), b"bad");
        assert_eq!(selected(), next.generation());
        let stale = sessions.pin().unwrap();
        let mut changed = fixture.clone();
        changed["files"][0]["sha256"] = json!("0".repeat(64));
        sessions.set_fixture(Snapshot::fixture(catalogue(&changed).unwrap()));
        assert!(stale.acquire("haru").is_err());
        sessions.set_fixture(Snapshot::fixture(catalogue(&fixture).unwrap()));
        drop(stale);
        assert_eq!(selected(), next.generation());
        plan("one", Action::Rollback).execute(&downloads).unwrap();
        assert_eq!(selected(), first.generation());

        let reopened = Sessions::open(root.path());
        reopened.set_fixture(Snapshot::fixture(catalogue(&fixture).unwrap()));
        let installed = reopened.pin().unwrap().acquire("haru").unwrap()
            .lookup(&format!("models/{PATH}")).unwrap();
        for corrupt in [b"ab".as_slice(), b"bad".as_slice()] {
            fs::write(&installed, corrupt).unwrap();
            assert!(reopened.pin().unwrap().acquire("haru").is_err());
        }
        fs::write(installed, bytes).unwrap();
        assert_eq!(reopened.pin().unwrap().acquire("haru").unwrap().generation(), first.generation());
    }
}
