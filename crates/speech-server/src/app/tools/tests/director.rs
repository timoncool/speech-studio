use super::*;

const REVIEW: &str = "project_director_review";
const PREVIEWS: &str = "project_director_previews";
const FILE: &str = "project_director_preview_file";

pub(super) fn extend_samples(tool: &Tool, all: &mut Vec<Value>) {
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
    let routes: Vec<_> = router_routes().into_iter().filter(|(_, path)| path.contains("/director/")).collect();
    assert_eq!(routes.len(), 3);
    let names: Vec<_> = tools().iter().filter(|tool| tool.name.starts_with("project_director_")).collect();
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
