use super::slots::{Cancel, Check, Handler, Registration, Route, Session, Tts, Unit};
use super::{Fields, Parameter, ProfileSelection};
use crate::engines::acpp::AUDIO8;
use acpp_server::{Mode, SpeechRequest, VoiceRef};

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: "audio8_tts", model: AUDIO8,
            task: "tts", mode: Mode::Streaming },
        unit: Unit::Builtin(AUDIO8),
        protocol: "audio8",
        abi: "gguf",
        verify: |row| {
            let package = super::synthesis::package(row, row["generation"].as_str().ok_or("identity_unknown")?)
                .map_err(|_| "package_incompatible")?;
            if package["release_id"] != row["release_id"] || package["files"] != row["files"]
                || package["files"][0]["missing"] == true
                || package["busy"] == true || package["restartRequired"] == true
                || package["targetId"] != row["plannedTargetId"] || package["revision"] != row["revision"]
                || (!row["selectedReleaseId"].is_null() && row["selectedReleaseId"] != row["release_id"])
                || (!row["runningReleaseId"].is_null() && row["runningReleaseId"] != row["release_id"])
            {
                return Err("generation_changed");
            }
            Ok(())
        },
        handler: Handler::Tts(|snapshot, _| {
            snapshot.selection.checked(Some(AUDIO8))?;
            let mut loader = snapshot.selection.clone();
            loader.request.clear();
            Ok(Box::new(Audio8(loader)))
        }),
    }]
}

struct Audio8(ProfileSelection);

impl Session<Tts> for Audio8 {
    fn process(&mut self, (mut request, fields): (SpeechRequest, Fields), cancelled: Cancel<'_>) -> Check<SpeechRequest> {
        if cancelled() { return Err("cancelled"); }
        if request.model != AUDIO8 { return Err("route_changed"); }
        if !matches!(&request.voice_ref, Some(VoiceRef::Path(path)) if !path.as_os_str().is_empty())
            || request.reference_text.as_ref().is_none_or(|text| text.trim().is_empty())
        {
            return Err("reference_text_required");
        }
        let selection = ProfileSelection { request: fields, ..self.0.clone() };
        selection.checked(Some(AUDIO8))?;
        request.options = selection.request.into_iter()
            .map(|(key, value)| (key, serde_json::json!(value))).collect();
        Ok(request)
    }
}

impl ProfileSelection {
    pub(crate) fn audio8_incremental(&self) -> bool {
        matches!(self.session.get("incremental_streaming"), Some(Parameter::Flag(true)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{audio8, profiles::{self, slots}, tts_host};
    use crate::speech::stream::{events, Phrase};
    use acpp_server::{AcppError, Flow};
    use base64::Engine;
    use futures_util::StreamExt;
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    fn fixture() -> (Value, ProfileSelection) {
        let mut row = json!({
            "engine":"audio.cpp","model":"audio8","family":"audio8_tts","task":"tts","mode":"streaming",
            "planned_backend":"cpu","backend":"cpu","running":true,"usable":true,"installed":true,"available":true,
            "release_id":"one","generation":"g1","protocol":"audio8","abi":"gguf",
            "files":[{"role":"weights","missing":false}],
            "session_params":["incremental_streaming"],"request_params":["seed","stream_chunk_frames"]
        });
        row["packages"] = json!([{
            "selected":true,"installed":true,"unitId":"audio8","variant":"q8_0",
            "release_id":"one","generation":"g1","protocol":"audio8","abi":"gguf","files":row["files"]
        }]);
        profiles::describe(std::slice::from_mut(&mut row));
        assert_eq!(row["profile_slug"], "delta_audio8");
        assert_eq!(row["profile_stage"], "tts");
        let selection = serde_json::from_value(json!({
            "route_id":row["route_id"],"session":{"incremental_streaming":true},"request":{"seed":17}
        })).unwrap();
        (row, selection)
    }

    fn phrase() -> SpeechRequest {
        SpeechRequest {
            model: AUDIO8.into(), input: "Read".into(), voice_ref: Some(VoiceRef::Path("reader.wav".into())),
            reference_text: Some("Sample".into()), language: Some("en".into()),
            options: Default::default(), stall: Duration::from_secs(2),
        }
    }

    #[test]
    fn project_role_and_block_keep_session_separate_from_request() {
        let (row, profile) = fixture();
        let mut project = crate::speech::from_text("Book", "Read.", "Reader");
        project.settings.engine = AUDIO8.into();
        project.settings.one_voice = false;
        project.settings.params.model_profile = Some(profile.clone());
        let mut block = project.chapters[0].blocks[0].clone();
        let initial = project.params_of(&block).model_profile.unwrap();
        let mut role = initial.clone();
        role.request.insert("stream_chunk_frames".into(), Parameter::Integer(8));
        project.cast_params.insert(block.speaker.clone(), tts_host::Params {
            model_profile: Some(role.clone()), ..Default::default()
        });
        assert_eq!(project.params_of(&block).model_profile.unwrap(), role);
        let mut own = role.clone();
        own.session.insert("incremental_streaming".into(), Parameter::Flag(false));
        block.params = Some(serde_json::from_value(json!(tts_host::Params {
            model_profile: Some(own.clone()), ..Default::default()
        })).unwrap());
        assert_eq!(project.params_of(&block).model_profile.unwrap(), own);
        assert!(initial.audio8_incremental() && role.audio8_incremental());
        assert!(!own.audio8_incremental());
        let key = initial.model_key(AUDIO8).unwrap();
        assert_eq!(key, role.model_key(AUDIO8).unwrap());
        assert_ne!(key, own.model_key(AUDIO8).unwrap());
        let routes = [row];
        let bound = slots::resolve::<Tts>("delta_audio8", &routes, &initial, None).unwrap().unwrap();
        let mut session = bound.open(&|| false).unwrap();
        for selection in [&role, &initial] {
            let req = session.process((phrase(), selection.request.clone()), &|| false).unwrap();
            assert_eq!(json!(req.options), json!(selection.request));
        }
        assert!(session.process((phrase(), own.session.clone()), &|| false).is_err());
        assert!(slots::resolve::<Tts>("delta_audio8", &routes, &own, Some(bound.snapshot())).is_err());
    }

    #[test]
    fn only_a_current_compatible_session_can_send() {
        let (row, mut selection) = fixture();
        let routes = [row.clone()];
        assert!(slots::resolve::<slots::Asr>("delta_audio8", &routes, &selection, None).unwrap().is_none());
        for (key, value) in [("selected", json!(false)), ("installed", json!(false)), ("busy", json!(true)),
            ("generation", json!("g2")), ("release_id", json!("other")), ("variant", json!("bf16")),
            ("unitId", json!("other")), ("targetId", json!("other")), ("revision", json!("stale"))]
        {
            let mut changed = row.clone();
            changed["packages"][0][key] = value;
            let bound = slots::resolve::<Tts>("delta_audio8", &routes, &selection, None).unwrap().unwrap();
            assert!(bound.run(&[changed], (phrase(), selection.request.clone()), &|| false).is_err());
        }
        for (key, value) in [("session_params", json!([])), ("mode", json!("offline")), ("running", json!(false))] {
            let mut changed = row.clone();
            changed[key] = value;
            assert!(slots::resolve::<Tts>("delta_audio8", &[changed], &selection, None).is_err());
        }
        selection.session.insert("incremental_streaming".into(), Parameter::Integer(1));
        assert!(selection.checked(Some(AUDIO8)).is_err());
        selection.session.clear();
        selection.request.insert("stream_chunk_frames".into(), Parameter::Integer(8));
        assert!(!selection.audio8_incremental());
        assert!(selection.checked(Some(AUDIO8)).is_ok());
        selection.request.insert("incremental_streaming".into(), Parameter::Flag(true));
        assert!(selection.checked(Some(AUDIO8)).is_err());
    }

    #[tokio::test]
    async fn models_select_cannot_smuggle_session_fields_or_paths() {
        use crate::app::agent::{run_for_agent, tools};
        let (_, selection) = fixture();
        let tool = tools().iter().find(|tool| tool.name == "models_select").unwrap();
        let mut args = json!({"route_id":selection.route_id,"release_id":"one","session":selection.session});
        assert!(serde_json::from_value::<profiles::packages::Input>(args.clone()).unwrap().valid());
        assert_eq!(run_for_agent(tool, &args).await.err().as_deref(), Some("invalid selection"));
        args["session"]["path"] = "weights.gguf".into();
        assert!(serde_json::from_value::<profiles::packages::Input>(args.clone()).is_err());
        assert_eq!(run_for_agent(tool, &args).await.err().as_deref(), Some("invalid selection"));
    }

    #[tokio::test]
    async fn actual_sse_preserves_pcm_order_and_closes_failed_or_cancelled_takes() {
        let (row, selection) = fixture();
        let routes = [row];
        let project = uuid::Uuid::new_v4().to_string();
        let response = events(axum::extract::Query(Default::default())).await;
        let mut body = response.into_body().into_data_stream();
        for (block, count, ok) in [("single", 1, true), ("many", 3, true), ("before", 0, false),
            ("after", 1, false), ("cancel", 2, false)]
        {
            let bound = slots::resolve::<Tts>("delta_audio8", &routes, &selection, None).unwrap().unwrap();
            let request = bound.run(&routes, (phrase(), selection.request.clone()), &|| false).unwrap();
            let cancel = AtomicBool::new(false);
            let live = Phrase::begin(&project, block);
            let mut calls = 0;
            let mut published = 0;
            let result = audio8::render(44100, &cancel, &mut |pcm| {
                live.chunk(pcm, 44100);
                published += 1;
                if block == "cancel" && published == count {
                    cancel.store(true, Ordering::SeqCst);
                }
            }, |emit| {
                calls += 1;
                audio8::codec_stream(request.clone(), &cancel, emit, |payload, delta| {
                    assert_eq!(json!(payload.options), json!({"seed":17,"stream_chunk_frames":8}));
                    if count > 0 {
                        assert_eq!(delta(&[0.1; 2048]), Flow::Continue);
                    }
                    for index in 1..=count {
                        let flow = delta(&[(index + 1) as f32 / 10.0; 2048]);
                        if flow == Flow::Stop {
                            assert_eq!(block, "cancel");
                            assert_eq!(index, count);
                            assert_eq!(delta(&[0.9; 2048]), Flow::Stop);
                            return Err(AcppError::Io("closed".into()));
                        }
                    }
                    assert_eq!(delta(&[]), Flow::Continue);
                    if ok { Ok((count + 1) * 2048) } else { Err(AcppError::Io("reset".into())) }
                })
            });
            assert_eq!(calls, if block == "before" { 3 } else { 1 });
            assert_eq!(result.is_ok(), ok);
            if block == "cancel" {
                assert_eq!(result.as_ref().unwrap_err(), crate::jobs::CANCELLED);
            }
            if result.is_ok() { live.end(true); }
            drop(live);
            let mut chunks = Vec::new();
            let mut attempt = None;
            loop {
                let bytes = tokio::time::timeout(Duration::from_secs(2), body.next()).await.unwrap().unwrap().unwrap();
                let line = std::str::from_utf8(&bytes).unwrap().trim();
                let Some(data) = line.strip_prefix("data:") else { continue };
                let event: Value = serde_json::from_str(data).unwrap();
                if event["project"] != project { continue; }
                assert_eq!(event["block"], block);
                if attempt.is_none() {
                    assert_eq!(event["kind"], "start");
                    attempt = Some(event["attempt"].clone());
                    continue;
                }
                assert_eq!(attempt.as_ref(), Some(&event["attempt"]));
                if event["kind"] == "end" {
                    assert_eq!(event["ok"], ok);
                    break;
                }
                assert_eq!(event["kind"], "chunk");
                assert_eq!(event["from"], chunks.len() * 2048);
                assert_eq!(event["sr"], 44100);
                let bytes = base64::engine::general_purpose::STANDARD.decode(event["data"].as_str().unwrap()).unwrap();
                let samples: Vec<_> = bytes.chunks_exact(4).map(|s| f32::from_le_bytes(s.try_into().unwrap())).collect();
                assert_eq!(samples.len(), 2048);
                let number = (samples[0] * 10.0).round() as usize;
                assert_eq!(number, chunks.len() + 1);
                chunks.push(samples);
            }
            assert_eq!(chunks.len(), count);
            assert_eq!(published, count);
            if block == "cancel" {
                let last = chunks.iter().map(|pcm| (pcm[0] * 10.0).round() as usize).max();
                assert_eq!(last, Some(2));
            }
            if let Ok(saved) = result { assert_eq!(saved, chunks.concat()); }
        }
    }
}
