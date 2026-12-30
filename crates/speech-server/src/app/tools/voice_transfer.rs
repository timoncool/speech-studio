use super::*;
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Owner(pub(super) Uuid);

// MCP has no authenticated client identity. Only an in-process call can carry
// this extension; neither a window mark nor the shared agent actor owns a trial.
pub(crate) async fn track(request: Request<Body>, next: axum::middleware::Next) -> Response {
    let Some(Owner(key)) = request.extensions().get::<Owner>() else {
        return window::track(request, next).await;
    };
    if !by_agent(request.headers()) || !matches!((request.method().as_str(), request.uri().path()),
        ("POST", "/voices/transfer" | "/voices/transfer/keep") | ("GET", "/voices/transfer/sample"))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    crate::app::RequestContext::new(format!("transfer:{key}"), None).run(next.run(request)).await
}

fn owner(args: &Value) -> Result<Uuid, String> {
    Uuid::parse_str(&text(args, "preview_key")?).map_err(|_| "invalid preview_key".into())
}

fn fields(args: &Value, allowed: &[&str]) -> Result<(), String> {
    if !args.as_object().is_some_and(|map| map.keys().all(|key| allowed.contains(&key.as_str()))) {
        return Err("unexpected transfer arguments".into());
    }
    Ok(())
}

pub(super) fn tools() -> [Tool; 5] {
    [
        Tool {
            name: "voice_transfer_reference",
            description: "Private reference selection requires the author window. Agents cannot select or read a window's cut.",
            schema: || object(json!({"name":{"type":"string"},"source":{"type":"string"},
                "span":{"type":"object","properties":{"start":{"type":"integer"},"end":{"type":"integer"}},"required":["start","end"]},
                "lang":{"type":"string"},"draft":{"type":"string"}}), &["name","source","span","lang"]),
            call: |args| post("/voices/transfer/reference".into(), args.clone()),
        },
        Tool {
            name: "voice_transfer_suggest",
            description: "Private text suggestions require the author window. No MCP confirmation or external send.",
            schema: || object(json!({"action":{"type":"string","enum":["prepare","cancel"]},
                "input":{"type":"object"},"token":{"type":"string"}}), &["action"]),
            call: |args| {
                if !matches!(args["action"].as_str(), Some("prepare" | "cancel")) {
                    return Err("transfer_window_only: only the author can confirm sending text".into());
                }
                post("/voices/transfer/suggest".into(), args.clone())
            },
        },
        Tool {
            name: "voice_transfer",
            description: "Preview a local reading (lang, text) or convert authorized local audio (mode conversion, source and target identities with revisions, VC method route_id and generation, optional native frame span). Only for an available Seed-VC route, supply seed_vc with its release, target identities and explicit v2_vc options. For offline RVC use rvc only, target = packaged voice_id and target_revision = release_id, never a second recording. Keep preview_key private. Does not save.",
            schema: || {
                let mut schema = object(json!({"source":{"type":"string"},"lang":{"type":"string"},
                    "text":{"type":"string","maxLength":240},"mode":{"type":"string","enum":["conversion"]},
                    "source_revision":{"type":"string"},"target":{"type":"string"},"target_revision":{"type":"string"},
                    "method":{"type":"string"},"generation":{"type":"string"},
                    "rvc":{"type":"object","additionalProperties":false,"required":["release_id","options"],
                        "properties":{"release_id":{"type":"string","minLength":1},
                            "targetId":{"type":["string","null"]},"plannedTargetId":{"type":["string","null"]},
                            "revision":{"type":["string","null"]},
                            "options":{"type":"object","additionalProperties":false,
                                "required":["voice_id","pitch_extractor","semitone_shift","unvoiced_protection","retrieval_blend"],
                                "properties":{"voice_id":{"enum":["default","manthos","chocola","fraise"]},
                                    "pitch_extractor":{"enum":["rmvpe"]},
                                    "semitone_shift":{"type":"integer","minimum":-24,"maximum":24},
                                    "unvoiced_protection":{"type":"number","minimum":0,"maximum":1},
                                    "retrieval_blend":{"type":"number","minimum":0,"maximum":1}}}}},
                    "seed_vc":{"type":"object","additionalProperties":false,"required":["release_id","options"],
                        "properties":{"release_id":{"type":"string","minLength":1},
                            "targetId":{"type":["string","null"]},"plannedTargetId":{"type":["string","null"]},
                            "revision":{"type":["string","null"]},
                            "options":{"type":"object","additionalProperties":false,
                                "required":["route","seed","num_inference_steps","intelligibility_guidance_scale","similarity_guidance_scale"],
                                "properties":{"route":{"enum":["v2_vc"]},
                                    "seed":{"type":"integer","minimum":0,"maximum":9007199254740991_u64},
                                    "num_inference_steps":{"type":"integer","minimum":1,"maximum":4294967295_u64,"default":30},
                                    "intelligibility_guidance_scale":{"type":"number","default":0.7},
                                    "similarity_guidance_scale":{"type":"number","default":0.7}}}}},
                    "span":{"type":"object","additionalProperties":false,"required":["start","end"],
                        "properties":{"start":{"type":"integer","minimum":0},"end":{"type":"integer","minimum":1}}}
                }), &["source"]);
                schema["oneOf"] = json!([
                    {"required":["lang","text"],"not":{"anyOf":[{"required":["seed_vc"]},{"required":["rvc"]}]}},
                    {"required":["mode","source_revision","target","target_revision","method","generation"],
                        "not":{"required":["seed_vc","rvc"]}}
                ]);
                schema
            },
            call: |args| {
                if args["mode"] == "conversion" {
                    fields(args, &["source","source_revision","span","target","target_revision","method","generation","mode","seed_vc","rvc"])?;
                    if let Some(rvc) = args.get("rvc") {
                        if args.get("seed_vc").is_some() { return Err("invalid rvc".into()); }
                        let request: crate::engines::profiles::slots::RvcRequest =
                            serde_json::from_value(rvc.clone()).map_err(|_| "invalid rvc")?;
                        request.validate(&text(args, "target")?, &text(args, "target_revision")?)?;
                    }
                    if let Some(seed) = args.get("seed_vc") {
                        let request: crate::engines::profiles::slots::SeedRequest =
                            serde_json::from_value(seed.clone()).map_err(|_| "invalid seed_vc")?;
                        request.options.fields()?;
                    }
                    for key in ["source","target"] {
                        crate::voices::check_name(&text(args, key)?)?;
                    }
                    if let Some(span) = args.get("span") {
                        fields(span, &["start","end"])?;
                    }
                } else {
                    fields(args, &["source","lang","text"])?;
                }
                Ok(Call {
                    method: Method::POST,
                    path: "/voices/transfer".into(),
                    payload: Payload::Transfer { owner: Uuid::new_v4(), body: Some(args.clone()) },
                })
            },
        },
        Tool {
            name: "voice_transfer_sample",
            description: "Get the local preview file with the completed job's result id and the original private preview_key.",
            schema: || object(json!({"id":{"type":"string"},"preview_key":{"type":"string","format":"uuid"}}),
                &["id","preview_key"]),
            call: |args| {
                fields(args, &["id","preview_key"])?;
                Ok(Call {
                    method: Method::GET,
                    path: format!("/voices/transfer/sample?id={}", segment(&text(args, "id")?)),
                    payload: Payload::Transfer { owner: owner(args)?, body: None },
                })
            },
        },
        Tool {
            name: "voice_transfer_keep",
            description: "Only after the person listens and explicitly requests saving, keep one preview once with a fresh name.",
            schema: || object(json!({"id":{"type":"string"},"preview_key":{"type":"string","format":"uuid"},
                "reference_id":{"type":"string"},"generation":{"type":"string"},
                "name":{"type":"string"}}), &["id","preview_key","name"]),
            call: |args| {
                fields(args, &["id","preview_key","name","reference_id","generation"])?;
                Ok(Call {
                    method: Method::POST,
                    path: "/voices/transfer/keep".into(),
                    payload: Payload::Transfer { owner: owner(args)?, body: Some(body_without(args, &["preview_key"])) },
                })
            },
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::slots::conversion_fixture as fixture;
    use crate::voices;
    use std::fs;

    async fn rpc(api: &Router, profile: &str, name: &str, arguments: Value) -> Value {
        let request = Request::post(format!("/mcp?profile={profile}"))
            .header("host","localhost").header("content-type","application/json")
            .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":arguments}}).to_string())).unwrap();
        let response = api.clone().oneshot(request).await.unwrap();
        serde_json::from_slice(&reply_of(response).await.unwrap().bytes).unwrap()
    }

    #[tokio::test]
    async fn conversion_roundtrip() {
        if !crate::mcp::isolated_test("app::tools::voice_transfer::tests::conversion_roundtrip") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = crate::AppState::new(root.path());
        state.models_root = root.path().join("models");
        state.voices_dir = root.path().join("voices");
        let dir = &state.voices_dir;
        fs::create_dir_all(dir).unwrap();
        fixture::ROOT.set(dir.clone()).unwrap();
        for (name, value) in [("A", 0.25), ("B", 0.5)] {
            let mut samples = vec![value; 32000];
            if name == "A" {
                samples[10] = -0.5;
                samples[16010] = -0.75;
            }
            crate::audio::wavio::write_mono_f32(&dir.join(format!("{name}.wav")), &samples, 16000).unwrap();
            voices::write_card(dir, name, &voices::VoiceCard { consent:"own".into(), ..Default::default() }).unwrap();
        }
        let original = fs::read(dir.join("A.wav")).unwrap();
        let api = crate::build_router(state.clone());
        crate::app::journal::open(root.path());
        let journal = root.path().join("journal.jsonl");
        let listing = voices::http::listing(dir);
        let revision = |name: &str| listing["voices"].as_array().unwrap().iter()
            .find(|entry| entry["name"] == name).unwrap()["revision"].clone();
        let args = json!({"mode":"conversion","source":"A","source_revision":revision("A"),
            "target":"B","target_revision":revision("B"),"method":fixture::row()["route_id"],
            "generation":"g1","span":{"start":10,"end":16010}});
        let mut events = crate::app::subscribe_project_events();
        let before = fs::read_dir(dir).unwrap().count();
        let denied = rpc(&api,"live","voice_transfer",args.clone()).await;
        assert_eq!(denied["error"]["code"], -32602);
        assert!(state.jobs.list(None).await.is_empty());
        assert_eq!(fs::read_dir(dir).unwrap().count(), before);
        assert!(!dir.join(".work/transfers").exists());
        assert!(events.try_recv().is_err());
        let mut incompatible = args.clone();
        incompatible["seed_vc"] = json!({"release_id":"base","options":{"route":"v2_vc","seed":2,
            "num_inference_steps":30,"intelligibility_guidance_scale":0.7,"similarity_guidance_scale":0.7}});
        let rejected = rpc(&api,"full","voice_transfer",incompatible.clone()).await;
        assert_eq!(rejected["result"]["isError"], true, "{rejected}");
        incompatible["seed_vc"]["options"]["noise_file"] = "local".into();
        let rejected = rpc(&api,"full","voice_transfer",incompatible).await;
        assert_eq!(rejected["result"]["isError"], true, "{rejected}");
        for (key,value) in [("source","../A"),("source","missing"),("target","A"),("generation","old"),
            ("method","tts"),("text","private"),("adapter","weights")] {
            let mut invalid = args.clone();
            invalid[key] = value.into();
            let response = rpc(&api,"full","voice_transfer",invalid).await;
            assert_eq!(response["result"]["isError"],true,"{response}");
        }
        assert!(state.jobs.list(None).await.is_empty());
        let response = rpc(&api,"full","voice_transfer",args).await;
        let started = &response["result"]["structuredContent"];
        assert!(started["job_id"].is_string(), "{response}");
        let job = state.jobs.wait(started["job_id"].as_str().unwrap(), 5).await.unwrap();
        let waited = rpc(&api, "full", "studio_wait", json!({"job_id":started["job_id"]})).await;
        assert_eq!(waited["result"]["structuredContent"]["done"], true, "{waited}");
        assert!(!journal.exists());
        let result = &job["result"];
        assert_eq!(result["duration_s"], 1.0, "{job}");
        let mut sample = json!({"id":result["id"],"preview_key":Uuid::new_v4().to_string()});
        assert_eq!(rpc(&api,"full","voice_transfer_sample",sample.clone()).await["result"]["isError"],true);
        sample["preview_key"] = started["preview_key"].clone();
        let keep = json!({"name":"Copy","id":sample["id"],"preview_key":sample["preview_key"],
            "reference_id":result["recipe"]["reference_id"],"generation":"g1"});
        assert_eq!(rpc(&api,"full","voice_transfer_keep",keep.clone()).await["result"]["isError"],true);
        let tool = tools().into_iter().find(|tool| tool.name == "voice_transfer_sample").unwrap();
        let audio = respond_with(api.clone(), (tool.call)(&sample).unwrap()).await.unwrap();
        assert_eq!(audio.status(), StatusCode::OK);
        let expected = reply_of(audio).await.unwrap().bytes;
        let mut stale = keep.clone();
        stale["reference_id"] = "old".into();
        assert_eq!(rpc(&api,"full","voice_transfer_keep",stale).await["result"]["isError"],true);
        assert!(!dir.join("Copy.wav").exists());
        assert!(!journal.exists());
        let saved = rpc(&api,"full","voice_transfer_keep",keep.clone()).await;
        assert!(dir.join("Copy.wav").is_file(), "{saved}");
        let disk = fs::read_to_string(&journal).unwrap();
        let line: Value = serde_json::from_str(&disk).unwrap();
        assert_eq!(line["verb"], "create");
        assert_eq!(line["kind"], "voice");
        assert_eq!(line["target"], "");
        assert_eq!(line["text"], "");
        for private in ["Copy", sample["id"].as_str().unwrap(), sample["preview_key"].as_str().unwrap(),
            keep["reference_id"].as_str().unwrap()] {
            assert!(!disk.contains(private));
        }
        assert_eq!(fs::read(dir.join("Copy.wav")).unwrap().as_slice(), expected.as_ref());
        assert_eq!(fs::read(dir.join("A.wav")).unwrap(), original);
        let (samples, rate) = crate::audio::wavio::read_mono_f32(&dir.join("Copy.wav")).unwrap();
        assert_eq!(rate, 16000);
        assert_eq!(samples.len(), 16000);
        assert_eq!(samples[0], -0.25);
        assert!(samples[1..].iter().all(|sample| *sample == 0.125));
        assert_eq!(rpc(&api,"full","voice_transfer_keep",keep).await["result"]["isError"],true);
        assert_eq!(fs::read_to_string(journal).unwrap(), disk);
    }
}
