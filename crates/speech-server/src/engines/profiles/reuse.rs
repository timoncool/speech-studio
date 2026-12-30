use super::{slots::{Check, Handler, Registration, Route, Unit}, Parameter, ProfileSelection};
use acpp_server::Mode;
use serde_json::Value;

const FAMILY: &str = "realtime_reuse";
const MODEL: &str = "realtime_reuse_f32";

pub(super) fn add_candidate(rows: &mut Vec<Value>) {
    if !rows.iter().any(|row| row["engine"] == "audio.cpp" && row["family"] == FAMILY
        && row["model"] == MODEL && row["task"] == "live" && row["mode"] == "streaming")
    {
        rows.push(crate::components::capabilities::route(
            "audio.cpp", FAMILY, MODEL, "live", Mode::Streaming, false,
        ));
    }
}

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: FAMILY, model: MODEL, task: "live", mode: Mode::Streaming },
        unit: Unit::Unavailable,
        protocol: "",
        abi: "",
        verify: |_| Err("missing_contract"),
        handler: Handler::Live(|_, cancelled| {
            Err(if cancelled() { "cancelled" } else { "missing_contract" })
        }),
    }]
}

pub(super) fn settings(selection: &ProfileSelection) -> Check<(u64, u64)> {
    if selection.resource.is_some() || selection.target_id.is_some() {
        return Err("route_changed");
    }
    if !selection.request.is_empty() {
        return Err("invalid_parameter");
    }
    let mut layer = 8;
    let mut frames = 0;
    for (key, value) in &selection.session {
        match (key.as_str(), value) {
            ("exit_layer", Parameter::Integer(n @ 3..=12)) => layer = *n,
            ("lookahead_frames", Parameter::Integer(n @ 0..=2)) => frames = *n,
            _ => return Err("invalid_parameter"),
        }
    }
    Ok((layer, frames))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{describe, resolve, LiveProfile};
    use crate::listening::process::validate_profile;
    use serde_json::json;
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use super::super::slots::{self, CleanupDelay};

    fn inventory() -> Vec<Value> {
        let mut rows = vec![crate::components::capabilities::route(
            "audio.cpp", "gigaam_asr", "gigaam-v4-live", "asr", Mode::Streaming, false,
        )];
        describe(&mut rows);
        describe(&mut rows);
        assert_eq!(rows.iter().filter(|r| r["model"] == MODEL).count(), 1);
        assert_eq!(rows[0]["task"], "asr");
        rows
    }

    #[test]
    fn all_session_pairs_reach_the_unavailable_live_boundary_only() {
        let dir = tempfile::tempdir().unwrap();
        let rows = inventory();
        let row = rows.iter().find(|r| r["model"] == MODEL).unwrap();
        assert_eq!(row["live_stage"], Value::Null);
        assert_eq!(row["live_reason"], "missing_contract");
        assert_eq!(row["selection_reason"], "missing_contract");
        assert_eq!(row["packages"], json!([]));
        assert_eq!(row["selectable"], false);
        let id = row["route_id"].as_str().unwrap();
        for layer in 3..=12 {
            for frames in 0..=2 {
                let payload = json!({"route_id": id, "request": {},
                    "session":{"exit_layer":layer, "lookahead_frames":frames}});
                let profile: LiveProfile = serde_json::from_value(json!({
                    "cleanup":id, "settings":{"live":payload}
                })).unwrap();
                let selection = &profile.settings["live"];
                assert_eq!(serde_json::to_value(selection).unwrap(), payload);
                assert_eq!(settings(selection), Ok((layer, frames)));
                assert_eq!(resolve(&rows, selection, None).err(), Some("missing_contract"));
                assert_eq!(slots::resolve::<slots::Live>("reuse", &rows, selection, None).err(), Some("missing_contract"));
                assert!(slots::resolve::<slots::Asr>("reuse", &rows, selection, None).unwrap().is_none());
                assert_eq!(validate_profile(dir.path(), dir.path(), "auto", &profile, &rows)
                    .err().as_deref(), Some("missing_contract"));
            }
        }
        let default: LiveProfile = serde_json::from_value(json!({"cleanup":"default"})).unwrap();
        assert!(validate_profile(dir.path(), dir.path(), "auto", &default, &rows).unwrap().is_none());
    }

    #[tokio::test]
    async fn agent_cannot_open_the_microphone_with_a_cleanup_selection() {
        use axum::{extract::State, http::{HeaderMap, StatusCode}, Json};
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap();
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let rows = inventory();
        let row = rows.iter().find(|r| r["model"] == MODEL).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-speech-agent", "1".parse().unwrap());
        assert!(crate::app::agent::by_agent(&headers));
        let response = crate::speech::talk::listen_start(State(crate::AppState::new(root.path())), headers,
            Some(Json(json!({"live_profile":{"cleanup":row["route_id"]}})))).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(response.into_body(), 8192).await.unwrap();
        assert!(std::str::from_utf8(&body).unwrap().contains("mic_off"));
    }

    #[test]
    fn delayed_pcm_keeps_the_source_clock_and_final_fragment() {
        let rows = inventory();
        let row = rows.iter().find(|r| r["model"] == MODEL).unwrap();
        for rate in [8_000u32, 16_000, 44_100, 48_000] {
            for (layer, frames) in (3..=12).flat_map(|layer| (0..=2).map(move |frames| (layer, frames))) {
                let selection = serde_json::from_value(json!({
                    "route_id":row["route_id"], "session":{"exit_layer":layer, "lookahead_frames":frames}
                })).unwrap();
                let (layer, frames) = settings(&selection).unwrap();
                let lag = frames as usize * rate as usize / 50;
                let source: Vec<f32> = (0..rate as usize / 7 + 1).map(|n| n as f32 / rate as f32).collect();
                let owner = Arc::new(AtomicBool::new(false));
                let mut delay = CleanupDelay::default();
                let (mut pending, mut guarded) = (Vec::new(), Vec::new());
                let mut read = 0;
                for size in [1, 47, 319, 13, 581, layer as usize, source.len() - 980, 23] {
                    let end = (read + size).min(source.len());
                    let output = source[pending.len()..end.saturating_sub(lag)].to_vec();
                    delay.append(&owner, rate, &source[read..end], output, &mut pending, &mut guarded).unwrap();
                    read = end;
                    assert_eq!(guarded, pending);
                }
                let tail = source[pending.len()..].to_vec();
                assert_eq!(read, source.len());
                assert_eq!(tail.len(), lag);
                delay.finish(&owner, rate, tail, &mut pending, &mut guarded).unwrap();
                assert_eq!(pending, source);
                assert_eq!(guarded, source);
            }
        }
    }

    #[test]
    fn muted_frames_and_cancelled_sessions_do_not_leak() {
        let old = Arc::new(AtomicBool::new(false));
        let next = Arc::new(AtomicBool::new(false));
        let mut delay = CleanupDelay::default();
        let (mut pending, mut guarded) = (vec![], vec![]);
        delay.append(&old, 16_000, &[0.5], vec![], &mut pending, &mut guarded).unwrap();
        delay.append(&old, 16_000, &[0.0, 0.0], vec![0.4], &mut pending, &mut guarded).unwrap();
        assert_eq!(pending, [0.4]);
        assert_eq!(delay.finish(&old, 16_000, vec![0.1], &mut pending, &mut guarded), Err("invalid_frame"));
        assert_eq!(delay.finish(&old, 48_000, vec![0.1; 2], &mut pending, &mut guarded), Err("invalid_frame"));
        assert_eq!(delay.finish(&next, 16_000, vec![0.1; 2], &mut pending, &mut guarded), Err("invalid_frame"));
        old.store(true, Ordering::Release);
        assert_eq!(delay.finish(&old, 16_000, vec![0.1; 2], &mut pending, &mut guarded), Err("cancelled"));
        let mut queue = std::collections::VecDeque::new();
        delay.reclaim(&mut queue);
        delay.reclaim(&mut queue);
        let carried = queue.pop_front().unwrap();
        assert_eq!(carried, [0.0; 2]);
        assert!(queue.is_empty());
        delay.append(&next, 16_000, &carried, vec![], &mut pending, &mut guarded).unwrap();
        delay.append(&next, 16_000, &[0.6], vec![0.1; 2], &mut pending, &mut guarded).unwrap();
        delay.finish(&next, 16_000, vec![0.3], &mut pending, &mut guarded).unwrap();
        assert_eq!(pending, [0.4, 0.0, 0.0, 0.3]);
        assert_eq!(guarded, [0.5, 0.0, 0.0, 0.6]);
    }

    #[test]
    fn no_request_overrides_or_unverified_identity() {
        let mut rows = inventory();
        let row = rows.iter_mut().find(|r| r["model"] == MODEL).unwrap();
        let id = row["route_id"].clone();
        for session in [json!({"exit_layer":2}), json!({"exit_layer":13}), json!({"exit_layer":true}),
            json!({"lookahead_frames":3}), json!({"weight_type":1})] {
            let selection = serde_json::from_value(json!({"route_id":id, "session":session})).unwrap();
            assert_eq!(resolve(std::slice::from_ref(row), &selection, None).err(), Some("invalid_parameter"));
        }
        for field in [json!({"exit_layer":3.5}), json!({"lookahead_frames":-1}), json!({"url":"file:///x"})] {
            assert!(serde_json::from_value::<ProfileSelection>(json!({"route_id":id,"session":field})).is_err());
        }
        let selection = serde_json::from_value(json!({"route_id":id,"request":{"exit_layer":8}})).unwrap();
        assert_eq!(resolve(&rows, &selection, None).err(), Some("invalid_parameter"));
        let mut selected: ProfileSelection = serde_json::from_value(json!({"route_id":id})).unwrap();
        assert_eq!(settings(&selected), Ok((8, 0)));
        selected.target_id = Some("other".into());
        assert_eq!(resolve(&rows, &selected, None).err(), Some("route_changed"));
        selected.target_id = None;
        let row = rows.iter_mut().find(|r| r["model"] == MODEL).unwrap();
        row["release_id"] = json!("foreign");
        row["running"] = true.into();
        row["usable"] = true.into();
        row["installed"] = true.into();
        row["packages"] = json!([{"release_id":"foreign","selected":true}]);
        assert_eq!(resolve(&rows, &selected, None).err(), Some("missing_contract"));
        describe(&mut rows);
        let row = rows.iter().find(|r| r["model"] == MODEL).unwrap();
        assert!(row["release_id"].is_null() && row["running"] == false && row["usable"] == false);
        let profile = LiveProfile::default();
        assert_eq!(profile.handler(&rows, id.as_str().unwrap(), "asr").err().as_deref(), Some("unsupported_mode"));
        let mut stale = row.clone();
        stale["planned_backend"] = json!("cpu");
        assert_eq!(resolve(&[stale], &selected, None).err(), Some("route_changed"));
    }
}
