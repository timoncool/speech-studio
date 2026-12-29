use super::*;

const REVIEW: &str = "project_director_review";
const PREVIEWS: &str = "project_director_previews";
const FILE: &str = "project_director_preview_file";
const PRONUNCIATION: &str = "project_director_pronunciation";
const CANDIDATE: &str = "project_director_candidate";
const COMPARE: &str = "project_director_compare";
const DECISION: &str = "project_director_compare_decision";
const BASELINE: &str = "0123456789abcdef0123456789abcdef";

pub(super) fn extend_samples(tool: &Tool, all: &mut Vec<Value>) {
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

#[test]
fn director_routes_and_catalog_match_both_ways() {
    let mut routes: Vec<_> = router_routes().into_iter().filter(|(_, path)| path.contains("/director/")).collect();
    let mut names: Vec<_> = tools().iter().filter(|tool| tool.name.starts_with("project_director_")).collect();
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
