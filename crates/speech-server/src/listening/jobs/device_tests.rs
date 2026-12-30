use super::*;
use crate::engines::models::{self, AsrChoice};

#[test]
fn eng_stream_range_automatic_and_known_language_use_the_same_server_and_independent_helper() {
    let studio = tempfile::tempdir().unwrap();
    let repo = studio.path();
    let root = repo.join("models");
    let project = ListenProject::new("test", "in.wav", "local");
    let settings = json!({"asr_engine":"nemotron","asr_backend":"gpu","langid_backend":"cpu",
        "vad_backend":"cpu","diar_backend":"vulkan"});
    for lang in ["auto", "en"] {
        assert_eq!(picked_engine(&settings, &project, lang), ("nemotron".to_string(), false));
        let choice = models::resolve_asr_choice(repo, &root, &settings);
        assert!(choice.knows(lang));
        let initial = range_asr::route(&choice);
        let AsrChoice::Server { choice, langid_choice, model, .. } = choice else { panic!("unexpected engine") };
        assert_eq!(model.id, acpp::NEMOTRON);
        assert_eq!(choice, "gpu");
        assert_eq!(langid_choice, "cpu");
        let mut changed = settings.clone();
        changed["langid_backend"] = json!("vulkan");
        let next = models::resolve_asr_choice(repo, &root, &changed);
        assert_eq!(range_asr::route(&next), ("gpu", "vulkan", initial.2));
        assert_ne!(range_asr::route(&next), initial);
    }
}

#[test]
fn cancellation_releases_only_the_resolved_diarizer() {
    let studio = tempfile::tempdir().unwrap();
    let repo = studio.path();
    let root = repo.join("models");
    std::fs::create_dir(&root).unwrap();
    let settings = json!({"asr_backend":"cpu","diar_backend":"gpu",
        "device_selection":{"diar_backend":{"backend":"gpu","target":"diar-card","indexed":true}}});
    std::fs::write(root.join("active.json"), settings.to_string()).unwrap();
    let plan = ServerPlan::new(repo, &root, acpp_server::asset::Build::Cuda13, acpp::DIAR,
        acpp::audio_snapshot(repo).unwrap()).unwrap();
    assert_eq!(plan.key(), "diar-card");
    let cancelled = std::cell::Cell::new(false);
    let mut released = Vec::new();
    let result = diarize_under_gate::<_, (), ()>(plan.key(), 0,
        || if cancelled.get() { Err(crate::jobs::CANCELLED.into()) } else { Ok(()) },
        |_| plan.dispatch(|stage| {
            cancelled.set(true);
            Ok((stage.id, stage.key().to_owned()))
        }),
        || panic!("loaded embedder"), |_, _| panic!("ran after cancellation"),
        |server| released.push(server.clone()));
    assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
    assert_eq!(released, [(acpp::DIAR, "diar-card".to_string())]);
    assert!(acpp::try_one_at_a_time(plan.key()).is_some());
}
