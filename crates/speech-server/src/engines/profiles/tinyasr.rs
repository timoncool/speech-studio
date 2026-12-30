use super::slots::{self, Asr, Cancel, Check, Recognition, Transcript};
use super::ProfileSnapshot;
use crate::app::component_sessions::{tinyasr as pack, Lease};
use crate::engines::tinyasr::{File10, FILE_LANGUAGES};
use serde_json::Value;
use std::sync::Arc;

pub(super) fn register() -> Vec<slots::Registration> {
    vec![slots::Registration {
        route: slots::Route {
            engine: "tinyasr",
            family: "tinyasr",
            model: pack::FILE_MODEL,
            task: "asr",
            mode: acpp_server::Mode::Offline,
        },
        unit: slots::Unit::Unpackaged,
        protocol: "tinyasr",
        abi: "10",
        verify,
        handler: slots::Handler::Asr(plan),
    }]
}

fn verify(row: &Value) -> Check<()> {
    if row["backend"] != "cpu" || row["planned_backend"] != "cpu" || row["variant"] != "cpu"
        || !(row["requested_backend"].is_null() || row["requested_backend"] == "cpu"
            || row["requested_backend"] == "auto")
    {
        return Err("backend_conflict");
    }
    if let Some(targets) = row.get("targets") {
        let id = row["plannedTargetId"].as_str().filter(|id| !id.is_empty()).ok_or("target_missing")?;
        let mut matches = targets.as_array().ok_or("target_missing")?.iter().filter(|t| t["targetId"] == id);
        let target = matches.next().ok_or("target_missing")?;
        if matches.next().is_some() || target["kind"] != "cpu" || target["backend"] != "cpu" {
            return Err("target_conflict");
        }
        if !target["requiredBytes"].is_null() {
            let required = target["requiredBytes"].as_u64().ok_or("memory_unknown")?;
            let available = target["availableBytes"].as_u64().ok_or("memory_unknown")?;
            if required > available { return Err("insufficient_ram"); }
        }
    } else if !row["plannedTargetId"].is_null() || !row["requestedTargetId"].is_null() {
        return Err("target_missing");
    }
    let release = row["release_id"].as_str().ok_or("missing_release")?;
    let generation = row["generation"].as_str().ok_or("identity_unknown")?;
    approved_lease(release, generation).map(drop)
}

fn approved_lease(release: &str, generation: &str) -> Check<Arc<Lease>> {
    if !crate::engines::tinyasr::file_contract_verified() { return Err(pack::file_reason()); }
    let snapshot = crate::jobs::current_components().ok_or("missing_contract")?;
    let lease = snapshot.acquire(pack::FILE_MODEL).map_err(|_| "missing_release")?;
    pack::file_approval(&lease, release, generation).map_err(|_| "generation_changed")?;
    Ok(lease)
}

struct Offline {
    lease: Arc<Lease>,
    release: String,
}

fn plan(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn slots::Session<Asr>>> {
    if cancelled() { return Err("cancelled"); }
    let release = profile.binding[0].as_str().ok_or("missing_release")?;
    let generation = profile.binding[3].as_str().ok_or("identity_unknown")?;
    let lease = approved_lease(release, generation)?;
    Ok(Box::new(Offline { lease, release: release.into() }))
}

impl slots::Session<Asr> for Offline {
    fn process(&mut self, input: Recognition, cancelled: Cancel<'_>) -> Check<Transcript> {
        validate(&input, cancelled)?;
        let mut runtime = pack::open_file_model(&self.lease, &self.release)
            .map_err(|error| {
                tracing::error!("TinyASR: {error:#}");
                "unavailable"
            })?;
        recognize_file(&input, cancelled, |language| runtime.file(language))
    }
}

fn validate(input: &Recognition, cancelled: Cancel<'_>) -> Check<()> {
    if cancelled() { return Err("cancelled"); }
    if !FILE_LANGUAGES.contains(&input.language.as_str()) { return Err("invalid_language"); }
    if input.prompt.is_some() { return Err("unsupported_parameter"); }
    Ok(())
}

fn recognize_file<'a>(
    input: &Recognition, cancelled: Cancel<'_>,
    open: impl FnOnce(&str) -> Check<Box<dyn File10 + 'a>>,
) -> Check<Transcript> {
    if cancelled() { return Err("cancelled"); }
    let mut file = open(&input.language)?;
    let result = transcribe(&input.wav, file.as_mut(), cancelled)?;
    drop(file);
    if cancelled() { return Err("cancelled"); }
    Ok(result)
}

fn transcribe(path: &std::path::Path, file: &mut dyn File10, cancelled: Cancel<'_>) -> Check<Transcript> {
    let segments = file.transcribe(path, cancelled)?;
    Ok(Transcript { segments, detected_language: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::capabilities::tinyasr_candidate;
    use crate::engines::tinyasr::FileEvent;
    use crate::engines::profiles::{self, ProfileSelection};
    use serde_json::json;

    #[test]
    fn resolver_refuses_unreleased_files_and_live() {
        let mut routes = [tinyasr_candidate()];
        profiles::describe(&mut routes);
        let row = &routes[0];
        assert_eq!(slots::listening(row).unwrap().0, "tinyasr");
        assert_eq!(row["selection_reason"], "missing_release");
        assert_eq!(row["selectable"], false);
        assert!(row["backend"].is_null() && row["release_id"].is_null());
        let selection: ProfileSelection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        assert!(selection.checked(None).is_ok());
        assert!(matches!(slots::resolve::<Asr>("tinyasr", &routes, &selection, None), Err("missing_release")));
        assert!(slots::resolve::<slots::Live>("tinyasr", &routes, &selection, None).unwrap().is_none());

        let row = &mut routes[0];
        for key in ["installed", "available", "running", "usable"] { row[key] = true.into(); }
        row["reason"] = Value::Null;
        row["backend"] = "cpu".into();
        row["protocol"] = "tinyasr".into();
        row["abi"] = "10".into();
        row["release_id"] = "foreign".into();
        assert!(matches!(slots::resolve::<Asr>("tinyasr", &routes, &selection, None), Err("packages_absent")));
        let mut other = selection.clone();
        other.target_id = Some("foreign".into());
        assert!(matches!(slots::resolve::<Asr>("tinyasr", &routes, &other, None), Err("target_missing")));
        routes[0]["task"] = "vad".into();
        assert!(slots::listening(&routes[0]).is_none());
        assert!(slots::resolve::<Asr>("tinyasr", &routes, &selection, None).is_err());
    }

    #[test]
    fn listening_project_retains_the_route_but_never_runs_an_unapproved_release() {
        use crate::listening::ListenProject;

        let mut rows = [tinyasr_candidate()];
        profiles::describe(&mut rows);
        let mut payload = json!(ListenProject::new("test", "recording.wav", "test"));
        payload["settings"]["lang"] = json!("uk");
        let selected = json!({"route_id":rows[0]["route_id"], "session":{}, "request":{}});
        payload["settings"]["profiles"] = json!({"asr":selected});
        let project: ListenProject = serde_json::from_value(payload.clone()).unwrap();
        project.validate().unwrap();
        assert_eq!(json!(project)["settings"]["profiles"]["asr"], selected);
        let asr = project.settings.profiles.unwrap().asr.unwrap();
        assert!(matches!(profiles::resolve(&rows, &asr, None), Err("missing_release")));
        for invalid in [
            json!({"vad":selected}),
            json!({"asr":{"route_id":asr.route_id,"request":{"return_timestamps":true}}}),
            json!({"asr":{"route_id":asr.route_id,"session":{"seed":1}}}),
        ] {
            payload["settings"]["profiles"] = invalid;
            let project: ListenProject = serde_json::from_value(payload.clone()).unwrap();
            assert!(project.validate().is_err());
        }
    }

    #[test]
    fn cpu_only_and_no_implicit_target_or_memory_fallback() {
        let mut row = tinyasr_candidate();
        row["backend"] = json!("cpu");
        row["variant"] = json!("cpu");
        row["release_id"] = json!("foreign");
        row["generation"] = json!("other");
        assert_eq!(verify(&row), Err("missing_release"));
        row["requested_backend"] = json!("gpu");
        assert_eq!(verify(&row), Err("backend_conflict"));
        row["requested_backend"] = json!("cpu");
        row["plannedTargetId"] = json!("second");
        assert_eq!(verify(&row), Err("target_missing"));
        row["targets"] = json!([
            {"targetId":"first","kind":"cpu","backend":"cpu"},
            {"targetId":"second","kind":"gpu","backend":"cpu","requiredBytes":16}
        ]);
        assert_eq!(verify(&row), Err("target_conflict"));
        row["targets"][1]["kind"] = json!("cpu");
        assert_eq!(verify(&row), Err("memory_unknown"));
        row["targets"][1]["availableBytes"] = json!(15);
        assert_eq!(verify(&row), Err("insufficient_ram"));
        row["targets"][1]["availableBytes"] = json!(16);
        assert_eq!(verify(&row), Err("missing_release"));
    }

    #[test]
    fn one_explicit_language_and_no_prompt() {
        for language in ["ru", "uk", "en", "", "auto", "en,ru", "fr", "ru\0"] {
            let mut input = Recognition { language: language.into(), wav: "file.wav".into(), prompt: None };
            assert_eq!(validate(&input, &|| false).is_ok(), matches!(language, "ru" | "uk" | "en"));
            input.prompt = Some("prompt".into());
            assert!(validate(&input, &|| false).is_err());
        }
    }

    fn wav(samples: usize) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let mut writer = hound::WavWriter::new(file.as_file_mut(), hound::WavSpec {
            channels: 1, sample_rate: 16_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
        }).unwrap();
        for _ in 0..samples { writer.write_sample(-16384i16).unwrap(); }
        writer.finalize().unwrap();
        file
    }

    #[derive(Default)]
    struct Boundary {
        position: usize,
        pending: bool,
        progress_pending: bool,
        finished: bool,
        fail: bool,
        tail: std::collections::VecDeque<Check<FileEvent>>,
        pushed: Option<Arc<std::sync::atomic::AtomicBool>>,
    }

    impl File10 for Boundary {
        fn file_push(&mut self, samples: &[f32]) -> Check<()> {
            assert!(!self.finished && !self.pending && !self.progress_pending);
            assert!((1..=16_000).contains(&samples.len()));
            assert!(samples.iter().all(|&value| value == -0.5));
            self.position += samples.len();
            if let Some(pushed) = &self.pushed {
                pushed.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.progress_pending = true;
            self.pending = true;
            Ok(())
        }

        fn file_next(&mut self) -> Check<Option<FileEvent>> {
            if std::mem::take(&mut self.progress_pending) {
                return Ok(Some(FileEvent::Progress(self.position)));
            }
            if !std::mem::take(&mut self.pending) {
                return if self.finished { self.tail.pop_front().transpose() } else { Ok(None) };
            }
            if self.fail { return Err("chunk_error"); }
            if !self.finished || self.position == 0 { return Ok(None); }
            Ok(Some(FileEvent::FullContext(dub_asr::Segment {
                start: 0.125, end: 0.875, text: "Привіт, світе!".into(), words: vec![],
            })))
        }

        fn file_finish(&mut self) -> Check<()> {
            assert!(!self.pending && !self.finished && !self.progress_pending);
            self.finished = true;
            self.progress_pending = true;
            self.pending = true;
            Ok(())
        }
    }

    #[test]
    fn file_handles_are_released_on_cancellation_and_failure_before_the_next_language() {
        let audio = wav(16_001);
        use std::sync::atomic::{AtomicBool, Ordering};
        for (language, failure) in [
            ("ru", None), ("uk", Some("cancelled")), ("en", Some("chunk_error")), ("uk", None),
        ] {
            let input = Recognition { wav: audio.path().into(), language: language.into(), prompt: None };
            let pushed = Arc::new(AtomicBool::new(false));
            let cancelled = || failure == Some("cancelled") && pushed.load(Ordering::Relaxed);
            let result = recognize_file(&input, &cancelled, |requested| {
                assert_eq!(requested, language);
                Ok(Box::new(Boundary {
                    fail: failure == Some("chunk_error"),
                    pushed: Some(pushed.clone()),
                    ..Default::default()
                }))
            });
            assert!(pushed.load(Ordering::Relaxed));
            assert_eq!(Arc::strong_count(&pushed), 1);
            match failure {
                None => assert_eq!(result.unwrap().segments[0].text, "Привіт, світе!"),
                Some(reason) => assert_eq!(result.err(), Some(reason)),
            }
        }
    }

    #[test]
    fn empty_and_long_files_finish_independently() {
        let empty = wav(0);
        let mut file = Boundary::default();
        assert!(transcribe(empty.path(), &mut file, &|| false).unwrap().segments.is_empty());
        assert!(file.finished && !file.pending);
        let long = wav(16000 * 120 + 1);
        let mut file = Boundary::default();
        let result = transcribe(long.path(), &mut file, &|| false).unwrap();
        assert_eq!(file.position, 16000 * 120 + 1);
        assert!(file.finished && !file.pending);
        assert_eq!(result.segments.len(), 1);
        let segment = &result.segments[0];
        assert_eq!((segment.start, segment.end, segment.text.as_str()), (0.125, 0.875, "Привіт, світе!"));
        assert!(result.detected_language.is_none());
    }

    #[test]
    fn chunk_error_and_cancel_do_not_finish_or_poison_retry() {
        let input = wav(16001);
        let mut file = Boundary { fail: true, ..Default::default() };
        assert!(matches!(transcribe(input.path(), &mut file, &|| false), Err("chunk_error")));
        assert_eq!(file.position, 16000);
        assert!(!file.finished);
        let calls = std::cell::Cell::new(0);
        let mut file = Boundary::default();
        let stop = || { calls.set(calls.get() + 1); calls.get() >= 3 };
        assert!(matches!(transcribe(input.path(), &mut file, &stop), Err("cancelled")));
        assert_eq!(file.position, 16000);
        assert!(!file.finished);
        let mut retry = Boundary::default();
        assert!(transcribe(input.path(), &mut retry, &|| false).is_ok());
        assert_eq!(retry.position, 16001);
    }

    #[test]
    fn drains_all_final_events_and_never_publishes_a_partial_transcript() {
        let input = wav(32000);
        let final_event = |start| Ok(FileEvent::FullContext(dub_asr::Segment {
            start, end: 1.75, text: "Really?".into(), words: vec![],
        }));
        for (last, error) in [
            (final_event(1.0), None),
            (final_event(0.1), Some("invalid_segment")),
            (Ok(FileEvent::Progress(31999)), Some("invalid_progress")),
            (Err("finish_error"), Some("finish_error")),
        ] {
            let mut file = Boundary::default();
            file.tail.push_back(last);
            let result = transcribe(input.path(), &mut file, &|| false);
            assert!(file.finished && file.tail.is_empty());
            if let Some(error) = error {
                assert_eq!(result.err(), Some(error));
            } else {
                let segments = result.unwrap().segments;
                assert_eq!(segments.len(), 2);
                assert_eq!(segments[1].text, "Really?");
                assert_eq!((segments[1].start, segments[1].end), (1.0, 1.75));
            }
        }
    }

    #[test]
    fn bad_progress_or_final_timing_discards_the_result() {
        let input = wav(8000);
        let mut file = Boundary::default();
        assert!(matches!(transcribe(input.path(), &mut file, &|| false), Err("invalid_segment")));
        assert!(file.finished);
        let mut ahead = Boundary { position: 1, ..Default::default() };
        assert!(matches!(transcribe(input.path(), &mut ahead, &|| false), Err("invalid_progress")));
        assert!(!ahead.finished);
    }

    #[test]
    fn float_pcm_is_not_rescaled_and_invalid_samples_do_not_reach_the_engine() {
        for last in [-0.5f32, f32::NAN, f32::INFINITY, 1.01] {
            let mut input = tempfile::NamedTempFile::new().unwrap();
            let mut writer = hound::WavWriter::new(input.as_file_mut(), hound::WavSpec {
                channels: 1, sample_rate: 16_000, bits_per_sample: 32, sample_format: hound::SampleFormat::Float,
            }).unwrap();
            for _ in 0..16_000 { writer.write_sample(-0.5f32).unwrap(); }
            writer.write_sample(last).unwrap();
            writer.finalize().unwrap();
            let mut file = Boundary::default();
            let result = transcribe(input.path(), &mut file, &|| false);
            if last == -0.5 {
                assert_eq!(result.unwrap().segments.len(), 1);
                assert_eq!(file.position, 16_001);
                assert!(file.finished);
            } else {
                assert!(matches!(result, Err("invalid_audio")));
                assert_eq!(file.position, 16_000);
                assert!(!file.finished);
            }
        }
    }
}
