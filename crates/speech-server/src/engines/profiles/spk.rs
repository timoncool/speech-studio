use super::slots::{self, Cancel, Check, Comparison, Paired, Score, Session};
use serde::{Deserialize, Serialize};
use std::path::Path;

// SLOT-CORE accepts only one paired registration and cannot describe an unavailable
// paired unit. Neither GGUF has a verified release; the ONNX units are not substitutes.
pub(super) fn register() -> Vec<slots::Registration> {
    Vec::new()
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Model {
    Redimnet2PlusLmftF32,
    WeSpeakerResNet34LmF32,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Space {
    model: Model,
    release: String,
    frontend: String,
    rate: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Print {
    space: Space,
    vector: Vec<f32>,
}

impl Space {
    fn norm(&self, print: &Print) -> Check<f64> {
        if self != &print.space || self.release.trim().is_empty()
            || self.frontend.trim().is_empty() || self.rate != 16_000
        {
            return Err("space_mismatch");
        }
        let width = match self.model {
            Model::Redimnet2PlusLmftF32 => 192,
            Model::WeSpeakerResNet34LmF32 => 256,
        };
        let norm = print.vector.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>().sqrt();
        if print.vector.len() != width || !norm.is_finite() || norm <= 1e-8 {
            return Err("invalid_embedding");
        }
        Ok(norm)
    }
}

struct Calibration {
    space: Space,
    id: String,
    threshold: f64,
}

trait Encoder: Send {
    fn reference(&mut self, path: &Path, cancelled: Cancel<'_>) -> Check<(Vec<f32>, u32)>;
    fn encode(&mut self, samples: &[f32], cancelled: Cancel<'_>) -> Check<(Print, usize)>;
}

struct ComparisonSession<E> {
    encoder: E,
    space: Space,
    calibration: Option<Calibration>,
}

impl<E: Encoder> ComparisonSession<E> {
    fn single(&mut self, audio: &[f32], rate: u32, cancelled: Cancel<'_>) -> Check<Print> {
        if cancelled() { return Err("cancelled"); }
        if rate != 16_000 || rate != self.space.rate { return Err("rate_mismatch"); }
        if audio.len() < (crate::voices::matching::MIN_SECS * rate as f64) as usize {
            return Err("speaker_audio_missing");
        }
        if !audio.iter().all(|x| x.is_finite() && x.abs() <= 1.0)
            || !audio.iter().any(|x| *x != 0.0)
        {
            return Err("invalid_audio");
        }
        let (print, speakers) = self.encoder.encode(audio, cancelled)?;
        if cancelled() { return Err("cancelled"); }
        if speakers != 1 { return Err("single_speaker_required"); }
        self.space.norm(&print)?;
        Ok(print)
    }

    fn score(&self, speaker: &Print, reference: &Print) -> Check<Score> {
        let scale = self.space.norm(speaker)? * self.space.norm(reference)?;
        let calibration = self.calibration.as_ref().ok_or("missing_calibration")?;
        if calibration.space != self.space || calibration.id.is_empty()
            || !calibration.id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            || !(-1.0..=1.0).contains(&calibration.threshold)
        {
            return Err("invalid_calibration");
        }
        let dot = speaker.vector.iter().zip(&reference.vector)
            .map(|(&a, &b)| f64::from(a) * f64::from(b)).sum::<f64>();
        Ok(Score {
            score: (dot / scale).clamp(-1.0, 1.0),
            threshold: calibration.threshold,
            calibration: calibration.id.clone(),
        })
    }
}

impl<E: Encoder> Session<Paired> for ComparisonSession<E> {
    fn process(&mut self, input: Comparison, cancelled: Cancel<'_>) -> Check<Score> {
        if input.speaker.trim().is_empty() || input.reference_voice.trim().is_empty() {
            return Err("invalid_pair");
        }
        let speaker = self.single(&input.samples, 16_000, cancelled)?;
        // Pair::compare resolves the consent-checked library path and rechecks its signature.
        let (audio, rate) = self.encoder.reference(&input.reference, cancelled)?;
        let reference = self.single(&audio, rate, cancelled)?;
        self.score(&speaker, &reference)
    }
}

// Both generations are replaced in one rename; a failed rebuild cannot advance
// the current print or overwrite the ONNX store.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Generations {
    binding: String,
    current: Print,
    previous: Option<Print>,
}

enum Change<'a> {
    Rebuild { samples: &'a [f32], rate: u32 },
    Restore,
}

impl<E: Encoder> ComparisonSession<E> {
    fn change(&mut self, root: &Path, voice_id: &str, change: Change<'_>,
        confirmed: bool, cancelled: Cancel<'_>, verify: impl FnOnce() -> Check<()>,
    ) -> Check<()> {
        if !confirmed || voice_id.trim().is_empty() { return Err("consent_required"); }
        if cancelled() { return Err("cancelled"); }
        let key = serde_json::to_vec(&(voice_id, &self.space)).map_err(|_| "invalid_space")?;
        let binding = blake3::hash(&key).to_hex().to_string();
        let path = root.join(format!("speaker-{binding}.json"));
        let read = || match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("profile_read_failed"),
        };
        let original = read()?;
        let old = original.as_deref().map(serde_json::from_slice::<Generations>)
            .transpose().map_err(|_| "invalid_profile")?;
        if let Some(data) = &old {
            if data.binding != binding { return Err("profile_mismatch"); }
            self.space.norm(&data.current)?;
            if let Some(previous) = &data.previous { self.space.norm(previous)?; }
        }
        let next = match change {
            Change::Rebuild { samples, rate } => Generations {
                binding,
                current: self.single(samples, rate, cancelled)?,
                previous: old.map(|data| data.current),
            },
            Change::Restore => {
                let data = old.ok_or("no_previous_profile")?;
                Generations {
                    binding,
                    current: data.previous.ok_or("no_previous_profile")?,
                    previous: Some(data.current),
                }
            }
        };
        let mut tmp = tempfile::NamedTempFile::new_in(root).map_err(|_| "profile_write_failed")?;
        serde_json::to_writer(&mut tmp, &next).map_err(|_| "profile_write_failed")?;
        tmp.as_file().sync_all().map_err(|_| "profile_write_failed")?;
        static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = WRITE.lock().map_err(|_| "profile_lock_failed")?;
        if read()? != original { return Err("generation_changed"); }
        verify()?;
        if cancelled() { return Err("cancelled"); }
        tmp.persist(path).map_err(|_| "profile_write_failed")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{route_id, ProfileSelection};
    use serde_json::{json, Value};
    use slots::{Handler, Registration, Route, TestRegistry, Unit};

    struct Fixture {
        space: Space,
        speakers: usize,
    }

    impl Encoder for Fixture {
        fn reference(&mut self, path: &Path, _: Cancel<'_>) -> Check<(Vec<f32>, u32)> {
            crate::audio::wavio::read_mono_f32(path).map_err(|_| "unavailable")
        }

        fn encode(&mut self, samples: &[f32], _: Cancel<'_>) -> Check<(Print, usize)> {
            let mut vector = vec![0.0; match self.space.model {
                Model::Redimnet2PlusLmftF32 => 192,
                Model::WeSpeakerResNet34LmF32 => 256,
            }];
            vector[0] = samples[0];
            vector[1] = samples[1];
            Ok((Print { space: self.space.clone(), vector }, self.speakers))
        }
    }

    fn session(model: Model) -> ComparisonSession<Fixture> {
        let space = Space { model, release: "test".into(), frontend: "fixture".into(), rate: 16_000 };
        ComparisonSession {
            encoder: Fixture { space: space.clone(), speakers: 1 },
            calibration: Some(Calibration {
                space: space.clone(), id: "fixture".into(),
                threshold: if model == Model::Redimnet2PlusLmftF32 { 0.7 } else { 0.8 },
            }),
            space,
        }
    }

    fn registry(model: Model) -> (TestRegistry, Vec<Value>, ProfileSelection) {
        let (family, name, handler) = match model {
            Model::Redimnet2PlusLmftF32 => ("redimnet", "redimnet_f32",
                Handler::Paired(|_, _| Ok(Box::new(session(Model::Redimnet2PlusLmftF32))))),
            Model::WeSpeakerResNet34LmF32 => ("wespeaker", "wespeaker_f32",
                Handler::Paired(|_, _| Ok(Box::new(session(Model::WeSpeakerResNet34LmF32))))),
        };
        let registration = Registration {
            route: Route { engine: "fixture", family, model: name, task: "paired", mode: acpp_server::Mode::Offline },
            unit: Unit::Model { id: name, variant: "f32", files: &[("weights", "fixture.gguf")] },
            protocol: "fixture", abi: "test", handler,
            verify: |row| {
                if row["release_id"] != "test" || row["files"] != json!(["weights"]) {
                    return Err("missing_release");
                }
                Ok(())
            },
        };
        let registry = TestRegistry::new("spk", vec![registration]).unwrap();
        let mut row = json!({
            "engine":"fixture","family":family,"model":name,"task":"paired","mode":acpp_server::Mode::Offline,
            "planned_backend":"cpu","backend":"cpu","available":true,"installed":true,"running":true,
            "usable":true,"release_id":"test","generation":"g1","protocol":"fixture","abi":"test","files":["weights"]
        });
        row["route_id"] = route_id(&row).into();
        let selection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        (registry, vec![row], selection)
    }

    fn pair(root: &Path) -> Comparison {
        Comparison { speaker: "0".into(), reference_voice: "B".into(),
            samples: vec![0.5; 32000], reference: root.join("B.wav") }
    }

    #[test]
    fn paired_session_uses_only_the_selected_reference() {
        let dir = tempfile::tempdir().unwrap();
        let input = pair(dir.path());
        crate::audio::wavio::write_mono_f32(&dir.path().join("A.wav"), &input.samples, 16000).unwrap();
        let mut other = input.samples.clone();
        other[1] = 0.0;
        crate::audio::wavio::write_mono_f32(&input.reference, &other, 16000).unwrap();
        for (model, threshold) in [(Model::Redimnet2PlusLmftF32, 0.7), (Model::WeSpeakerResNet34LmF32, 0.8)] {
            let (registry, rows, selection) = registry(model);
            let bound = registry.bind::<Paired>(&rows, &selection).unwrap().unwrap();
            let result = bound.run(&rows, pair(dir.path()), &|| false).unwrap();
            assert!((result.score - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-6);
            assert_eq!(result.threshold, threshold);
            assert_eq!(result.calibration, "fixture");
        }
    }

    #[test]
    fn rejects_foreign_release_stage_target_and_stale_binding() {
        assert!(register().is_empty());
        let (registry, mut rows, mut selection) = registry(Model::WeSpeakerResNet34LmF32);
        assert!(registry.bind::<slots::Asr>(&rows, &selection).unwrap().is_none());
        for (key, value) in [("release_id", json!("other")), ("installed", json!(false)),
            ("files", json!(["other"])), ("task", json!("asr"))] {
            let mut bad = rows.clone();
            bad[0][key] = value;
            assert!(registry.bind::<Paired>(&bad, &selection).is_err());
        }
        selection.target_id = Some("a".into());
        assert!(registry.bind::<Paired>(&rows, &selection).is_err());
        rows[0]["targets"] = json!([{"targetId":"a","backend":"cpu","kind":"cpu","state":"ready"},
            {"targetId":"b","backend":"cpu","kind":"cpu","state":"ready"}]);
        rows[0]["plannedTargetId"] = "a".into();
        let bound = registry.bind::<Paired>(&rows, &selection).unwrap().unwrap();
        rows[0]["plannedTargetId"] = "b".into();
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(bound.run(&rows, pair(dir.path()), &|| false).err(), Some("target_conflict"));
    }

    #[tokio::test]
    async fn unverified_gguf_cannot_start_through_listening_http_or_mcp() {
        use axum::{body::{Body, to_bytes}, http::Request, routing::post, Router};
        use crate::listening;
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let mut project = listening::ListenProject::new("Test", "source.wav", "local");
        project.speakers.insert("0".into(), "Lee".into());
        project.duration = 2.0;
        let pid = "recording1";
        listening::save(&state.workspace, pid, &project).unwrap();
        let path = listening::project_dir(&state.workspace, pid).join("source.wav");
        crate::audio::wavio::write_mono_f32(&path, &vec![0.25; 32000], 16000).unwrap();
        let router = Router::new().route("/listen/{pid}/speakers/match", post(listening::http::speakers_match))
            .with_state(state);
        let mcp = Router::new().route("/mcp", post(crate::mcp::handle_http));
        let post_json = |url: &str, body: &Value| Request::post(url).header("host", "127.0.0.1")
            .header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
        for (family, model) in [("redimnet", "redimnet_f32"), ("wespeaker", "wespeaker_f32")] {
            let route = route_id(&json!({
                "engine":"audio.cpp","family":family,"model":model,"task":"paired",
                "mode":acpp_server::Mode::Offline,"planned_backend":"cpu"
            }));
            let mut pair = json!({"speaker":"0","reference_voice":"Lee","route_id":route,
                "rev":1,"recognition_generation":0});
            let request = post_json("/listen/recording1/speakers/match", &pair);
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), 400);
            let body = to_bytes(response.into_body(), 65536).await.unwrap();
            assert!(String::from_utf8_lossy(&body).contains("unsupported"));
            pair["pid"] = pid.into();
            let request = post_json("/mcp", &json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"listen_speakers_match","arguments":pair}}));
            let response = listening::TEST_LISTEN_API.scope(router.clone(), mcp.clone().oneshot(request)).await.unwrap();
            let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
            assert_eq!(reply["result"]["isError"], true);
            assert!(reply["result"]["structuredContent"]["score"].is_null());
        }
    }

    #[test]
    fn space_and_calibration_are_not_inferred_from_width() {
        let mut session = session(Model::Redimnet2PlusLmftF32);
        let audio = vec![0.25; 32000];
        let print = session.single(&audio, 16000, &|| false).unwrap();
        let mut foreign = session.single(&audio, 16000, &|| false).unwrap();
        foreign.space.release = "other".into();
        assert_eq!(session.score(&print, &foreign).err(), Some("space_mismatch"));
        foreign.space = print.space.clone();
        foreign.space.frontend = "different".into();
        assert!(session.score(&print, &foreign).is_err());
        foreign.space = print.space.clone();
        for vector in [vec![0.0; 192], vec![1.0; 256], vec![f32::NAN; 192], vec![f32::INFINITY; 192]] {
            foreign.vector = vector;
            assert_eq!(session.score(&print, &foreign).err(), Some("invalid_embedding"));
        }
        session.calibration.as_mut().unwrap().space.release = "old".into();
        assert_eq!(session.score(&print, &print).err(), Some("invalid_calibration"));
        session.calibration = None;
        assert_eq!(session.score(&print, &print).err(), Some("missing_calibration"));
        assert!(session.single(&audio, 8000, &|| false).is_err());
        session.encoder.speakers = 2;
        assert_eq!(session.single(&audio, 16000, &|| false).err(), Some("single_speaker_required"));
    }

    #[test]
    fn rebuild_requires_consent_and_preserves_rollback_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let legacy = root.join("speaker-profiles.json");
        std::fs::write(&legacy, b"original").unwrap();
        let mut session = session(Model::WeSpeakerResNet34LmF32);
        let audio = vec![0.5; 32000];
        let rebuild = || Change::Rebuild { samples: &audio, rate: 16000 };
        assert_eq!(session.change(root, "B", rebuild(), false, &|| false, || Ok(())), Err("consent_required"));
        assert!(session.change(root, "B", Change::Rebuild { samples: &[], rate: 16000 },
            true, &|| false, || Ok(())).is_err());
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 1);
        session.change(root, "B", rebuild(), true, &|| false, || Ok(())).unwrap();
        let path = std::fs::read_dir(root).unwrap().map(|e| e.unwrap().path()).find(|p| p != &legacy).unwrap();
        let before = std::fs::read(&path).unwrap();
        let calls = std::cell::Cell::new(0);
        assert_eq!(session.change(root, "B", rebuild(), true, &|| {
            calls.set(calls.get() + 1);
            calls.get() >= 3
        }, || Ok(())), Err("cancelled"));
        assert_eq!(session.change(root, "B", rebuild(), true, &|| false,
            || Err("consent_required")), Err("consent_required"));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        session.change(root, "B", Change::Rebuild { samples: &vec![0.25; 32000], rate: 16000 },
            true, &|| false, || Ok(())).unwrap();
        let load = || serde_json::from_slice::<Generations>(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(load().current.vector[0], 0.25);
        session.change(root, "B", Change::Restore, true, &|| false, || Ok(())).unwrap();
        assert_eq!(load().current.vector[0], 0.5);
        session.change(root, "A", rebuild(), true, &|| false, || Ok(())).unwrap();
        let other = std::fs::read_dir(root).unwrap().map(|e| e.unwrap().path())
            .find(|p| p != &legacy && p != &path).unwrap();
        std::fs::copy(&path, &other).unwrap();
        assert_eq!(session.change(root, "A", Change::Restore, true, &|| false, || Ok(())),
            Err("profile_mismatch"));
        assert_eq!(std::fs::read(other).unwrap(), std::fs::read(path).unwrap());
        assert_eq!(std::fs::read(legacy).unwrap(), b"original");
    }
}
