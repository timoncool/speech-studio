use super::slots;

pub(super) fn register() -> Vec<slots::Registration> {
    // The two pinned offline routes belong exclusively to tcpp_cohere.
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::super::{describe, resolve, LiveProfile, Parameter, ProfileSelection};
    use super::slots;
    use crate::engines::acpp;
    use acpp_server::Mode;
    use serde_json::{json, Value};

    fn probe(family: &str, model: &str, task: &str, mode: Mode) -> (Value, ProfileSelection) {
        let mut row = json!({
            "engine":"audio.cpp", "family":family, "model":model, "task":task, "mode":mode,
            "planned_backend":"cpu", "backend":"cpu", "running":true, "usable":true,
            "installed":true, "available":true, "release_id":"foreign", "generation":"g1",
            "request_params":["streaming_partial_interval_sec","hotwords","audio_chunk_mode",
                "audio_chunk_duration_sec","audio_chunk_overlap_sec","return_timestamps"]
        });
        describe(std::slice::from_mut(&mut row));
        let choice = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        (row, choice)
    }

    #[test]
    fn eng_routes_cohere_advertised_partial_results_do_not_authorize_a_live_session() {
        for model in ["cohere_transcribe_2_nano_q8_0", "cohere-transcribe-2.0", "cohere-transcribe-2.0-nano"] {
            reject_live(model);
        }
    }

    fn reject_live(model: &str) {
        let (row, choice) = probe("cohere_asr2", model, "asr", Mode::Streaming);
        assert!(row["live_stage"].is_null());
        assert_eq!(row["live_reason"], "missing_contract");
        assert_eq!(row["profile_params"]["request"], json!({}));
        let routes = [row];
        assert!(matches!(LiveProfile::default().handler(&routes, &choice.route_id, "asr"),
            Err(reason) if reason == "missing_contract"));
        assert!(slots::resolve::<slots::Live>("delta_cohere", &routes, &choice, None).unwrap().is_none());
        assert!(slots::resolve::<slots::Live>("tcpp_cohere", &routes, &choice, None).unwrap().is_none());
    }

    #[test]
    fn candidate_weights_do_not_bind_as_recognition_or_alignment() {
        for (family, model) in [("cohere_asr2", "cohere_transcribe_2_q8_0"),
            ("cohere_asr2", "cohere_transcribe_2_nano_q8_0"),
            ("crisperwhisper", "crisperwhisper_2_large_q8_0")] {
            for task in ["asr", "align"] {
                let (row, choice) = probe(family, model, task, Mode::Offline);
                assert_eq!(row["selectable"], false);
                assert!(row["profile_slug"].is_null());
                assert!(choice.checked(None).is_err());
                let routes = [row];
                assert!(resolve(&routes, &choice, None).is_err());
                assert!(slots::resolve::<slots::Asr>("delta_cohere", &routes, &choice, None).unwrap().is_none());
                assert!(slots::resolve::<slots::Align>("delta_cohere", &routes, &choice, None).unwrap().is_none());
            }
        }
    }

    #[test]
    fn turbo_remains_builtin_and_rejects_unverified_window_options() {
        let (row, mut choice) = probe("crisperwhisper", acpp::CRISPERWHISPER, "asr", Mode::Offline);
        assert!(slots::listening(choice.checked(None).unwrap()).is_none());
        let routes = [row];
        let old = resolve(&routes, &choice, None).unwrap();
        for key in ["audio_chunk_duration_sec", "audio_chunk_overlap_sec", "streaming_partial_interval_sec"] {
            choice.request.insert(key.into(), Parameter::Integer(1));
            assert_eq!(resolve(&routes, &choice, None), Err("unknown_request_parameter"));
            choice.request.clear();
        }
        assert_eq!(resolve(&routes, &choice, Some(&old)), Ok(old));
    }

    #[test]
    fn stale_target_or_release_cannot_reuse_a_recognition_snapshot() {
        let (mut row, mut choice) = probe("crisperwhisper", acpp::CRISPERWHISPER, "asr", Mode::Offline);
        choice.target_id = Some("card-b".into());
        assert_eq!(resolve(&[row.clone()], &choice, None), Err("target_missing"));
        row["targets"] = json!([
            {"targetId":"card-a","backend":"cpu","state":"ready"},
            {"targetId":"card-b","backend":"cpu","state":"ready"}
        ]);
        let routes = [row];
        let saved = resolve(&routes, &choice, None).unwrap();
        let mut changed = routes.clone();
        changed[0]["release_id"] = json!("another");
        assert_eq!(resolve(&changed, &choice, Some(&saved)), Err("generation_changed"));
        let mut switched = choice.clone();
        switched.target_id = Some("card-a".into());
        assert_eq!(resolve(&routes, &switched, Some(&saved)), Err("generation_changed"));
        assert_eq!(resolve(&routes, &choice, Some(&saved)), Ok(saved));
    }
}
