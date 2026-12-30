use super::*;
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Owner(pub(super) Uuid);

const REFERENCE: &str = "/voices/transfer/reference";
const SUGGEST: &str = "/voices/transfer/suggest";
const KEEP: &str = "/voices/transfer/keep";

pub(crate) fn proposal_owner(request: &Request<Body>) -> Option<Uuid> {
    if request.method() == Method::POST && by_agent(request.headers())
        && matches!(request.uri().path(), REFERENCE | SUGGEST | KEEP)
    {
        return request.extensions().get::<Owner>().map(|owner| owner.0);
    }
    None
}

// MCP has no authenticated client identity. Only an in-process call can carry
// this extension; neither a window mark nor the shared agent actor owns a trial.
pub(crate) async fn track(request: Request<Body>, next: axum::middleware::Next) -> Response {
    let Some(Owner(key)) = request.extensions().get::<Owner>() else {
        return window::track(request, next).await;
    };
    if proposal_owner(&request).is_none() && !(by_agent(request.headers())
        && matches!((request.method().as_str(), request.uri().path()),
            ("POST", "/voices/transfer") | ("GET", "/voices/transfer/sample")))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    crate::app::RequestContext::new(format!("transfer:{key}"), None).run(next.run(request)).await
}

fn uuid_field(args: &Value, key: &str) -> Result<Uuid, String> {
    args[key].as_str().filter(|s| s.len() == 36)
        .and_then(|s| Uuid::parse_str(s).ok()).ok_or_else(|| format!("invalid {key}"))
}

fn fields(args: &Value, allowed: &[&str]) -> Result<(), String> {
    if !args.as_object().is_some_and(|map| map.keys().all(|key| allowed.contains(&key.as_str()))) {
        return Err("unexpected transfer arguments".into());
    }
    Ok(())
}

fn closed(properties: Value, required: &[&str]) -> Value {
    let mut schema = object(properties, required);
    schema["additionalProperties"] = false.into();
    schema
}

fn proposal_schema(mut properties: Value, required: &[&str], keep: bool) -> Value {
    let uuid = json!({"type":"string","format":"uuid"});
    properties["action"] = json!({"enum":["prepare","status","cancel"]});
    properties["request_author"] = json!({"const":true});
    properties["request_id"] = uuid.clone();
    properties["preview_key"] = uuid;
    let mut schema = closed(properties, &[]);
    let mut prepare = required.to_vec();
    prepare.extend(["action","request_author"]);
    let mut branches = vec![
        json!({"required":prepare,"properties":{"action":{"const":"prepare"},"request_id":false}}),
        closed(json!({"action":{"enum":["status","cancel"]},"request_id":{},"preview_key":{}}),
            &["action","request_id","preview_key"]),
    ];
    if keep {
        branches.push(closed(json!({"id":{},"preview_key":{},"name":{}}), &["id","preview_key","name"]));
    } else {
        branches[0]["properties"]["preview_key"] = false.into();
    }
    schema["oneOf"] = Value::Array(branches);
    schema
}

fn validate_span(span: &Value) -> Result<(), String> {
    fields(span, &["start","end"])?;
    if !matches!((span["start"].as_u64(), span["end"].as_u64()), (Some(start), Some(end)) if start < end) {
        return Err("invalid span".into());
    }
    Ok(())
}

fn proposal(path: &'static str, args: &Value) -> Result<Call, String> {
    let owner = if matches!(args["action"].as_str(), Some("status" | "cancel"))
        && args.get("request_id").is_some() && args.get("preview_key").is_some()
    {
        fields(args, &["action","request_id","preview_key"])?;
        uuid_field(args, "request_id")?;
        uuid_field(args, "preview_key")?
    } else if path == KEEP && args.get("action").is_none() {
        fields(args, &["id","preview_key","name"])?;
        text(args, "id")?;
        crate::voices::check_name(&text(args, "name")?)?;
        uuid_field(args, "preview_key")?
    } else {
        if args["action"] != "prepare" || args["request_author"] != true {
            return Err("transfer_window_only: only the author can approve a request".into());
        }
        match path {
            REFERENCE => {
                fields(args, &["action","request_author","name","source","span","lang","draft"])?;
                crate::voices::check_name(&text(args, "name")?)?;
                text(args, "lang")?;
                validate_span(&args["span"])?;
                if !matches!(args["source"].as_str(), Some("current" | "original"))
                    || args.get("draft").is_some_and(|v| !v.is_string())
                {
                    return Err("invalid reference".into());
                }
                Uuid::new_v4()
            }
            SUGGEST => {
                fields(args, &["action","request_author","input"])?;
                let input = &args["input"];
                fields(input, &["provider","text","operation"])?;
                text(input, "text")?;
                if !matches!(input["provider"].as_str(), Some("local" | "server" | "openrouter")) {
                    return Err("invalid provider".into());
                }
                let operation = &input["operation"];
                if operation != "punctuate" {
                    fields(operation, &["translate"])?;
                    let translate = &operation["translate"];
                    fields(translate, &["lang","duration_s"])?;
                    text(translate, "lang")?;
                    if !translate["duration_s"].as_f64().is_some_and(|seconds| seconds > 0.0) {
                        return Err("invalid duration_s".into());
                    }
                }
                Uuid::new_v4()
            }
            KEEP => {
                fields(args, &["action","request_author","id","preview_key","reference_id","generation","name"])?;
                for key in ["id","reference_id","generation"] {
                    text(args, key)?;
                }
                crate::voices::check_name(&text(args, "name")?)?;
                uuid_field(args, "preview_key")?
            }
            _ => return Err("invalid proposal route".into()),
        }
    };
    Ok(Call {
        method: Method::POST,
        path: path.into(),
        payload: Payload::Transfer { owner, body: Some(body_without(args, &["preview_key"])) },
    })
}

pub(super) fn tools() -> [Tool; 5] {
    [
        Tool {
            name: "voice_transfer_reference",
            description: "Ask the desktop author to review a local reference (mono frames, end exclusive). Prepare with request_author:true; status/cancel with request_id and private preview_key. No access to the cut.",
            schema: || proposal_schema(json!({"name":{"type":"string"},"source":{"enum":["current","original"]},
                "span":{"type":"object","additionalProperties":false,"properties":{"start":{"type":"integer","minimum":0},
                    "end":{"type":"integer","minimum":1}},"required":["start","end"]},
                "lang":{"type":"string"},"draft":{"type":"string"}}), &["name","source","span","lang"], false),
            call: |args| proposal(REFERENCE, args),
        },
        Tool {
            name: "voice_transfer_suggest",
            description: "Prepare a suggestion request with request_author:true. Only the desktop author can confirm the recipient and sending. Use request_id and private preview_key for status/cancel.",
            schema: || proposal_schema(json!({"input":{"type":"object","additionalProperties":false,
                "required":["provider","text","operation"],"properties":{
                    "provider":{"enum":["local","server","openrouter"]},"text":{"type":"string"},
                    "operation":{"oneOf":[{"const":"punctuate"},{"type":"object","additionalProperties":false,
                        "required":["translate"],"properties":{"translate":{"type":"object","additionalProperties":false,
                            "required":["lang","duration_s"],"properties":{"lang":{"type":"string"},
                                "duration_s":{"type":"number","exclusiveMinimum":0}}}}}]}
                }}}), &["input"], false),
            call: |args| proposal(SUGGEST, args),
        },
        Tool {
            name: "voice_transfer",
            description: "Preview a local reading (lang, text). For timbre/ref_text use the approved reference_id, generation, engine and private preview_key. Or convert authorized local audio (mode conversion, source and target identities with revisions, VC method route_id and generation, optional native frame span). Only for an available Seed-VC route, supply seed_vc with its release, target identities and explicit v2_vc options. For offline RVC use rvc only, target = packaged voice_id and target_revision = release_id, never a second recording. Keep preview_key private. Does not save.",
            schema: || {
                let mut schema = closed(json!({"source":{"type":"string"},"lang":{"type":"string"},
                    "text":{"type":"string","maxLength":240},"mode":{"type":"string","enum":["conversion","timbre","ref_text"]},
                    "preview_key":{"type":"string","format":"uuid"},"reference_id":{"type":"string"},
                    "engine":{"type":"string"},"seed":{"type":"integer","minimum":0},"automatic_stress":{"type":"boolean"},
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
                    closed(json!({"source":{},"lang":{},"text":{}}), &["source","lang","text"]),
                    closed(json!({"mode":{"enum":["timbre","ref_text"]},"preview_key":{},"source":{},"lang":{},"text":{},
                        "reference_id":{},"generation":{},"engine":{},"seed":{},"automatic_stress":{}}),
                        &["mode","preview_key","source","lang","text","reference_id","generation","engine"]),
                    {"required":["mode","source_revision","target","target_revision","method","generation"],
                        "additionalProperties":false,"properties":{"mode":{"const":"conversion"},"source":{},"source_revision":{},
                            "target":{},"target_revision":{},"method":{},"generation":{},"span":{},"seed_vc":{},"rvc":{}},
                        "not":{"required":["seed_vc","rvc"]}}
                ]);
                schema
            },
            call: |args| {
                let owner = if args["mode"] == "conversion" {
                    fields(args, &["source","source_revision","span","target","target_revision","method","generation","mode","seed_vc","rvc"])?;
                    for key in ["source_revision","target_revision","method","generation"] {
                        text(args, key)?;
                    }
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
                        validate_span(span)?;
                    }
                    Uuid::new_v4()
                } else {
                    crate::voices::check_name(&text(args, "source")?)?;
                    text(args, "lang")?;
                    if text(args, "text")?.chars().count() > 240 {
                        return Err("invalid transfer text".into());
                    }
                    if matches!(args["mode"].as_str(), Some("timbre" | "ref_text")) {
                        fields(args, &["mode","preview_key","source","reference_id","generation","engine","lang","text","seed","automatic_stress"])?;
                        for key in ["reference_id","generation","engine"] {
                            text(args, key)?;
                        }
                        if args.get("seed").is_some_and(|v| !v.is_u64())
                            || args.get("automatic_stress").is_some_and(|v| !v.is_boolean())
                        {
                            return Err("invalid trial options".into());
                        }
                        uuid_field(args, "preview_key")?
                    } else {
                        fields(args, &["source","lang","text"])?;
                        Uuid::new_v4()
                    }
                };
                Ok(Call {
                    method: Method::POST,
                    path: "/voices/transfer".into(),
                    payload: Payload::Transfer { owner, body: Some(body_without(args, &["preview_key"])) },
                })
            },
        },
        Tool {
            name: "voice_transfer_sample",
            description: "Get the local preview file with the completed job's result id and the original private preview_key.",
            schema: || closed(json!({"id":{"type":"string"},"preview_key":{"type":"string","format":"uuid"}}),
                &["id","preview_key"]),
            call: |args| {
                fields(args, &["id","preview_key"])?;
                Ok(Call {
                    method: Method::GET,
                    path: format!("/voices/transfer/sample?id={}", segment(&text(args, "id")?)),
                    payload: Payload::Transfer { owner: uuid_field(args, "preview_key")?, body: None },
                })
            },
        },
        Tool {
            name: "voice_transfer_keep",
            description: "Only after listening and explicit selection by the person. For a bound trial prepare an author request with request_author:true, exact id, key, reference_id, generation and fresh name; status/cancel with request_id and preview_key. Unbound previews save directly.",
            schema: || proposal_schema(json!({"id":{"type":"string"},
                "reference_id":{"type":"string"},"generation":{"type":"string"},
                "name":{"type":"string"}}), &["id","preview_key","reference_id","generation","name"], true),
            call: |args| proposal(KEEP, args),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::slots::conversion_fixture as fixture;
    use crate::voices;
    use std::fs;

    #[test]
    fn only_internal_agent_proposal_posts_carry_authority() {
        let key = Uuid::new_v4();
        for path in [REFERENCE, SUGGEST, KEEP, "/voices/transfer", "/voices/transfer/reveal", "/voices/transfer/sample"] {
            let mut request = Request::post(path).header(window::AGENT_HEADER, "1")
                .header("x-speech-window", "main").header("x-speech-client", key.to_string())
                .body(Body::empty()).unwrap();
            assert_eq!(proposal_owner(&request), None);
            request.extensions_mut().insert(Owner(key));
            assert_eq!(proposal_owner(&request), matches!(path, REFERENCE | SUGGEST | KEEP).then_some(key));
            *request.method_mut() = Method::GET;
            assert_eq!(proposal_owner(&request), None);
            *request.method_mut() = Method::POST;
            request.headers_mut().remove(window::AGENT_HEADER);
            assert_eq!(proposal_owner(&request), None);
        }
    }

    // Exercise the underlying conversion receipt separately: a bound save
    // without author review is no longer a public MCP call.
    async fn conversion_receipt(api: &Router, args: &Value) -> Result<Answer, String> {
        let call = Call {
            method: Method::POST,
            path: KEEP.into(),
            payload: Payload::Transfer {
                owner: uuid_field(args, "preview_key")?,
                body: Some(body_without(args, &["preview_key"])),
            },
        };
        route_answer(api.clone(), call, "voice_transfer_keep", args,
            |answer| journal_call("voice_transfer_keep", "", answer)).await
    }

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
        for (key,value) in [("source","../A"),("source","missing"),("source_revision","old"),("target","A"),("generation","old"),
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
        let missing = json!({"id":Uuid::new_v4().to_string(),"preview_key":sample["preview_key"]});
        assert_eq!(rpc(&api,"full","voice_transfer_sample",missing).await["result"]["isError"],true);
        let keep = json!({"name":"Copy","id":sample["id"],"preview_key":sample["preview_key"],
            "reference_id":result["recipe"]["reference_id"],"generation":"g1"});
        assert_eq!(rpc(&api,"full","voice_transfer_keep",keep.clone()).await["result"]["isError"],true);
        assert!(conversion_receipt(&api, &keep).await.is_err());
        let tool = tools().into_iter().find(|tool| tool.name == "voice_transfer_sample").unwrap();
        let audio = respond_with(api.clone(), (tool.call)(&sample).unwrap()).await.unwrap();
        assert_eq!(audio.status(), StatusCode::OK);
        let expected = reply_of(audio).await.unwrap().bytes;
        let mut stale = keep.clone();
        stale["reference_id"] = "old".into();
        assert_eq!(rpc(&api,"full","voice_transfer_keep",stale.clone()).await["result"]["isError"],true);
        assert!(conversion_receipt(&api, &stale).await.is_err());
        assert!(!dir.join("Copy.wav").exists());
        assert!(!journal.exists());
        let denied = rpc(&api,"full","voice_transfer_keep",keep.clone()).await;
        assert_eq!(denied["result"]["isError"], true);
        assert!(!dir.join("Copy.wav").exists());
        conversion_receipt(&api, &keep).await.unwrap();
        assert!(dir.join("Copy.wav").is_file());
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
        assert!(conversion_receipt(&api, &keep).await.is_err());
        assert_eq!(rpc(&api,"full","voice_transfer_keep",keep).await["result"]["isError"],true);
        assert_eq!(fs::read_to_string(journal).unwrap(), disk);
    }
}
