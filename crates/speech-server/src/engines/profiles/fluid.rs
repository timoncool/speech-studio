use super::{slots::{Check, Handler, Registration, Route, Unit}, ProfileSelection};
use acpp_server::Mode;
use serde_json::Value;

const VERBATIM: &str = "fluid_speech_pro_q8_0";
const CLEAN: &str = "fluid_speech_pro_clean_q8_0";

pub(super) fn register() -> Vec<Registration> {
    let mut registrations = Vec::new();
    for model in [VERBATIM, CLEAN] {
        for mode in [Mode::Offline, Mode::Streaming] {
            let handler = if mode == Mode::Offline {
                Handler::Asr(|_, _| Err("missing_contract"))
            } else {
                Handler::Live(|_, _| Err("missing_contract"))
            };
            registrations.push(Registration {
                route: Route { engine: "audio.cpp", family: "fluid_speech", model, task: "asr", mode },
                unit: Unit::Unavailable,
                protocol: "",
                abi: "",
                verify: |_| Err("missing_release"),
                handler,
            });
        }
    }
    registrations
}

pub(super) fn validate(selection: &ProfileSelection, row: &Value) -> Check<()> {
    if selection.resource.is_some() || !selection.request.is_empty() || !selection.session.is_empty() {
        return Err("missing_contract");
    }
    if let Some(target) = &selection.target_id {
        if row["requestedTargetId"].as_str() != Some(target.as_str()) {
            return Err("target_missing");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots};
    use serde_json::json;

    fn inventory() -> Vec<Value> {
        let mut rows = Vec::new();
        slots::add_unavailable_listening(&mut rows);
        profiles::describe(&mut rows);
        rows.retain(|row| row["family"] == "fluid_speech");
        assert_eq!(rows.len(), 4);
        rows
    }

    #[test]
    fn packages_have_separate_addresses_but_no_verified_release() {
        let rows = inventory();
        let mut ids = std::collections::BTreeSet::new();
        for row in &rows {
            assert!(ids.insert(profiles::route_id(row)));
            assert_eq!(row["profile_slug"], "fluid");
            assert_eq!(row["selection_reason"], "missing_release");
            assert_eq!(row["selectable"], false);
            assert_eq!(row["packages"], json!([]));
            for key in ["release_id", "generation", "capabilities", "profile_params"] {
                assert!(row[key].is_null());
            }
            let selection: ProfileSelection = serde_json::from_value(json!({
                "route_id": row["route_id"], "session": {}, "request": {}
            })).unwrap();
            let offline = row["mode"] == "offline";
            assert_eq!(row["profile_stage"], if offline { "asr" } else { "live" });
            let asr = slots::resolve::<slots::Asr>("fluid", &rows, &selection, None);
            let live = slots::resolve::<slots::Live>("fluid", &rows, &selection, None);
            if offline {
                assert!(matches!(asr, Err("missing_release")));
                assert!(matches!(live, Ok(None)));
                assert_eq!(selection.checked(None).err(), Some("missing_release"));
            } else {
                assert!(matches!(live, Err("missing_release")));
                assert!(matches!(asr, Ok(None)));
                assert!(row["live_stage"].is_null());
            }
        }
    }

    #[test]
    fn reject_foreign_release_stale_package_target_and_unverified_options() {
        let mut rows = inventory();
        let mut selection: ProfileSelection = serde_json::from_value(json!({
            "route_id": rows[0]["route_id"], "session": {}, "request": {}
        })).unwrap();
        rows[0]["release_id"] = json!("foreign");
        rows[0]["usable"] = json!(true);
        assert_eq!(profiles::resolve(&rows, &selection, None).err(), Some("missing_release"));
        selection.target_id = Some("other".into());
        assert_eq!(profiles::resolve(&rows, &selection, None).err(), Some("target_missing"));
        selection.target_id = None;
        for request in [json!({"clean":true}), json!({"audio_chunk_mode":"vad"}),
            json!({"return_timestamps":true}), json!({"keep_language_tags":true})] {
            selection.request = serde_json::from_value(request).unwrap();
            assert_eq!(profiles::resolve(&rows, &selection, None).err(), Some("missing_contract"));
        }
        selection.request.clear();
        rows[0]["model"] = json!(if rows[0]["model"] == CLEAN { VERBATIM } else { CLEAN });
        assert_eq!(profiles::resolve(&rows, &selection, None).err(), Some("route_changed"));
    }
}
