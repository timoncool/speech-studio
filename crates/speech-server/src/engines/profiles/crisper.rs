use super::slots::{Handler, Registration, Route, Unit};
use acpp_server::Mode;

const TURBO: &str = "crisperwhisper_2_turbo_q8_0";
const NYRA: &str = "nyra_forced_aligner_q8_0";
const MISSING: &str = "missing_release";

pub(super) fn register() -> Vec<Registration> {
    vec![
        Registration {
            route: Route {
                engine: "audio.cpp", family: "crisperwhisper", model: TURBO,
                task: "asr", mode: Mode::Offline,
            },
            unit: Unit::Unavailable,
            protocol: "",
            abi: "",
            verify: |_| Err(MISSING),
            handler: Handler::Asr(|_, _| Err(MISSING)),
        },
        Registration {
            route: Route {
                engine: "audio.cpp", family: "nyra_forced_aligner", model: NYRA,
                task: "align", mode: Mode::Offline,
            },
            unit: Unit::Unavailable,
            protocol: "",
            abi: "",
            verify: |_| Err(MISSING),
            handler: Handler::Align(|_, _| Err(MISSING)),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots, ProfileSelection};
    use serde_json::{json, Value};

    #[test]
    fn inventory_separates_loaders_without_changing_existing_whisper() {
        let legacy = crate::components::capabilities::route("audio.cpp", "crisperwhisper",
            crate::engines::acpp::CRISPERWHISPER, "asr", Mode::Offline, true);
        let mut baseline = [legacy.clone()];
        profiles::describe(&mut baseline);
        let mut rows = vec![legacy];
        profiles::describe(&mut rows);
        profiles::describe(&mut rows);
        let listings = rows.iter()
            .filter(|row| matches!(slots::listening(row), Some(("crisper", Unit::Unavailable))))
            .count();
        assert_eq!(listings, 2);
        let distinct: std::collections::BTreeSet<_> = rows.iter()
            .map(|row| row["route_id"].as_str().unwrap().to_owned()).collect();
        assert_eq!(distinct.len(), rows.len(), "describe must not duplicate routes: {:?}",
            rows.iter().map(|r| r["model"].clone()).collect::<Vec<_>>());
        assert_eq!(rows.iter().filter(|row| profiles::rvc::matches(row)).count(), 1);
        assert_eq!(rows[0], baseline[0]);
        let turbo = rows.iter().find(|row| row["model"] == TURBO).unwrap();
        let nyra = rows.iter().find(|row| row["model"] == NYRA).unwrap();
        assert_ne!(turbo["route_id"], nyra["route_id"]);
        for (row, model, task) in [(turbo, TURBO, "asr"), (nyra, NYRA, "align")] {
            assert_eq!(row["model"], model);
            assert_eq!(row["task"], task);
            assert!(matches!(slots::listening(row), Some(("crisper", Unit::Unavailable))));
            assert!(slots::package(row).is_none());
            assert_eq!(row["packages"], json!([]));
            for key in ["release_id", "generation", "files", "profile_params", "capabilities", "plannedTargetId"] {
                assert_eq!(row.get(key), Some(&Value::Null));
            }
            assert_eq!(row["selectable"], false);
            assert_eq!(row["selection_reason"], MISSING);
            let selection: ProfileSelection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
            assert_eq!(profiles::resolve(&rows, &selection, None), Err(MISSING));
            let mut project = crate::listening::ListenProject::default();
            project.settings.profiles = Some(serde_json::from_value(json!({(task): selection})).unwrap());
            assert_eq!(project.settings.profiles.unwrap().validate().unwrap_err(),
                format!("{task}: unsupported ({MISSING})"));
        }
    }

    #[test]
    fn a_foreign_release_and_target_cannot_authorize_either_stage() {
        let mut rows = Vec::new();
        slots::add_unavailable_listening(&mut rows);
        rows.retain(|row| matches!(slots::listening(row), Some(("crisper", Unit::Unavailable))));
        assert_eq!(rows.len(), 2);
        for row in &mut rows {
            row["route_id"] = profiles::route_id(row).into();
            for key in ["running", "installed", "usable", "available", "selectable"] {
                row[key] = true.into();
            }
            row["release_id"] = "crisperwhisper-turbo".into();
            row["files"] = json!(["model.safetensors"]);
            row["plannedTargetId"] = "card-b".into();
        }
        for (index, row) in rows.iter().enumerate() {
            let selection = serde_json::from_value(json!({
                "route_id":row["route_id"], "targetId":"card-a", "request":{"return_timestamps":true}
            })).unwrap();
            let asr = slots::resolve::<slots::Asr>("crisper", &rows, &selection, None);
            let align = slots::resolve::<slots::Align>("crisper", &rows, &selection, None);
            assert_eq!(asr.err(), Some(if index == 0 { MISSING } else { "route_changed" }));
            assert_eq!(align.err(), Some(if index == 1 { MISSING } else { "route_changed" }));
            assert!(slots::resolve::<slots::Live>("crisper", &rows, &selection, None).unwrap().is_none());
        }
        profiles::describe(rows.as_mut_slice());
        for row in rows {
            assert_eq!(row["running"], false);
            assert_eq!(row["installed"], false);
            assert_eq!(row["release_id"], Value::Null);
            assert_eq!(row["selection_reason"], MISSING);
        }
    }
}
