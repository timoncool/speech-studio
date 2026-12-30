use super::{slots::{Check, Handler, Registration, Route, Unit}, Parameter, ProfileSelection};
use acpp_server::Mode;
use serde_json::{json, Value};

// Package identities from the audio.cpp specification, not releases or language manifests.
const MODELS: &[&str] = &[
    "gradium_phonon_31m_en_q8_0",
    "gradium_phonon_40m_en_q8_0",
    "gradium_phonon_40m_fr_q8_0",
    "gradium_phonon_40m_de_q8_0",
    "gradium_phonon_40m_es_q8_0",
    "gradium_phonon_40m_pt_q8_0",
    "gradium_phonon_40m_ar_q8_0",
    "gradium_phonon_40m_nl_q8_0",
    "gradium_phonon_40m_fi_q8_0",
    "gradium_phonon_40m_hi_q8_0",
    "gradium_phonon_40m_it_q8_0",
    "gradium_phonon_40m_ja_q8_0",
    "gradium_phonon_40m_ko_q8_0",
    "gradium_phonon_40m_no_q8_0",
    "gradium_phonon_40m_pl_q8_0",
    "gradium_phonon_40m_sv_q8_0",
    "gradium_phonon_40m_multilingual_q8_0",
];

pub(super) fn register() -> Vec<Registration> {
    MODELS.iter().map(|&model| Registration {
        route: Route {
            engine: "audio.cpp", family: "gradium_phonon", model, task: "tts", mode: Mode::Streaming,
        },
        unit: Unit::Unavailable,
        protocol: "",
        abi: "",
        verify: |_| Err("missing_release"),
        handler: Handler::Tts(|_, _| Err("missing_release")),
    }).collect()
}

pub(super) fn candidates() -> impl Iterator<Item = Value> {
    MODELS.iter().map(|model| {
        let mut row = crate::components::capabilities::route(
            "audio.cpp", "gradium_phonon", model, "tts", Mode::Streaming, false,
        );
        row["route_id"] = super::route_id(&row).into();
        row["targets"] = json!([]);
        row["targetReason"] = "missing_release".into();
        row["restartRequired"] = false.into();
        row["reason"] = "missing_release".into();
        row["languages"] = Value::Null;
        row["voices"] = Value::Null;
        row["downloadBytes"] = Value::Null;
        row
    })
}

pub(super) fn validate(selection: &ProfileSelection) -> Check<()> {
    if selection.resource.is_some() { return Err("resource_unverified"); }
    if selection.target_id.is_some() { return Err("target_missing"); }
    for (key, value) in &selection.session {
        match (key.as_str(), value) {
            ("voice_state_cache_slots", Parameter::Integer(_)) => {}
            ("voice_state_cache_slots", _) => return Err("invalid_parameter"),
            _ => return Err("unknown_session_parameter"),
        }
    }
    for (key, value) in &selection.request {
        match (key.as_str(), value) {
            ("frames_after_eos", Parameter::Signed(-1) | Parameter::Integer(_)) => {}
            ("text_chunk_tokens", Parameter::Integer(n)) if *n > 0 => {}
            ("seed", Parameter::Integer(n)) if u32::try_from(*n).is_ok() => {}
            ("frames_after_eos" | "text_chunk_tokens" | "seed", _) => return Err("invalid_parameter"),
            ("voice_embedding_file", _) => return Err("resource_unverified"),
            _ => return Err("unknown_request_parameter"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots, synthesis};

    fn selection(row: &Value) -> ProfileSelection {
        serde_json::from_value(json!({
            "route_id":row["route_id"], "session":{"voice_state_cache_slots":0},
            "request":{"frames_after_eos":-1,"text_chunk_tokens":50,"seed":4294967295_u32}
        })).unwrap()
    }

    #[test]
    fn candidates_have_distinct_addresses_but_no_voice_grants() {
        let mut rows = vec![crate::components::capabilities::route(
            "audio.cpp", "audio8_tts", "audio8", "tts", Mode::Streaming, false,
        )];
        profiles::describe(&mut rows);
        profiles::describe(&mut rows);
        let mut ids = std::collections::BTreeSet::new();
        for row in rows.iter().filter(|r| r["family"] == "gradium_phonon") {
            assert!(ids.insert(row["route_id"].as_str().unwrap()));
            assert!(!row["model"].as_str().unwrap().contains("_ru_"));
            assert_eq!(row["selection_reason"], "missing_release");
            assert_eq!(row["profile_slug"], "gradium");
            assert_eq!(row["profile_stage"], "tts");
            assert_eq!(row["selectable"], false);
            for key in ["voices", "languages", "release_id", "downloadBytes"] {
                assert_eq!(row.get(key), Some(&Value::Null));
            }
            let profile = selection(row);
            assert_eq!(profiles::resolve(&rows, &profile, None).unwrap_err(), "missing_release");
            assert!(matches!(slots::resolve::<slots::Tts>("gradium", &rows, &profile, None),
                Err("missing_release")));
        }
        assert_eq!(ids.len(), 17);
    }

    #[test]
    fn stale_or_forged_package_never_reaches_audio8() {
        let root = tempfile::tempdir().unwrap();
        let mut rows: Vec<_> = candidates().take(2).collect();
        let profile = selection(&rows[0]);
        let model = rows[0]["model"].as_str().unwrap().to_owned();
        assert_eq!(synthesis::Session::capture(root.path(), root.path(), &model, &profile)
            .unwrap_err(), "missing_release");
        assert_eq!(profile.checked(Some("pocket")), Err("route_changed"));
        rows[0]["release_id"] = "foreign".into();
        rows[0]["running"] = true.into();
        rows[0]["usable"] = true.into();
        assert_eq!(profiles::resolve(&rows, &profile, None).unwrap_err(), "missing_release");
        rows[0]["model"] = rows[1]["model"].clone();
        assert_eq!(profiles::resolve(&rows, &profile, None).unwrap_err(), "route_changed");
        rows[0]["task"] = "asr".into();
        assert!(matches!(slots::resolve::<slots::Tts>("gradium", &rows, &profile, None), Ok(None)));
    }

    #[tokio::test]
    async fn selection_rejects_foreign_release_before_device_planning() {
        use profiles::packages;
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let row = candidates().next().unwrap();
        let wire = json!({
            "route_id": row["route_id"], "release_id": "foreign",
            "request": {"frames_after_eos": -1}, "session": {"voice_state_cache_slots": 4}
        });
        let packages::Input::Route(request) = serde_json::from_value(wire).unwrap() else { panic!() };
        assert_eq!(packages::select(state, request).await.unwrap_err(), "missing_release");
    }

    #[test]
    fn no_external_files_cross_scope_or_unverified_target() {
        let row = candidates().next().unwrap();
        for key in ["noise_file", "export_voice_state_file", "voice_embedding_file"] {
            assert!(serde_json::from_value::<ProfileSelection>(json!({
                "route_id":row["route_id"],"request":{(key):"C:/voice"}
            })).is_err());
        }
        for (key, n) in [("seed", 4294967296), ("frames_after_eos", -2_i64),
            ("text_chunk_tokens", 0), ("voice_state_cache_slots", 1), ("voice_embedding_file", 1)] {
            let mut wire = serde_json::to_value(selection(&row)).unwrap();
            wire["request"][key] = n.into();
            let profile: ProfileSelection = serde_json::from_value(wire).unwrap();
            assert!(profile.checked(None).is_err());
        }
        for card in ["a", "b"] {
            let mut profile = selection(&row);
            profile.target_id = Some(format!("t1-{}", card.repeat(64)));
            assert_eq!(profile.checked(None), Err("target_missing"));
        }
    }
}
