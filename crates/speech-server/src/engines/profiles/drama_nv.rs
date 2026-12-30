use super::slots::{Handler, Registration, Route, Unit};
use acpp_server::Mode;
use serde_json::{json, Value};

pub(crate) const MODEL: &str = "fish_drama3_ru_en_nvfp4";
const FAMILY: &str = "fish_drama3";
pub(crate) const REASON: &str = "missing_release";

pub(super) fn candidate() -> Value {
    let mut row = crate::components::capabilities::route(
        "audio.cpp", FAMILY, MODEL, "tts", Mode::Offline, false,
    );
    row["reason"] = REASON.into();
    row["route_id"] = super::route_id(&row).into();
    row["packages"] = json!([]);
    row["runningReleaseId"] = Value::Null;
    row["runningReason"] = REASON.into();
    row["profile_params"] = json!({"session": {}, "request": {}});
    row
}

pub(super) fn register() -> Vec<Registration> {
    // The GGUF metadata and standalone codec.pth establish neither a safe codec
    // nor an approved NVFP4 build. Do not register a package adapter for them.
    vec![Registration {
        route: Route { engine: "audio.cpp", family: FAMILY, model: MODEL, task: "tts", mode: Mode::Offline },
        unit: Unit::Unavailable,
        protocol: "",
        abi: "",
        verify: |_| Err(REASON),
        handler: Handler::Tts(|_, cancelled| Err(if cancelled() { "cancelled" } else { REASON })),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{profiles::{self, slots, synthesis, ProfileSelection}, tts_host::HostSnapshot};

    fn selection() -> ProfileSelection {
        serde_json::from_value(json!({"route_id": candidate()["route_id"]})).unwrap()
    }

    #[test]
    fn inventory_has_one_unreleased_route_and_keeps_the_neighbor() {
        let mut routes = vec![crate::components::capabilities::route(
            "audio.cpp", "voxcpm2", "voxcpm2", "tts", Mode::Offline, false,
        )];
        profiles::describe(routes.as_mut_slice());
        let before = routes[0].clone();
        profiles::describe(&mut routes);
        profiles::describe(&mut routes);
        assert_eq!(routes[0], before);
        let mut matches = routes.iter().filter(|r| r["model"] == MODEL);
        let row = matches.next().unwrap();
        assert!(matches.next().is_none());
        assert_eq!(row["route_id"], selection().route_id);
        assert_eq!(row["profile_slug"], "drama_nv");
        assert_eq!(row["profile_stage"], "tts");
        assert_eq!(row["selectable"], false);
        assert_eq!(row["packages"], json!([]));
        assert!(slots::package(row).is_none());
        for key in ["release_id", "runningReleaseId", "capabilities", "profile_params"] {
            assert!(row.get(key).unwrap().is_null(), "{key}");
        }
        for key in ["reason", "selection_reason", "packageReason", "runningReason"] {
            assert_eq!(row[key], REASON);
        }
        assert_eq!(profiles::resolve(&routes, &selection(), None).unwrap_err(), REASON);
        assert_eq!(profiles::resolve(&[row.clone(), row.clone()], &selection(), None).unwrap_err(), "ambiguous_route");
        let root = tempfile::tempdir().unwrap();
        let mut caps = json!({"routes":[row]});
        profiles::packages::publish(root.path(), &root.path().join("models"), &mut caps);
        assert_eq!(caps["routes"][0], *row);
    }

    #[test]
    fn cancelled_open_and_retry_never_produce_a_session() {
        let snapshot = profiles::ProfileSnapshot {
            selection: selection(), binding: candidate(), actual_device: Value::Null,
        };
        let registration = register().pop().unwrap();
        let Handler::Tts(open) = registration.handler else { panic!("expected TTS") };
        assert_eq!(open(&snapshot, &|| true).err(), Some("cancelled"));
        assert_eq!(open(&snapshot, &|| false).err(), Some(REASON));
    }

    #[test]
    fn foreign_probe_cannot_admit_a_package_or_cross_stages() {
        let mut row = candidate();
        for key in ["installed", "running", "available", "usable"] { row[key] = true.into(); }
        row["reason"] = Value::Null;
        row["release_id"] = "foreign".into();
        row["packages"] = json!([{"selected":true,"installed":true,"release_id":"foreign",
            "files":[{"role":"codec","file":"codec.pth"}]}]);
        for backend in ["cpu", "cuda"] {
            row["planned_backend"] = backend.into();
            row["backend"] = backend.into();
            row["targets"] = json!([{"backend":backend,"requiredBytes":2,"availableBytes":1}]);
            row["route_id"] = profiles::route_id(&row).into();
            let choice = ProfileSelection { route_id: profiles::route_id(&row), ..selection() };
            assert_eq!(choice.checked(Some(MODEL)), Err("route_missing"));
            assert_eq!(slots::resolve::<slots::Tts>("drama_nv", &[row.clone()], &choice, None).err(), Some(REASON));
            let mut foreign = row.clone();
            foreign["task"] = "asr".into();
            assert_eq!(slots::resolve::<slots::Tts>("drama_nv", &[foreign], &choice, None).err(), Some("route_changed"));
        }
    }

    #[test]
    fn saved_choice_stops_before_engine_or_reference_io_on_every_attempt() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let choice = selection();
        let saved = json!(choice);
        assert_eq!(saved, json!({"route_id":candidate()["route_id"],"session":{},"request":{}}));
        let reopened: ProfileSelection = serde_json::from_value(saved.clone()).unwrap();
        let host = HostSnapshot::capture(path, MODEL, None).unwrap().unwrap();
        host.select_profile(&reopened).unwrap();
        for name in ["audio8", "fish_drama3", crate::engines::models::DRAMA_TTS] {
            assert_eq!(synthesis::Session::capture(path, path, name, &choice).unwrap_err(), "route_changed");
        }
        for card in ['a', 'b'] {
            let changed = ProfileSelection { target_id: Some(format!("t1-{}", card.to_string().repeat(64))), ..choice.clone() };
            assert_eq!(host.prepare_profile(path, &changed).unwrap_err(), "route_changed");
            assert_eq!(host.prepare_profile(path, &choice).unwrap_err(), REASON);
        }
        assert_eq!(host.bind(path, MODEL, None).err().as_deref(), Some(REASON));
        for scope in ["request", "session"] {
            let mut invalid = saved.clone();
            invalid[scope] = json!({"codec":true});
            let value: ProfileSelection = serde_json::from_value(invalid).unwrap();
            assert!(value.checked(Some(MODEL)).is_err());
        }
        assert_eq!(std::fs::read_dir(path).unwrap().count(), 0);
    }
}
