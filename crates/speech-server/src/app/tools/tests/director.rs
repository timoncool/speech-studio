use super::*;

const REVIEW: &str = "project_director_review";
const PREVIEWS: &str = "project_director_previews";
const FILE: &str = "project_director_preview_file";
const PRONUNCIATION: &str = "project_director_pronunciation";
const CANDIDATE: &str = "project_director_candidate";
const COMPARE: &str = "project_director_compare";
const DECISION: &str = "project_director_compare_decision";
const ANNOTATIONS: &str = "project_director_annotations";
const SAVE: &str = "project_director_annotation_save";
const DELETE: &str = "project_director_annotation_delete";
const SIGNAL: &str = "project_director_decision";
const BASELINE: &str = "0123456789abcdef0123456789abcdef";
const LIST: &str = "project_director_baselines";
const CREATE: &str = "project_director_baseline_create";
const REPLACE: &str = "project_director_baseline_replace";
const DIFF: &str = "project_director_baseline_compare";

pub(super) fn extend_samples(tool: &Tool, all: &mut Vec<Value>) {
    if tool.name == SAVE {
        for plan in [
            json!({"kind":"tempo","target_wpm":145}),
            json!({"kind":"pause","pause_ms":0}),
            json!({"kind":"note","text":" Hold. "}),
            json!({"kind":"reference","block_id":"other:section/3"}),
            json!({"kind":"reference","block_id":"b3","take":2}),
        ] {
            all.push(annotation(plan));
        }
    }
    if tool.name == COMPARE {
        for against in ["current","approved","baseline"] {
            let mut args = json!({"pid":"book","snapshot":"s2","block_id":"b1","candidate":2,"against":against});
            if against == "baseline" {
                args["baseline_id"] = json!(BASELINE);
            }
            all.push(args);
        }
    }
    if tool.name == REVIEW {
        all.extend([
            json!({"pid":"book"}),
            json!({"pid":"book","chapter":"ch1"}),
            json!({"pid":"book","ids":["b2","b1"],"threshold_pct":12.5}),
        ]);
    }
}

fn registered(name: &str) -> &'static Tool {
    let mut matches = tools().iter().filter(|tool| tool.name == name);
    let tool = matches.next().unwrap();
    assert!(matches.next().is_none(), "duplicate {name}");
    tool
}

fn annotation(plan: Value) -> Value {
    json!({"pid":"book","chapter":"ch1","start_id":"b1","end_id":"b2","plan":plan})
}

#[test]
fn planning_calls_keep_exact_bodies_ids_and_revision_zero() {
    let list = (registered(ANNOTATIONS).call)(&json!({"pid":"p +?#%"})).unwrap();
    assert_eq!(list.method, Method::GET);
    assert_eq!(list.path, "/projects/p%20%2B%3F%23%25/director/annotations");
    assert!(matches!(list.payload, Payload::None));
    let save = registered(SAVE);
    let schema = (save.schema)();
    let plans = schema["properties"]["plan"]["oneOf"].as_array().unwrap();
    assert_eq!(plans.len(), 4);
    for (plan, kind, field) in [
        (&plans[0],"tempo","target_wpm"), (&plans[1],"pause","pause_ms"),
        (&plans[2],"note","text"), (&plans[3],"reference","block_id"),
    ] {
        assert_eq!(plan["properties"]["kind"]["enum"], json!([kind]));
        assert_eq!(plan["required"], json!(["kind",field]));
        assert_eq!(plan["additionalProperties"], false);
    }
    assert_eq!(plans[0]["properties"]["target_wpm"]["minimum"], 1);
    assert_eq!(plans[1]["properties"]["pause_ms"]["maximum"], 10000);
    assert_eq!(plans[3]["properties"]["take"]["maximum"], u32::MAX);
    assert!(SKILL.contains("remove `take:null` before resubmitting"));
    assert!(SKILL.contains("explicit user confirmation before rebinding"));
    let chapter = (registered(REVIEW).call)(&json!({"pid":"book","chapter":" chapter:1 "})).unwrap();
    let Payload::Json(selection) = chapter.payload else { panic!("expected review selection") };
    assert_eq!(selection, json!({"chapter":" chapter:1 "}));
    let cases = samples(save, Path::new("synthetic.wav"));
    assert!((save.call)(&cases[0]).is_err());
    assert_eq!(cases.len(), 6);
    for args in &cases[1..] {
        let mut edit = args.clone();
        edit["id"] = json!(" cue:3 ");
        edit["revision"] = json!(0);
        edit["chapter"] = json!(" chapter:1 ");
        edit["start_id"] = json!(" section/2 ");
        for input in [args, &edit] {
            let call = (save.call)(input).unwrap();
            assert_eq!(call.method, Method::POST);
            assert_eq!(call.path, "/projects/book/director/annotations");
            let Payload::Json(body) = call.payload else { panic!("expected annotation") };
            let mut expected = input.clone();
            expected.as_object_mut().unwrap().remove("pid");
            assert_eq!(body, expected);
        }
    }
    for (revision, suffix) in [(None,""), (Some(0),"?revision=0"), (Some(12),"?revision=12")] {
        let mut args = json!({"pid":"p +","id":" a%20+?# "});
        if let Some(revision) = revision { args["revision"] = json!(revision); }
        let call = (registered(DELETE).call)(&args).unwrap();
        assert_eq!(call.method, Method::DELETE);
        assert_eq!(call.path, format!("/projects/p%20%2B/director/annotations/%20a%2520%2B%3F%23%20{suffix}"));
        assert!(matches!(call.payload, Payload::None));
    }
    let signal = registered(SIGNAL);
    assert_eq!((signal.schema)()["properties"]["decision"]["enum"], json!(["accept","fix","dismiss"]));
    for choice in ["accept","fix","dismiss"] {
        let mut expected = json!({"revision":0,"snapshot":"s1","fingerprint":"f1","decision":choice});
        if choice == "fix" { expected["remark"] = json!("  Slow down.  "); }
        let mut args = expected.clone();
        args["pid"] = json!("book");
        let call = (signal.call)(&args).unwrap();
        assert_eq!(call.method, Method::POST);
        assert_eq!(call.path, "/projects/book/director/decisions");
        let Payload::Json(body) = call.payload else { panic!("expected decision") };
        assert_eq!(body, expected);
    }
}

#[test]
fn planning_rejects_partial_mixed_and_foreign_arguments() {
    let note = annotation(json!({"kind":"note","text":"Hold."}));
    let signal = json!({"pid":"book","revision":0,"snapshot":"s1","fingerprint":"f1","decision":"accept"});
    for (name, args) in [
        (ANNOTATIONS,json!({"pid":"book"})), (SAVE,note.clone()),
        (DELETE,json!({"pid":"book","id":"a1"})), (SIGNAL,signal.clone()),
    ] {
        let tool = registered(name);
        assert!((tool.call)(&args).is_ok());
        for key in (tool.schema)()["required"].as_array().unwrap() {
            let mut invalid = args.clone();
            let key = key.as_str().unwrap();
            invalid.as_object_mut().unwrap().remove(key);
            assert!((tool.call)(&invalid).is_err(), "{name}: {key}");
            invalid[key] = json!(" ");
            assert!((tool.call)(&invalid).is_err());
        }
        for key in ["extra","path","url","api_key","body","pause_ms","qc","active","approve","ids","headers"] {
            let mut bad = args.clone();
            bad[key] = json!("x");
            assert!((tool.call)(&bad).is_err(), "{name}: {key}");
        }
        for invalid in [Value::Null,json!(-1),json!(1.5),json!("0")] {
            let mut bad = args.clone();
            bad["revision"] = invalid;
            assert!((tool.call)(&bad).is_err());
        }
        for id in ["","  ","."," .. ","a/b",r"C:\input.wav","file:clip.wav","https://example.invalid/a"] {
            for key in ["pid","id"] {
                let mut bad = args.clone();
                bad[key] = json!(id);
                assert!((tool.call)(&bad).is_err(), "{name}: {key}={id}");
            }
        }
    }
    for plan in [
        json!({}),json!({"kind":"other"}),json!({"kind":"note"}),json!({"kind":"note","text":" "}),
        json!({"kind":"note","text":"x","pid":"book"}),json!({"kind":"note","text":"x","target_wpm":1}),
        json!({"kind":"tempo","target_wpm":0}),json!({"kind":"tempo","target_wpm":4294967296u64}),
        json!({"kind":"pause","pause_ms":-1}),json!({"kind":"pause","pause_ms":10001}),
        json!({"kind":"pause","pause_ms":1.5}),json!({"kind":"reference","block_id":""}),
        json!({"kind":"reference","block_id":"b3","take":null}),json!({"kind":"reference","block_id":"b3","take":"1"}),
        json!({"kind":"reference","block_id":"b3","file":"input.wav"}),json!({"kind":"reference","block_id":"../other"}),
        json!({"kind":"reference","block_id":"https://example.invalid"}),json!({"kind":"reference","block_id":"input.wav"}),
    ] {
        assert!((registered(SAVE).call)(&annotation(plan.clone())).is_err(), "{plan}");
    }
    for (key, bad) in [
        ("decision",json!("approve")), ("decision",json!("all")), ("decision",json!(["fix"])),
        ("snapshot",json!("../other")), ("fingerprint",json!(["f1","f2"])), ("remark",Value::Null),
    ] {
        let mut args = signal.clone();
        args[key] = bad;
        assert!((registered(SIGNAL).call)(&args).is_err());
    }
    for location in [
        "file:clip.wav", "https:example.invalid", "127.0.0.1:8080", "stun:relay.example.org:3478",
        "mailto:editor@example.org", "data:,abc", "ms-settings:sound", "tel:+12025550123", "C:clip.wav",
    ] {
        let mut edit = note.clone();
        edit["id"] = json!(location);
        assert!((registered(SAVE).call)(&edit).is_err(), "{location}");
        assert!((registered(DELETE).call)(&json!({"pid":"book","id":location})).is_err(), "{location}");
        let reference = annotation(json!({"kind":"reference","block_id":location}));
        assert!((registered(SAVE).call)(&reference).is_err(), "{location}");
    }
}

#[test]
fn planning_journals_only_completed_changes_without_targets_or_step_data() {
    let marker = "privateDirectorMarker";
    let args = json!({"name":marker,"id":marker,"path":marker,"remark":marker,"fingerprint":marker,
        "plan":{"kind":"note","text":marker}});
    assert_eq!(DIRECTOR_WRITES, &[CREATE,REPLACE,SAVE,DELETE,SIGNAL]);
    for (name, reply) in [
        (SAVE,json!({"revision":1,"annotation":{"id":marker,"plan":args["plan"]}})),
        (DELETE,json!({"revision":1,"id":marker})),
        (SIGNAL,json!({"revision":1,"fingerprint":marker,"decision":"fix","remark":marker})),
    ] {
        let target = |answer: Option<&Value>| completed_target(name, "project", marker, answer);
        assert_eq!(target(Some(&reply)), Some(""));
        assert_eq!(target(None), None);
        assert_eq!(target(Some(&json!({"revision":1}))), None);
        for (key, value) in [
            ("changed",json!(false)), ("reused",json!(true)), ("done",json!(false)), ("revision",json!(0)),
            ("job_id",json!("pending")), ("error",json!("project_changed")), ("status",json!(409)),
        ] {
            let mut bad = reply.clone();
            bad[key] = value;
            assert_eq!(target(Some(&bad)), None);
        }
        assert_eq!(tool_step("step",name,&args)["args"], Value::Null);
        for result in [Ok(reply), Err(marker.to_owned())] {
            assert!(!tool_done("step",&result).to_string().contains(marker));
        }
    }
}

#[test]
fn only_director_replies_preserve_literal_ids_and_prose() {
    let id = r#"cue{"n":1}-A"#;
    let prose = r#"Hold {"beat":2} then breathe."#;
    let entry = json!({"id":id,"chapter":"ch1","start_id":"b1","end_id":"b2",
        "plan":{"kind":"note","text":prose},"session_key":"PRIVATE-key"});
    let list = json!({"revision":1,"annotations":[entry],"invalid_ids":[id],"grant":"PRIVATE-grant"});
    let direct = tool_result_copy(ANNOTATIONS, list);
    let batch = tool_result_copy("studio_batch", json!({"calls":[
        {"name":ANNOTATIONS,"result":direct},
        {"name":"job_get","result":{"detail":{"id":r#"failure: {"session_key":"PRIVATE-key"} after"#}}}
    ]}));
    assert!(!batch.to_string().contains("PRIVATE-"));
    assert_eq!(batch["calls"][1]["result"]["detail"]["id"], "failure: [private data omitted]");
    for reply in [&direct, &batch["calls"][0]["result"]] {
        assert_eq!(reply["invalid_ids"], json!([id]));
        let mut edit = reply["annotations"][0].clone();
        edit["pid"] = json!("book");
        edit["revision"] = reply["revision"].clone();
        let call = (registered(SAVE).call)(&edit).unwrap();
        let Payload::Json(body) = call.payload else { panic!("expected annotation") };
        assert_eq!(body["id"], id);
        assert_eq!(body["plan"]["text"], prose);
    }
}

async fn director_call(name: &str, args: &Value) -> Value {
    let Answer::Json(result) = run_for_agent(registered(name), args).await.unwrap() else {
        panic!("{name} must return JSON");
    };
    result
}

#[tokio::test]
async fn assembled_director_routes_guard_persist_and_round_trip_through_tools() {
    if !crate::mcp::isolated_test("app::tools::tests::director::assembled_director_routes_guard_persist_and_round_trip_through_tools") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let workspace = state.workspace.clone();
    let api = crate::app::build_router(state);
    let pid = "book";
    let mut book = crate::speech::from_text("Book", "Two words.", "Reader");
    book.settings.level_pieces = false;
    let chapter = &mut book.chapters[0];
    chapter.id = "ch1".into();
    chapter.blocks[0].id = "b1".into();
    let mut second = chapter.blocks[0].clone();
    second.id = "b2".into();
    chapter.blocks.push(second);
    crate::speech::save(&workspace, pid, &book).unwrap();

    for (method, path) in [
        ("GET","annotations"), ("POST","annotations"), ("DELETE","annotations/a1"), ("POST","decisions"),
    ] {
        let request = Request::builder().method(method).uri(format!("/projects/book/director/{path}"))
            .header(header::HOST,"outside.invalid").header(header::CONTENT_TYPE,"application/json")
            .body(Body::empty()).unwrap();
        assert_eq!(api.clone().oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    let project = json!({"pid":pid});
    let first = director_call(ANNOTATIONS, &project).await;
    assert_eq!(first["annotations"], json!([]));
    let note = r#"Hold {"beat":2} here."#;
    let body = json!({"chapter":"ch1","start_id":"b1","end_id":"b1","revision":first["revision"],
        "plan":{"kind":"note","text":note}});
    let request = Request::post("/projects/book/director/annotations")
        .header(header::HOST,"localhost").header(header::CONTENT_TYPE,"application/json")
        .body(Body::from(body.to_string())).unwrap();
    let response = api.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let saved: Value = serde_json::from_slice(&reply_of(response).await.unwrap().bytes).unwrap();
    let stored = crate::speech::load(&workspace, pid).unwrap();
    assert_eq!(stored.chapters, book.chapters);
    assert_eq!(json!(stored.director)["annotations"][0]["intent"], body["plan"]);
    let request = Request::get("/projects/book/director/annotations")
        .header(header::HOST,"localhost").body(Body::empty()).unwrap();
    let response = api.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let reopened: Value = serde_json::from_slice(&reply_of(response).await.unwrap().bytes).unwrap();
    let list = director_call(ANNOTATIONS, &project).await;
    assert_eq!(list, reopened);
    assert_eq!(list["annotations"], json!([saved["annotation"]]));
    assert_eq!(list["revision"], saved["revision"]);
    let id = &saved["annotation"]["id"];
    let mut edit = annotation(json!({"kind":"pause","pause_ms":350}));
    edit["id"] = id.clone();
    edit["revision"] = list["revision"].clone();
    let updated = director_call(SAVE, &edit).await;
    assert_eq!(&updated["annotation"]["id"], id);
    let stale = json!({"pid":pid,"id":id,"revision":list["revision"]});
    let response = respond_with(api.clone(), (registered(DELETE).call)(&stale).unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let batch = director_call("studio_batch", &json!({"calls":[
        {"name":SAVE,"arguments":edit},{"name":ANNOTATIONS,"arguments":project}
    ]})).await;
    assert_eq!(batch["calls"].as_array().unwrap().len(), 1);
    assert!(batch["calls"][0]["error"].as_str().unwrap().contains(crate::app::PROJECT_CHANGED));
    let list = director_call(ANNOTATIONS, &project).await;
    assert_eq!(list["annotations"], json!([updated["annotation"]]));
    assert_eq!(list["revision"], updated["revision"]);
    let deleted = director_call(DELETE, &json!({"pid":pid,"id":id,"revision":list["revision"]})).await;
    assert_eq!(&deleted["id"], id);
    assert_eq!(crate::speech::load(&workspace, pid).unwrap(), book);
    assert_eq!(director_call(ANNOTATIONS, &project).await["annotations"], json!([]));

    let takes = workspace.join(pid).join("takes");
    std::fs::create_dir_all(&takes).unwrap();
    for (index, block) in book.chapters[0].blocks.iter_mut().enumerate() {
        let file = format!("{index}.wav");
        crate::audio::wavio::write_mono_f32(&takes.join(&file), &vec![0.25; 24000], 24000).unwrap();
        let mut timed = vec![("Two",0.1,0.3), ("words",0.5,0.8)];
        if index == 1 { timed.push(("third",0.85,0.95)); }
        // Synthetic takes have no synthesis key; only approved ones enter the review montage.
        block.active = Some(1);
        block.review = "approved".into();
        block.approved_take = Some(1);
        block.takes.push(serde_json::from_value(json!({
            "n":1,"file":file,"text":block.text,"duration":1.0,"qc":{"timed":timed}
        })).unwrap());
    }
    crate::speech::save(&workspace, pid, &book).unwrap();
    let report = director_call(REVIEW, &project).await;
    assert_eq!(report["coverage"]["audible"], 2, "{report}");
    assert_eq!(report["coverage"]["measured"], 2, "{report}");
    let fingerprint = &report["signals"][0]["fingerprint"];
    assert!(fingerprint.is_string(), "{report}");
    let remark = r#"Listen after {"beat":2} again."#;
    let choice = json!({"pid":pid,"revision":report["revision"],"snapshot":report["snapshot"],
        "fingerprint":fingerprint,"decision":"fix","remark":remark});
    let decision = director_call(SIGNAL, &choice).await;
    assert_eq!(decision["remark"], remark);
    let stale = respond_with(api, (registered(SIGNAL).call)(&choice).unwrap()).await.unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let reread = director_call("studio_batch", &json!({"calls":[{"name":REVIEW,"arguments":project}]})).await;
    let review = &reread["calls"][0]["result"];
    assert_eq!(review["revision"], decision["revision"]);
    assert_eq!(&review["signals"][0]["fingerprint"], fingerprint);
    assert_eq!(review["signals"][0]["decision"], json!({"decision":"fix","remark":remark}));
    assert!(review["signals"].as_array().unwrap().len() >= 2);
    assert!(review["signals"][1].get("decision").is_none());
    assert_eq!(crate::speech::load(&workspace, pid).unwrap().chapters, book.chapters);
}

#[test]
fn director_routes_and_catalog_match_both_ways() {
    let mut routes: Vec<_> = router_routes().into_iter().filter(|(_, path)| path.contains("/director/")).collect();
    let mut names: Vec<_> = tools().iter().filter(|tool| tool.name.starts_with("project_director_")).collect();
    for (name, method, action, required, optional) in [
        (ANNOTATIONS, "GET", "annotations", vec!["pid"], vec![]),
        (SAVE, "POST", "annotations", vec!["pid","chapter","start_id","end_id","plan"], vec!["revision","id"]),
        (DELETE, "DELETE", "annotations/{id}", vec!["pid","id"], vec!["revision"]),
        (SIGNAL, "POST", "decisions", vec!["pid","revision","snapshot","fingerprint","decision"], vec!["remark"]),
    ] {
        let tool = registered(name);
        let schema = (tool.schema)();
        assert_eq!(schema["required"], json!(required));
        assert_eq!(schema["additionalProperties"], false);
        let properties = schema["properties"].as_object().unwrap();
        assert_eq!(properties.len(), required.len() + optional.len());
        for key in required.into_iter().chain(optional) {
            let kind = match key { "revision" => "integer", "plan" => "object", _ => "string" };
            assert_eq!(properties[key]["type"], kind);
        }
        assert!(SKILL.contains(&format!("`{name}`")));
        let hints = annotations(name);
        let read = name == ANNOTATIONS;
        assert_eq!(hints["readOnlyHint"], read);
        assert_eq!(hints["idempotentHint"], read);
        assert_eq!(hints["destructiveHint"], !read);
        assert_eq!(hints["openWorldHint"], false);
        let entries: Vec<_> = JOURNAL.iter().copied().filter(|entry| entry.0 == name).collect();
        if read {
            assert!(entries.is_empty());
        } else {
            assert_eq!(entries, [(name,"update","project")]);
        }
        let pattern = format!("/projects/{{pid}}/director/{action}");
        let file = Path::new("synthetic.wav");
        let reached = reached_by(tool, file);
        assert!(!reached.is_empty());
        assert!(reached.iter().all(|(m, path)| m == method && route_of(&pattern, path)));
        let serving: Vec<_> = tools().iter().filter(|candidate| candidate.name.starts_with("project_director_"))
            .filter(|candidate| reached_by(candidate, file).iter().any(|(m, path)| m == method && route_of(&pattern, path)))
            .map(|candidate| candidate.name).collect();
        assert_eq!(serving, [name]);
        let index = routes.iter().position(|(m, path)| m == method && path == &pattern).unwrap();
        routes.remove(index);
        names.retain(|candidate| candidate.name != name);
    }
    for (name, action, required, optional) in [
        (PRONUNCIATION, "pronunciation", vec!["pid","snapshot","block_id","take"], vec![]),
        (CANDIDATE, "candidates", vec!["pid","snapshot","block_id"], vec!["voice","rate","check"]),
        (COMPARE, "compare", vec!["pid","snapshot","block_id","candidate","against"], vec!["baseline_id"]),
        (DECISION, "compare/decision", vec!["pid","comparison_token","choice"], vec![]),
    ] {
        let tool = registered(name);
        let schema = (tool.schema)();
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(required));
        let properties = schema["properties"].as_object().unwrap();
        assert_eq!(properties.len(), required.len() + optional.len());
        for key in required.iter().chain(&optional) {
            let kind = match *key {
                "take" | "candidate" => "integer",
                "rate" => "number",
                "check" => "boolean",
                _ => "string",
            };
            assert_eq!(properties[*key]["type"], kind);
        }
        assert!(SKILL.contains(&format!("`{name}`")));
        let hints = annotations(name);
        let read = matches!(name, PRONUNCIATION | COMPARE);
        assert_eq!(hints["readOnlyHint"], read);
        assert_eq!(hints["idempotentHint"], read);
        assert_eq!(hints["destructiveHint"], name == DECISION);
        assert_eq!(hints["openWorldHint"], name == CANDIDATE);
        let entries: Vec<_> = JOURNAL.iter().copied().filter(|entry| entry.0 == name).collect();
        if name == DECISION {
            assert_eq!(entries, [(name,"update","project")]);
        } else {
            assert!(entries.is_empty());
        }
        let pattern = format!("/projects/{{pid}}/director/{action}");
        let file = Path::new("synthetic.wav");
        let reached = reached_by(tool, file);
        assert!(!reached.is_empty());
        assert!(reached.iter().all(|(m, path)| m == "POST" && route_of(&pattern, path)));
        let serving: Vec<_> = tools().iter().filter(|candidate| candidate.name.starts_with("project_director_"))
            .filter(|candidate| reached_by(candidate, file).iter().any(|(m, path)| m == "POST" && route_of(&pattern, path)))
            .map(|candidate| candidate.name).collect();
        assert_eq!(serving, [name]);
        let index = routes.iter().position(|(m, path)| m == "POST" && path == &pattern).unwrap();
        routes.remove(index);
        names.retain(|candidate| candidate.name != name);
    }
    assert_eq!(routes.len(), 7);
    assert_eq!(names.len(), 7);
    for (name, method, action, fields) in [
        (LIST, "GET", "baselines", vec!["pid","chapter"]),
        (CREATE, "POST", "baselines", vec!["pid","chapter","name","snapshot","revision"]),
        (REPLACE, "PUT", "baselines/{id}", vec!["pid","id","chapter","name","snapshot","revision","baseline_revision"]),
        (DIFF, "POST", "baselines/{id}/compare", vec!["pid","id","chapter","snapshot"]),
    ] {
        let tool = registered(name);
        let schema = (tool.schema)();
        assert_eq!(schema["required"], json!(fields));
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"].as_object().unwrap().len(), fields.len());
        for field in fields {
            let property = &schema["properties"][field];
            if field.ends_with("revision") {
                assert_eq!(property["type"], "integer");
                assert_eq!(property["minimum"], 0);
            } else {
                assert_eq!(property["type"], "string");
            }
        }
        assert!(SKILL.contains(&format!("`{name}`")));
        let hints = annotations(name);
        let read = matches!(name, LIST | DIFF);
        assert_eq!(hints["readOnlyHint"], read);
        assert_eq!(hints["idempotentHint"], read);
        assert_eq!(hints["destructiveHint"], name == REPLACE);
        assert_eq!(hints["openWorldHint"], false);
        let entries: Vec<_> = JOURNAL.iter().copied().filter(|entry| entry.0 == name).collect();
        if read {
            assert!(entries.is_empty());
        } else {
            assert_eq!(entries, [(name,"update","project")]);
        }
        let pattern = format!("/projects/{{pid}}/director/{action}");
        let file = Path::new("synthetic.wav");
        let reached = reached_by(tool, file);
        assert!(!reached.is_empty());
        assert!(reached.iter().all(|(m, path)| m == method && route_of(&pattern, path)));
        let serving: Vec<_> = names.iter().filter(|candidate| {
            reached_by(candidate, file).iter().any(|(m, path)| m == method && route_of(&pattern, path))
        }).map(|candidate| candidate.name).collect();
        assert_eq!(serving, [name]);
        let index = routes.iter().position(|(m, path)| m == method && path == &pattern).unwrap();
        routes.remove(index);
        names.retain(|candidate| candidate.name != name);
    }
    assert_eq!(routes.len(), 3);
    assert_eq!(names.len(), 3);
    for (name, method, action, required, optional) in [
        (REVIEW, "POST", "review", vec!["pid"], vec!["chapter","ids","threshold_pct"]),
        (PREVIEWS, "POST", "previews", vec!["pid","snapshot","join_ids"], vec![]),
        (FILE, "GET", "previews/{token}", vec!["pid","token"], vec![]),
    ] {
        let tool = registered(name);
        let schema = (tool.schema)();
        assert_eq!(schema["required"], json!(required));
        let properties = schema["properties"].as_object().unwrap();
        assert_eq!(properties.len(), required.len() + optional.len());
        for key in required.into_iter().chain(optional) {
            assert!(properties.contains_key(key));
        }
        assert!(SKILL.contains(&format!("`{name}`")));
        assert!(!JOURNAL.iter().any(|(entry, _, _)| *entry == name));
        let hints = annotations(name);
        assert_eq!(hints["readOnlyHint"], true);
        assert_eq!(hints["idempotentHint"], true);
        assert_eq!(hints["destructiveHint"], false);
        assert_eq!(hints["openWorldHint"], false);

        let pattern = format!("/projects/{{pid}}/director/{action}");
        assert!(routes.contains(&(method.to_string(), pattern.clone())));
        let file = Path::new("synthetic.wav");
        let reached = reached_by(tool, file);
        assert!(!reached.is_empty());
        assert!(reached.iter().all(|(m, path)| m == method && route_of(&pattern, path)));
        let serving: Vec<_> = names.iter().filter(|candidate| {
            reached_by(candidate, file).iter().any(|(m, path)| m == method && route_of(&pattern, path))
        }).map(|candidate| candidate.name).collect();
        assert_eq!(serving, [name]);
    }
}

#[test]
fn baseline_calls_keep_versions_snapshots_and_identifiers_separate() {
    let chapter = "c +?#%&";
    let label = "Глава +?#%&";
    for (name, method, suffix, expected) in [
        (LIST, Method::GET, "?chapter=c%20%2B%3F%23%25%26", Value::Null),
        (CREATE, Method::POST, "", json!({"chapter":chapter,"name":label,"snapshot":"s1","revision":0})),
        (DIFF, Method::POST, "/i%20%2B%3F%23%25/compare", json!({"chapter":chapter,"snapshot":"s2"})),
        (REPLACE, Method::PUT, "/i%20%2B%3F%23%25", json!({
            "chapter":chapter,"name":label,"snapshot":"s2","revision":3,"baseline_revision":0
        })),
    ] {
        let tool = registered(name);
        let mut args = if name == LIST { json!({"chapter":chapter}) } else { expected.clone() };
        args["pid"] = json!("p +");
        if matches!(name, DIFF | REPLACE) {
            args["id"] = json!("i +?#%");
        }
        let call = (tool.call)(&args).unwrap();
        assert_eq!(call.method, method);
        assert_eq!(call.path, format!("/projects/p%20%2B/director/baselines{suffix}"));
        match call.payload {
            Payload::None => assert_eq!(name, LIST),
            Payload::Json(body) if name != LIST => assert_eq!(body, expected),
            _ => panic!("{name}"),
        }
        assert_eq!(tool_step("one", name, &args)["args"], Value::Null);
        for key in args.as_object().unwrap().keys() {
            let mut bad = args.clone();
            bad.as_object_mut().unwrap().remove(key);
            assert!((tool.call)(&bad).is_err(), "{name}: {key}");
            let mut invalid = vec![Value::Null, json!(" "), json!(""), json!({})];
            if key.ends_with("revision") {
                invalid.extend([json!(-1), json!(1.5), json!("0")]);
            } else if matches!(key.as_str(), "pid" | "id" | "name") {
                invalid.extend([json!("."), json!(".."), json!("a/b"), json!("https://invalid"), json!(r"C:\x")]);
            }
            for value in invalid {
                bad[key] = value;
                assert!((tool.call)(&bad).is_err(), "{name}: {bad}");
            }
        }
        for key in ["id","path","name","revision","baseline_revision","snapshot","api_key","text","token"] {
            if args.get(key).is_none() {
                let mut bad = args.clone();
                bad[key] = json!("PRIVATE");
                assert!((tool.call)(&bad).is_err());
            }
        }
    }
}

#[test]
fn baseline_projection_keeps_saved_measurements_and_unavailable_sources() {
    let comparison = json!({
        "baseline":{"id":BASELINE,"snapshot":"old","baseline_revision":2},
        "snapshot":"now","revision":4,"moves":[{"before":[0,1],"after":[1,2]}],
        "blocks":[
            {"id":"b","kind":"changed","moved":true,
                "before":{"source":"changed","status":"ready","take":1,"wpm":120,"word_count":2},
                "after":{"source":"available","status":"ready","take":2,"wpm":null,"reason":"no_timings"}},
            {"id":"c","kind":"removed","before":{"source":"missing","seconds":1.5},"after":null}
        ]
    });
    assert_eq!(shape(DIFF, &json!({}), tool_result_copy(DIFF, comparison.clone())), comparison);
}

#[test]
fn only_completed_baseline_writes_have_an_empty_journal_target() {
    for name in [CREATE, REPLACE] {
        let target = |answer: Option<&Value>| completed_target(name, "project", "PRIVATE", answer);
        let mut reply = json!({"revision":3,"baseline":{"id":BASELINE,"baseline_revision":3,"name":"PRIVATE"}});
        assert_eq!(target(Some(&reply)), Some(""));
        assert_eq!(target(None), None);
        assert_eq!(target(Some(&json!({"error":"baseline_changed","status":409}))), None);
        reply["reused"] = json!(true);
        assert_eq!(target(Some(&reply)), None);
    }
}

#[tokio::test]
async fn chapter_baselines_round_trip_through_the_studio() {
    async fn agent(name: &str, args: &Value) -> Value {
        let Answer::Json(value) = run_for_agent(registered(name), args).await.unwrap() else {
            panic!("expected JSON from {name}");
        };
        value
    }

    if !crate::mcp::isolated_test("app::tools::tests::director::chapter_baselines_round_trip_through_the_studio") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let pid = "baseline1";
    let mut book = crate::speech::from_text("Book", "Original.", "Reader");
    let chapter = book.chapters[0].id.clone();
    crate::speech::save(&state.workspace, pid, &book).unwrap();
    let api = crate::build_router(state.clone());
    let scope = json!({"pid":pid,"chapter":chapter});
    let path = (registered(LIST).call)(&scope).unwrap().path;
    let denied = Request::get(&path).header(header::HOST, "127.0.0.1")
        .header(header::ORIGIN, "https://foreign.invalid").body(Body::empty()).unwrap();
    assert_eq!(api.clone().oneshot(denied).await.unwrap().status(), StatusCode::FORBIDDEN);
    let read = Request::get(&path).header(header::HOST, "127.0.0.1").body(Body::empty()).unwrap();
    let response = api.clone().oneshot(read).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let first: Value = serde_json::from_slice(&reply_of(response).await.unwrap().bytes).unwrap();
    assert_eq!(first["baselines"], json!([]));
    let create = |list: &Value| json!({"pid":pid,"chapter":chapter,"name":"Глава +?#",
        "snapshot":list["snapshot"],"revision":list["revision"]});
    let request = Request::post(format!("/projects/{pid}/director/baselines"))
        .header(header::HOST, "127.0.0.1").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"chapter":chapter,"name":"Глава +?#",
            "snapshot":first["snapshot"],"revision":first["revision"]}).to_string())).unwrap();
    let response = api.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let saved: Value = serde_json::from_slice(&reply_of(response).await.unwrap().bytes).unwrap();
    let id = &saved["baseline"]["id"];
    assert!(id.is_string());
    let list = agent(LIST, &scope).await;
    assert_eq!(list["baselines"][0], saved["baseline"]);
    let second = agent(CREATE, &create(&list)).await;
    assert_ne!(second["baseline"]["id"], *id);
    let mut extra = crate::speech::from_text("Extra", "Inserted.", "Reader");
    book.chapters[0].blocks.insert(0, extra.chapters[0].blocks.remove(0));
    crate::speech::save(&state.workspace, pid, &book).unwrap();
    let current = agent(LIST, &scope).await;
    assert_eq!(current["baselines"].as_array().unwrap().len(), 2);
    assert_ne!(current["snapshot"], first["snapshot"]);
    let compare = json!({"pid":pid,"chapter":chapter,"id":id,"snapshot":current["snapshot"]});
    let diff = agent(DIFF, &compare).await;
    assert_eq!(diff["baseline"]["snapshot"], first["snapshot"]);
    assert_eq!(diff["snapshot"], current["snapshot"]);
    assert_eq!(diff["blocks"][0]["kind"], "added");
    assert_eq!(diff["blocks"][1]["kind"], "unchanged");
    let mut replace = create(&current);
    replace["id"] = id.clone();
    replace["baseline_revision"] = saved["baseline"]["baseline_revision"].clone();
    let updated = agent(REPLACE, &replace).await;
    assert_eq!(updated["baseline"]["id"], *id);
    let conflict = respond_with(api.clone(), (registered(REPLACE).call)(&replace).unwrap()).await.unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let after = agent(LIST, &scope).await;
    assert_eq!(after["revision"], updated["revision"]);
    let entries = after["baselines"].as_array().unwrap();
    assert!(entries.contains(&updated["baseline"]) && entries.contains(&second["baseline"]));
}

#[test]
fn director_comparison_calls_are_exact_and_steps_private() {
    let compare = (registered(COMPARE).schema)();
    assert_eq!(compare["properties"]["against"]["enum"], json!(["current","approved","baseline"]));
    assert_eq!(compare["if"]["properties"]["against"]["const"], "baseline");
    assert_eq!(compare["then"]["required"], json!(["baseline_id"]));
    assert_eq!(compare["else"]["not"]["required"], json!(["baseline_id"]));
    let decision = (registered(DECISION).schema)();
    assert_eq!(decision["properties"]["choice"]["enum"], json!(["a","b","tie","close"]));
    let mut cases = vec![
        (PRONUNCIATION, "pronunciation", json!({"snapshot":"s1","block_id":"b1","take":1})),
        (CANDIDATE, "candidates", json!({"snapshot":"s1","block_id":"b1"})),
        (CANDIDATE, "candidates", json!({"snapshot":"s1","block_id":"b1","check":false})),
        (CANDIDATE, "candidates", json!({"snapshot":"s1","block_id":"b1","voice":"Private +","rate":1.1,"check":true})),
    ];
    for against in ["current","approved","baseline"] {
        let mut body = json!({"snapshot":"s2","block_id":"b1","candidate":2,"against":against});
        if against == "baseline" {
            body["baseline_id"] = json!(BASELINE);
        }
        cases.push((COMPARE, "compare", body));
    }
    for choice in ["a","b","tie","close"] {
        cases.push((DECISION, "compare/decision", json!({"comparison_token":"opaque+?#%","choice":choice})));
    }
    for (name, action, expected) in cases {
        let tool = registered(name);
        let mut args = expected.clone();
        args["pid"] = json!("p +?#%");
        let call = (tool.call)(&args).unwrap();
        assert_eq!(call.method, Method::POST);
        assert_eq!(call.path, format!("/projects/p%20%2B%3F%23%25/director/{action}"));
        let Payload::Json(body) = call.payload else { panic!("expected JSON") };
        assert_eq!(body, expected);
        assert_eq!(tool_step("one", name, &args), json!({"type":"tool","id":"one","name":name,"args":null}));
        for answer in [Ok(body.clone()), Err(body.to_string())] {
            assert_eq!(tool_done("one", &answer), json!({"type":"tool_done","id":"one","ok":answer.is_ok(),"summary":""}));
        }
        for key in (tool.schema)()["required"].as_array().unwrap() {
            let mut bad = args.clone();
            let key = key.as_str().unwrap();
            bad.as_object_mut().unwrap().remove(key);
            assert!((tool.call)(&bad).is_err());
            bad[key] = json!(" ");
            assert!((tool.call)(&bad).is_err());
        }
        for key in ["engine","settings","text","path","approve","api_key","revision","take"] {
            if args.get(key).is_none() {
                let mut bad = args.clone();
                bad[key] = json!(3);
                assert!((tool.call)(&bad).is_err());
            }
        }
        for pid in [".","..","a/b","https://example.invalid"] {
            args["pid"] = json!(pid);
            assert!((tool.call)(&args).is_err());
        }
    }
}

#[test]
fn director_rejects_invalid_options_and_ambiguous_decisions() {
    for invalid in [json!(-1), json!(1.1), json!(4294967296u64), json!("2"), Value::Null] {
        assert!((registered(PRONUNCIATION).call)(&json!({"pid":"p","snapshot":"s","block_id":"b","take":invalid})).is_err());
        assert!((registered(COMPARE).call)(&json!({"pid":"p","snapshot":"s","block_id":"b","candidate":invalid,"against":"current"})).is_err());
    }
    for mut args in [
        json!({"voice":""}), json!({"voice":null}), json!({"voice":"../file"}), json!({"rate":"1"}),
        json!({"rate":0}), json!({"rate":null}), json!({"check":"false"}), json!({"check":null}),
    ] {
        args["pid"] = json!("p");
        args["snapshot"] = json!("s");
        args["block_id"] = json!("b");
        assert!((registered(CANDIDATE).call)(&args).is_err());
    }
    for mut args in [
        json!({"against":"other"}), json!({"against":"baseline"}), json!({"against":"baseline","baseline_id":""}),
        json!({"against":"baseline","baseline_id":[BASELINE]}), json!({"against":"baseline","baseline_id":"bad"}),
        json!({"against":"current","baseline_id":BASELINE}), json!({"against":"approved","baseline_id":BASELINE}),
        json!({"against":"approved","baseline_id":null}),
    ] {
        args["pid"] = json!("p");
        args["snapshot"] = json!("s");
        args["block_id"] = json!("b");
        args["candidate"] = json!(2);
        assert!((registered(COMPARE).call)(&args).is_err());
    }
    for choice in [json!("A"), json!("auto"), json!(" a "), json!(1), Value::Null] {
        assert!((registered(DECISION).call)(&json!({"pid":"p","comparison_token":"t","choice":choice})).is_err());
    }
    for token in ["..","../a","https://example.invalid"] {
        assert!((registered(DECISION).call)(&json!({"pid":"p","comparison_token":token,"choice":"b"})).is_err());
    }
}

#[test]
fn comparison_journal_needs_a_confirmed_change_and_has_no_target() {
    let target = |answer: Option<&Value>| completed_target(DECISION, "project", "PRIVATE", answer);
    assert_eq!(target(None), None);
    for reply in [
        json!({"changed":false,"active":1}), json!({"changed":false,"active":null}),
        json!({"active":2}), json!({"changed":true}), json!({"job_id":"j"}),
        json!({"error":"snapshot_changed","status":409}), json!({"changed":true,"active":2,"reused":true}),
        json!({"changed":true,"active":2,"done":false}),
    ] {
        assert_eq!(target(Some(&reply)), None);
    }
    assert_eq!(target(Some(&json!({"changed":true,"active":2}))), Some(""));
    let pair = json!({"comparison_token":"opaque","interval":[0,20],"a":{"url":"/a"},"b":{"url":"/b"}});
    assert_eq!(shape(COMPARE, &json!({}), redact(pair.clone())), pair);
}

#[test]
fn review_samples_keep_the_conflict_and_cover_each_valid_scope() {
    let tool = registered(REVIEW);
    let schema = (tool.schema)();
    assert_eq!(schema["properties"]["chapter"]["type"], "string");
    assert_eq!(schema["properties"]["threshold_pct"]["exclusiveMinimum"], 0);
    assert_eq!(schema["properties"]["ids"]["uniqueItems"], true);
    let cases = samples(tool, Path::new("synthetic.wav"));
    assert_eq!(cases[0], json!({"pid":"x1","chapter":"x1","ids":["x1"],"threshold_pct":1.5}));
    assert!((tool.call)(&cases[0]).is_err());
    for (args, expected) in cases[1..].iter().zip([
        json!({}), json!({"chapter":"ch1"}), json!({"ids":["b2","b1"],"threshold_pct":12.5})
    ]) {
        let mut args = args.clone();
        args["revision"] = json!(42);
        args["text"] = json!("ignored");
        let call = (tool.call)(&args).unwrap();
        assert_eq!(call.method, Method::POST);
        assert_eq!(call.path, "/projects/book/director/review");
        let Payload::Json(body) = call.payload else { panic!("expected JSON") };
        assert_eq!(body, expected);
    }
    assert!(cases.len() >= 4);
    for bad in [
        json!({"chapter":""}), json!({"chapter":1}), json!({"ids":[]}), json!({"ids":[" "]}),
        json!({"ids":["b","b"]}), json!({"ids":[1]}), json!({"ids":"b"}),
        json!({"threshold_pct":0}), json!({"threshold_pct":-1}), json!({"threshold_pct":"20"}),
        json!({"threshold_pct":null}),
    ] {
        let mut args = bad;
        args["pid"] = json!("book");
        assert!((tool.call)(&args).is_err(), "{args}");
    }
}

#[test]
fn preview_batches_require_snapshot_and_preserve_order() {
    let tool = registered(PREVIEWS);
    let schema = (tool.schema)();
    let joins = &schema["properties"]["join_ids"];
    assert_eq!(joins["minItems"], 1);
    assert_eq!(joins["maxItems"], 16);
    assert_eq!(joins["uniqueItems"], true);
    for count in [1, 16, 17] {
        let ids: Vec<_> = (0..count).rev().map(|i| format!("j{i}")).collect();
        let args = json!({"pid":"book","snapshot":"s1","join_ids":ids,"token":"ignore","revision":1});
        let result = (tool.call)(&args);
        if count == 17 {
            assert!(result.is_err());
            continue;
        }
        let call = result.unwrap();
        assert_eq!(call.method, Method::POST);
        assert_eq!(call.path, "/projects/book/director/previews");
        let Payload::Json(body) = call.payload else { panic!("expected JSON") };
        assert_eq!(body, json!({"snapshot":"s1","join_ids":ids}));
    }
    for ids in [json!([]), json!(["j","j"]), json!([""]), json!([1]), json!("j")] {
        assert!((tool.call)(&json!({"pid":"book","snapshot":"s1","join_ids":ids})).is_err());
    }
    for args in [
        json!({"pid":"book","snapshot":"s1"}), json!({"pid":"book","revision":1,"join_ids":["j"]}),
        json!({"pid":"book","snapshot":" ","join_ids":["j"]}), json!({"pid":"book","snapshot":1,"join_ids":["j"]}),
    ] {
        assert!((tool.call)(&args).is_err());
    }
}

#[test]
fn preview_file_is_a_local_wav_get_with_single_escaped_components() {
    let file = registered(FILE);
    let call = (file.call)(&json!({"pid":"p +","token":"t?#%","range":"bytes=0-3","url":"ignored"})).unwrap();
    assert_eq!(call.method, Method::GET);
    assert_eq!(call.path, "/projects/p%20%2B/director/previews/t%3F%23%25");
    assert!(matches!(call.payload, Payload::None));
    assert!(is_file_answer("audio/wav"));
    assert!((file.call)(&json!({"pid":"book"})).is_err());
    for bad in ["", " ", ".", "..", "../clip", "a/b", r"C:\clip.wav", "https://example.invalid/t"] {
        assert!((file.call)(&json!({"pid":"book","token":bad})).is_err());
        for name in [REVIEW, PREVIEWS, FILE] {
            let args = json!({"pid":bad,"token":"t","snapshot":"s1","join_ids":["j"]});
            assert!((registered(name).call)(&args).is_err());
        }
    }
}
