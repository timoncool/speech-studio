use super::slots::Registration;
use acpp_server::Mode;
use serde_json::{json, Value};

const MODEL: &str = "pocket-tts-ru";

pub(super) fn register() -> Vec<Registration> {
    // A registration also authorizes a package adapter. The tokenizer.model contract
    // does not cover the Russian tokenizer.json, config.json and default voice.
    Vec::new()
}

pub(super) fn candidate() -> Value {
    let mut row = crate::components::capabilities::route(
        "audio.cpp", "pocket_tts", MODEL, "tts", Mode::Offline, false,
    );
    row["reason"] = "artifact_missing".into();
    row["targets"] = json!([]);
    row["languages"] = Value::Null;
    row["profile_params"] = json!({"session": {}, "request": {}});
    row
}

pub(super) fn matches(row: &Value) -> bool {
    row["engine"] == "audio.cpp" && row["family"] == "pocket_tts" && row["model"] == MODEL
        && row["task"] == "tts" && row["mode"] == json!(Mode::Offline)
}

pub(super) fn reason(row: &Value) -> &'static str {
    if row["release_id"].is_null() { "missing_release" } else { "unavailable" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots, synthesis, ProfileSelection};

    fn selection(row: &Value) -> ProfileSelection {
        serde_json::from_value(json!({"route_id": profiles::route_id(row)})).unwrap()
    }

    #[test]
    fn capabilities_report_no_release_without_claiming_a_language_or_device() {
        let mut routes = vec![crate::components::capabilities::route(
            "audio.cpp", "audio8_tts", "audio8", "tts", Mode::Streaming, false,
        )];
        profiles::describe(routes.as_mut_slice());
        let neighbor = routes[0].clone();
        profiles::describe(&mut routes);
        profiles::describe(&mut routes);
        assert_eq!(routes[0], neighbor);
        let pocket_index = routes.iter().position(|row| matches(row)).expect("pocket candidate");
        let row = &routes[pocket_index];
        assert!(matches(row));
        assert_eq!(row["selectable"], false);
        assert_eq!(row["selection_reason"], "missing_release");
        for key in ["release_id", "languages", "actual_device", "profile_slug", "profile_stage"] {
            assert!(row[key].is_null(), "{key}");
        }
        assert_eq!(profiles::resolve(&routes, &selection(row), None).unwrap_err(), "missing_release");
        let root = tempfile::tempdir().unwrap();
        let mut caps = json!({"schema":1, "routes":routes});
        profiles::packages::publish(root.path(), root.path(), &mut caps);
        assert_eq!(caps["routes"][pocket_index]["packages"], json!([]));
        assert_eq!(caps["routes"][pocket_index]["selectable"], false);
    }

    #[test]
    fn saved_or_injected_selection_cannot_reach_audio8() {
        let root = tempfile::tempdir().unwrap();
        let mut choice = selection(&candidate());
        assert!(choice.checked(Some(MODEL)).is_ok());
        let capture = |engine, choice: &ProfileSelection| {
            synthesis::Session::capture(root.path(), root.path(), engine, choice).unwrap_err()
        };
        assert_eq!(capture(MODEL, &choice), "missing_release");
        assert_eq!(capture("audio8", &choice), "route_changed");
        choice.target_id = Some("invalid".into());
        assert_eq!(capture(MODEL, &choice), "target_missing");
        choice.target_id = None;
        choice.request.insert("seed".into(), profiles::Parameter::Integer(1));
        assert_eq!(capture(MODEL, &choice), "unknown_request_parameter");
        assert!(serde_json::from_value::<profiles::packages::Input>(json!({
            "route_id":choice.route_id, "release_id":"other", "request":{"voice_embedding_file":"file"}
        })).is_err());
    }

    #[tokio::test]
    async fn voice_selection_cannot_apply_the_candidate_to_a_builtin_engine() {
        use axum::{extract::State, Json};
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let choice = selection(&candidate());
        let params = crate::engines::tts_host::Params {
            model_profile: Some(choice),
            ..Default::default()
        };
        let voice = serde_json::from_value(json!({"engine":"audio8", "params":params})).unwrap();
        let response = crate::speech::talk::voice_set(State(state.clone()), Default::default(), Json(voice)).await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
        assert!(!state.workspace.join(".talk-voice.json").exists());
    }

    #[test]
    fn a_live_foreign_release_or_a_different_stage_cannot_bind() {
        for (family, task, release) in [
            ("pocket_tts", "tts", "pocket_tts_english_q8_0"),
            ("pocket_tts_small", "tts", "english-18m"),
            ("pocket_tts", "clon", "pocket_tts_french_q8_0"),
            ("gradium", "tts", "other"),
        ] {
            let mut row = json!({
                "engine":"audio.cpp", "model":MODEL, "family":family, "task":task, "mode":Mode::Offline,
                "release_id":release, "generation":"first", "running":true, "installed":true,
                "available":true, "usable":true, "backend":"cpu", "planned_backend":"cpu",
                "profile_slug":"pocket", "profile_stage":"tts"
            });
            profiles::describe(std::slice::from_mut(&mut row));
            assert_eq!(row["selectable"], false);
            assert!(row["profile_slug"].is_null());
            let choice = selection(&row);
            let rows = [row];
            let reason = profiles::resolve(&rows, &choice, None).unwrap_err();
            assert_eq!(reason, if matches(&rows[0]) { "unavailable" } else { "unsupported_mode" });
            assert!(slots::resolve::<slots::Tts>("pocket", &rows, &choice, None).unwrap().is_none());
        }
    }
}
