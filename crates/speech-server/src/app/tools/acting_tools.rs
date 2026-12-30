use super::*;

fn target() -> Value {
    let variant = |modes: &[&str], fields: &[&str]| {
        let mut properties = json!({"mode":{"type":"string","enum":modes}});
        let mut required = vec!["mode"];
        for &field in fields {
            required.push(field);
            properties[field] = match field {
                "take" => json!({"type":"integer","minimum":1,"maximum":u32::MAX}),
                "language" => json!({"type":"string","enum":["ru@1","zh@1"]}),
                "selected_ids" => json!({"type":"array","minItems":1,"maxItems":32,
                    "uniqueItems":true,"items":{"type":"string"}}),
                _ => json!({"type":"string"}),
            };
        }
        json!({"type":"object","additionalProperties":false,"properties":properties,"required":required})
    };
    json!({"type":"object","oneOf":[
        variant(&["style","role","paired_style","reading","prosody"], &["bid"]),
        variant(&["scenes"], &["chapter"]),
        variant(&["cue"], &["chapter","bid"]),
        variant(&["batch"], &["chapter","selected_ids"]),
        variant(&["line","line_private"], &["bid","language"]),
        variant(&["blind","restored_history","evidence"], &["bid","take"])
    ]})
}

fn schema(required: &[&str]) -> Value {
    let mut properties = json!({"pid":{"type":"string","pattern":"^[a-zA-Z0-9]{1,40}$"}});
    for &field in required {
        properties[field] = match field {
            "pid" => continue,
            "expected_revision" => json!({"type":"integer","minimum":0,"maximum":9007199254740991u64}),
            "target" => target(),
            "proposal_id" | "request_id" => json!({"type":"string","format":"uuid",
                "pattern":"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$"}),
            _ => json!({"type":"string"}),
        };
    }
    json!({"type":"object","additionalProperties":false,"properties":properties,"required":required})
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "project_performance_status",
            description: "Check current editor availability and saved revision, optionally restricted to pid.",
            schema: || schema(&[]),
            call: |_| composite("acting/status"),
        },
        Tool {
            name: "project_performance_capabilities",
            description: "Check review modes for this revision, optionally for one block. Skip null modes.",
            schema: || {
                let mut input = schema(&["pid","expected_revision"]);
                input["properties"]["bid"] = json!({"type":"string"});
                input
            },
            call: |_| composite("acting/capabilities"),
        },
        Tool {
            name: "project_performance_preview",
            description: "Validate a review target without sending it to the editor.",
            schema: || schema(&["pid","expected_revision","target"]),
            call: |_| composite("acting/preview"),
        },
        Tool {
            name: "project_performance_request",
            description: "Propose manual review, not approval. Use a private X-Speech-Client UUID v4 and a fresh request_id.",
            schema: || schema(&["pid","expected_revision","target","request_id"]),
            call: |_| composite("acting/request"),
        },
        Tool {
            name: "project_performance_request_status",
            description: "Read your proposal state with the same X-Speech-Client. Opened does not mean approved.",
            schema: || schema(&["pid","proposal_id"]),
            call: |_| composite("acting/request_status"),
        },
        Tool {
            name: "project_performance_request_cancel",
            description: "Withdraw your unopened proposal with the same X-Speech-Client. Does not cancel a job.",
            schema: || schema(&["pid","proposal_id"]),
            call: |_| composite("acting/request_cancel"),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppState;
    use uuid::Uuid;

    #[test]
    fn closed_contracts_and_safe_summaries() {
        for tool in super::tools() {
            let schema = (tool.schema)();
            assert_eq!(schema["additionalProperties"], false);
            assert!((tool.call)(&json!({})).unwrap().path.starts_with("composite:acting/"));
            let write = matches!(tool.name, "project_performance_request" | "project_performance_request_cancel");
            assert_eq!(annotations(tool.name)["readOnlyHint"], !write);
            assert_eq!(JOURNAL.iter().any(|entry| entry.0 == tool.name), write);
            assert!(schema["properties"].get("action").is_none());
            if let Some(target) = schema["properties"].get("target") {
                for variant in target["oneOf"].as_array().unwrap() {
                    assert_eq!(variant["additionalProperties"], false);
                    assert_eq!(variant["required"].as_array().unwrap().len(), variant["properties"].as_object().unwrap().len());
                }
            }
        }
        let private = json!({"kind":"speech","recording":"PRIVATE","transcript":"PRIVATE","editorLease":"PRIVATE",
            "local_permissions":"PRIVATE","authorRights":"PRIVATE","nonce":"PRIVATE","confirmation":"PRIVATE"});
        for name in ["studio_status","studio_wait","job_get"] {
            let reply = tool_result_copy(name, json!({"result":private,"error":private.to_string()}));
            assert!(!reply.to_string().contains("PRIVATE"), "{reply}");
        }
    }

    async fn rpc(api: &Router, profile: &str, client: Uuid, method: &str, params: Value) -> Value {
        let request = Request::post(format!("/mcp?profile={profile}"))
            .header("host","127.0.0.1:8797").header("content-type","application/json")
            .header("x-speech-client",client.to_string())
            .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string())).unwrap();
        let response = api.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let reply: Value = serde_json::from_slice(&reply_of(response).await.unwrap().bytes).unwrap();
        assert!(!reply.to_string().contains("PRIVATE") && !reply.to_string().contains(&client.to_string()));
        reply
    }

    #[tokio::test]
    async fn profile_direct_and_batch_review_lifecycle() {
        if !crate::mcp::isolated_test("app::tools::acting_tools::tests::profile_direct_and_batch_review_lifecycle") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let status = "project_performance_status";
        let caps = "project_performance_capabilities";
        let preview = "project_performance_preview";
        let request = "project_performance_request";
        let poll = "project_performance_request_status";
        let cancel = "project_performance_request_cancel";
        std::fs::write(root.path().join("mcp-profiles.json"), json!({"version":1,"default":"full","custom":[
            {"id":"reviewer","base":"full","tools":[status,caps],"instructions":"Inspect only"}
        ]}).to_string()).unwrap();
        let state = AppState::new(root.path());
        let mut book = crate::speech::from_text("PRIVATE", "PRIVATE transcript.", "A");
        book.chapters[0].blocks[0].id = "line".into();
        crate::speech::save(&workspace, "book", &book).unwrap();
        crate::app::service::record_port(8797);
        let api = crate::build_router(state);
        let client = Uuid::new_v4();
        for profile in ["live","reviewer","full"] {
            let list = rpc(&api, profile, client, "tools/list", json!({})).await;
            for name in [status,caps,preview,request,poll,cancel] {
                let allowed = profile == "full" || profile == "reviewer" && [status,caps].contains(&name);
                assert_eq!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == name), allowed);
                if !allowed {
                    let reply = rpc(&api, profile, client, "tools/call", json!({"name":name})).await;
                    assert_eq!(reply["error"]["code"], -32602);
                }
            }
        }
        let connect = || async {
            let req = Request::get("/mcp/window").header("host","127.0.0.1:8797").body(Body::empty()).unwrap();
            let mut stream = api.clone().oneshot(req).await.unwrap().into_body().into_data_stream();
            let frame = futures_util::StreamExt::next(&mut stream).await.unwrap().unwrap();
            let hello: Value = serde_json::from_str(String::from_utf8_lossy(&frame).trim().trim_start_matches("data:").trim()).unwrap();
            (hello["window"].as_u64().unwrap(), stream)
        };
        let (window, mut stream) = connect().await;
        let (_, nonce) = AppState::author_open_performance("book","first",Some(1)).await.unwrap();
        let decide = |proposal: Value| AppState::author_style_plan("book","first",&nonce,1,
            json!({"window":window,"expected_revision":1,"proposal":proposal}));
        decide(json!({"bind":{"style_blocks":[],"reading_blocks":["line"],"prosody_blocks":[],"batch":false}})).await.unwrap();
        let call = |who, name: &str, args: Value| rpc(&api,"full",who,"tools/call",json!({"name":name,"arguments":args}));
        let batch = |who, name: &str, args: Value| call(who,"studio_batch",json!({"calls":[{"name":name,"arguments":args}]}));
        let current = call(client,status,json!({})).await;
        assert_eq!(current["result"]["structuredContent"],json!({"available":true,"revision":1}));
        let base = json!({"pid":"book","expected_revision":1,"bid":"line"});
        let available = rpc(&api,"reviewer",client,"tools/call",json!({"name":caps,"arguments":base})).await;
        assert_eq!(available["result"]["structuredContent"]["modes"]["reading"]["available"],true);
        assert!(!available.to_string().contains(&nonce));
        let args = json!({"pid":"book","expected_revision":1,"target":{"mode":"reading","bid":"line"}});
        for target in [json!({"mode":"style","bid":"line"}),json!({"mode":"reading","bid":"line","grant":"PRIVATE"})] {
            let mut bad = args.clone();
            bad["target"] = target;
            let direct = call(client,preview,bad.clone()).await;
            let nested = batch(client,preview,bad).await;
            assert_eq!(direct["result"]["isError"],true);
            assert_eq!(direct["result"]["content"][0]["text"],nested["result"]["structuredContent"]["calls"][0]["error"]);
        }
        let mut bypass = args.clone();
        bypass["action"] = json!("submit");
        bypass["request_id"] = json!(Uuid::new_v4().to_string());
        assert_eq!(batch(client,preview,bypass).await["result"]["structuredContent"]["calls"][0]["error"],"invalid_request");
        let checked = call(client,preview,args.clone()).await;
        assert_eq!(checked["result"]["structuredContent"]["preview"],args["target"]);
        for decision in ["open","reject","cancel","switch","revision"] {
            let mut intent = args.clone();
            intent["request_id"] = json!(Uuid::new_v4().to_string());
            let submitted = call(client,request,intent.clone()).await;
            let receipt = &submitted["result"]["structuredContent"];
            assert_eq!(receipt["status"],"submitted","{submitted}");
            let replay = batch(client,request,intent).await;
            assert_eq!(replay["result"]["structuredContent"]["calls"][0]["result"],*receipt);
            let id = &receipt["proposal_id"];
            let query = json!({"pid":"book","proposal_id":id});
            let other = Uuid::new_v4();
            for name in [poll,cancel] {
                let direct = call(other,name,query.clone()).await;
                let nested = batch(other,name,query.clone()).await;
                assert_eq!(direct["result"]["content"][0]["text"],"not_found");
                assert_eq!(nested["result"]["structuredContent"]["calls"][0]["error"],"not_found");
            }
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let frame = futures_util::StreamExt::next(&mut stream).await.unwrap().unwrap();
                    let event = String::from_utf8_lossy(&frame);
                    assert!(!event.contains(&nonce) && !event.contains("PRIVATE"));
                    if event.contains(id.as_str().unwrap()) { break; }
                }
            }).await.unwrap();
            decide(json!({"deliver":{"proposal_id":id}})).await.unwrap();
            let expected = match decision {
                "cancel" => {
                    let result = batch(client,cancel,query.clone()).await;
                    assert_eq!(result["result"]["structuredContent"]["calls"][0]["result"]["status"],"cancelled");
                    assert!(decide(json!({"open":{"proposal_id":id}})).await.is_err());
                    "cancelled"
                }
                "switch" => {
                    let (_, second) = connect().await;
                    assert!(decide(json!({"open":{"proposal_id":id}})).await.is_err());
                    drop(second);
                    "expired"
                }
                "revision" => {
                    crate::speech::save(&workspace,"book",&book).unwrap();
                    assert!(decide(json!({"open":{"proposal_id":id}})).await.is_err());
                    "expired"
                }
                _ => {
                    decide(json!({(decision):{"proposal_id":id}})).await.unwrap();
                    if decision == "open" { "opened" } else { "rejected" }
                }
            };
            let result = call(client,poll,query.clone()).await;
            assert_eq!(result["result"]["structuredContent"]["status"],expected);
            if decision != "cancel" {
                assert_eq!(call(client,cancel,query).await["result"]["isError"],true);
            }
        }
        let log = std::fs::read_to_string(root.path().join("journal.jsonl")).unwrap();
        let client_id = client.to_string();
        for secret in ["PRIVATE", "proposal_id", "request_id", nonce.as_str(), client_id.as_str()] {
            assert!(!log.contains(secret));
        }
        let entries: Vec<Value> = log.lines().map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|row| row["source"] == "agent").collect();
        assert_eq!(entries.len(), 6);
        assert_eq!(entries.iter().filter(|row| row["verb"] == "cancel").count(), 1);
        assert!(entries.iter().all(|row| row["kind"] == "tool"));
    }
}
