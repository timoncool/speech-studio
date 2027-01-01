//! Agent presence and activity journal policy shared by all tool entry points.

use super::*;

pub(super) const DIRECTOR_WRITES: &[&str] = &[
    "project_director_baseline_create",
    "project_director_baseline_replace",
    "project_director_annotation_save",
    "project_director_annotation_delete",
    "project_director_decision",
];

/// What a tool that changes something did, for the journal: the verb and the kind of thing (the window words them).
pub(super) const JOURNAL: &[(&str, &str, &str)] = &[
    ("project_performance_request", "update", "tool"),
    ("project_performance_request_cancel", "cancel", "tool"),
    ("project_create", "create", "project"),
    ("project_update", "update", "project"),
    ("project_director_compare_decision", "update", "project"),
    ("project_director_annotation_save", "update", "project"),
    ("project_director_annotation_delete", "update", "project"),
    ("project_director_decision", "update", "project"),
    ("project_director_baseline_create", "update", "project"),
    ("project_director_baseline_replace", "update", "project"),
    ("project_delete", "delete", "project"),
    ("project_restore", "restore", "project"),
    ("project_track_import", "update", "project"),
    ("project_track_upload", "update", "project"),
    ("block_ref_set", "update", "project"),
    ("project_synth", "synth", "project"),
    ("project_export", "export", "project"),
    ("project_cast_characters", "cast", "project"),
    ("podcast_write", "write", "podcast"),
    ("speak_text", "synth", "file"),
    ("transcribe_file", "transcribe", "file"),
    ("verify_speech", "verify", "file"),
    ("separate_file", "separate", "file"),
    ("listen_create_from_file", "create", "listening"),
    ("listen_update", "update", "listening"),
    ("listen_transcribe", "transcribe", "listening"),
    ("listen_quick_text", "transcribe", "file"),
    ("listen_cut", "cut", "listening"),
    ("listen_process_copy", "create", "listening"),
    ("listen_export", "export", "listening"),
    ("listen_check", "verify", "listening"),
    ("listen_voices", "create", "voices"),
    ("listen_to_speech", "create", "project"),
    ("dictionary_set", "update", "dictionary"),
    ("project_text_replace", "update", "project"),
    ("project_dictionary_set", "update", "dictionary"),
    ("voice_download", "download", "voice"),
    ("voices_download_pack", "download", "voices"),
    ("voice_record_stop", "record", "voice"),
    ("voice_rename", "rename", "voice"),
    ("voice_delete", "delete", "voice"),
    ("voice_card_set", "update", "voice"),
    ("voice_transcript_set", "update", "voice"),
    ("voice_transcribe", "transcribe", "voice"),
    ("voice_clean", "clean", "voice"),
    ("voice_denoise", "clean", "voice"),
    ("voice_level", "update", "voice"),
    ("voice_design_keep", "create", "voice"),
    ("voice_transfer_keep", "create", "voice"),
    ("voice_restore", "restore", "voice"),
    ("voice_ref_apply", "update", "voice"),
    ("listen_speaker_remember", "update", "listening"),
    ("speaker_profile_delete", "delete", "listening"),
    ("voice_import", "import", "voice"),
    ("voice_photo_set", "update", "voice"),
    ("voices_export", "export", "voices"),
    ("voices_import_zip", "import", "voices"),
    ("models_download", "download", "model"),
    ("models_cancel_download", "cancel", "download"),
    ("models_remove", "delete", "model"),
    ("models_import", "import", "model"),
    ("models_select", "select", "model"),
    ("settings_set", "update", "setting"),
    ("say_voice_set", "select", "voice"),
    ("engine_preset_apply", "apply", "preset"),
    ("proxy_settings_set", "update", "proxy"),
    ("google_set_key", "set", "key"),
    ("openrouter_set_key", "set", "key"),
    ("local_server_key_set", "set", "key"),
    ("google_delete_key", "delete", "key"),
    ("openrouter_delete_key", "delete", "key"),
    ("local_server_key_delete", "delete", "key"),
    ("openrouter_catalog_refresh", "refresh", "catalog"),
    ("url_fetch_cancel", "cancel", "download"),
    ("url_fetch_resume", "resume", "download"),
    ("url_fetch_delete", "delete", "download"),
    ("url_tool_update", "update", "tool"),
    ("job_cancel", "cancel", "job"),
    ("project_create_from_url", "create", "listening"),
    ("project_create_from_subtitles", "create", "project"),
    ("project_create_from_book", "create", "project"),
    ("project_import_package", "import", "project"),
    ("project_package", "export", "project"),
    ("project_export_save", "export", "file"),
    ("project_exports_to_folder", "export", "file"),
    ("project_export_save_as", "export", "file"),
    ("project_queue_clear", "cancel", "job"),
    ("project_queue_remove", "cancel", "job"),
    ("dictionary_try", "synth", "file"),
    ("listen_upload", "create", "listening"),
    ("listen_record_stop", "record", "listening"),
    ("cloud_set_key", "set", "key"),
    ("cloud_delete_key", "delete", "key"),
    ("cloud_catalog_refresh", "refresh", "catalog"),
    ("openai_api_key_create", "set", "key"),
    ("openai_api_key_delete", "delete", "key"),
    ("studio_language_set", "update", "setting"),
    ("models_import_pick", "import", "model"),
    ("diagnostics_report", "create", "file"),
];

/// The name a journal line gives what a tool changed: a name the agent passed, else the project's name, else the id it
/// named. Taken before the call, while a project about to be deleted still has its name.
pub(super) fn journal_target(args: &Value) -> String {
    let args = redact(args.clone());
    const NAMED: &[&str] = &["name", "new_name", "title", "voice", "model"];
    const IDS: &[&str] = &["id", "key", "provider", "path", "pid", "project_id", "job_id", "fetch_id"];
    let text = |key: &&str| {
        args.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let project = || {
        ["pid", "project_id"]
            .iter()
            .find_map(text)
            .and_then(|pid| crate::app::journal::project_name(&pid))
    };
    NAMED
        .iter()
        .find_map(text)
        .or_else(project)
        .or_else(|| IDS.iter().find_map(text))
        .map(agent_text)
        .unwrap_or_default()
        .chars()
        .take(80)
        .collect()
}

pub(super) fn completed_target<'a>(name: &str, kind: &str, target: &'a str, answer: Option<&Value>) -> Option<&'a str> {
    if answer.is_some_and(|a| a.get("done") == Some(&Value::Bool(false)) || a.get("reused") == Some(&Value::Bool(true))) {
        return None;
    }
    Some(match name {
        "voice_design" | "voice_transfer" | "voice_transfer_reference" | "voice_transfer_suggest"
        | "voice_design_sample" | "voice_transfer_sample" | "studio_wait" => return None,
        "voice_design_keep" | "voice_transfer_keep" => {
            let reply = answer?.as_object()?;
            let voice = reply.get("voice")?;
            let versioned = voice.as_object()?.keys().all(|key| matches!(key.as_str(),
                "name" | "audio" | "size" | "transcript" | "photo" | "original" | "quiet"
                | "card" | "revision" | "audio_revision"
            ));
            let saved_name = voice["name"].as_str()?;
            let revision = |value: &Value| value.as_str().is_some_and(|digest| {
                digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
            });
            let card = &voice["card"];
            let matches_route = match name {
                "voice_design_keep" => card["kind"] == "design",
                _ => card["kind"] == "clone" && card["source"] == "transfer",
            };
            if reply.len() != 1 || !versioned || !matches_route || crate::voices::check_name(saved_name).is_err()
                || voice["audio"] != "wav" || voice["size"].as_u64()? == 0
                || !revision(&voice["revision"]) || !revision(&voice["audio_revision"])
            {
                return None;
            }
            ""
        }
        name if DIRECTOR_WRITES.contains(&name) => {
            let reply = answer?;
            if reply["revision"].as_u64()? == 0 || reply["changed"] == false
                || !reply["job_id"].is_null() || !reply["error"].is_null() || !reply["status"].is_null()
            {
                return None;
            }
            let present = |id: &Value| id.as_str().is_some_and(|s| !s.trim().is_empty());
            let saved = match name {
                "project_director_annotation_save" => present(&reply["annotation"]["id"]),
                "project_director_annotation_delete" => present(&reply["id"]),
                "project_director_decision" => present(&reply["fingerprint"])
                    && matches!(reply["decision"].as_str(), Some("accept" | "fix" | "dismiss")),
                "project_director_baseline_create" | "project_director_baseline_replace" =>
                    present(&reply["baseline"]["id"]) && reply["baseline"]["baseline_revision"] == reply["revision"],
                _ => false,
            };
            if !saved { return None; }
            ""
        }
        "project_director_compare_decision" => {
            let reply = answer?;
            if reply["changed"] != true || !reply["active"].is_u64() || !reply["job_id"].is_null() || !reply["error"].is_null() {
                return None;
            }
            ""
        }
        "project_restore" | "project_track_import" | "project_track_upload" | "block_ref_set" | "listen_voices" => {
            if answer.is_some_and(|reply| !reply["job_id"].is_null() || !reply["error"].is_null() || reply["changed"] == false) {
                return None;
            }
            if name == "listen_voices" && answer?["made"].as_array()?.is_empty() {
                return None;
            }
            ""
        }
        _ if matches!(kind, "key" | "proxy" | "dictionary") => "",
        _ => target,
    })
}

/// Journals a tool's change once it succeeded; work an agent still waits for (`done: false`) is journaled when it is
/// asked for again and answers whole, and a call that found its finished work (`reused`) changed nothing.
pub(super) fn journal_call(name: &str, target: &str, answer: Option<&Value>) {
    let Some((_, verb, kind)) = JOURNAL.iter().find(|(tool, _, _)| *tool == name) else {
        return;
    };
    let target = if name == "listen_process_copy" {
        let Some(pid) = answer.and_then(|reply| reply["project_id"].as_str()) else {
            return;
        };
        pid
    } else {
        target
    };
    let Some(target) = completed_target(name, kind, target, answer) else {
        return;
    };
    crate::app::journal::agent_change(verb, kind, &agent_text(target.to_owned()));
}

// ---------------------------------------------------------------- origin and agent

pub(super) struct Agent {
    /// When an agent last called the server, and what it called.
    last_call: Mutex<Option<(std::time::Instant, String)>>,
    calls: AtomicU64,
    /// The name the agent gave when it connected (its clientInfo), shown beside what it says.
    name: Mutex<Option<String>>,
}

pub(super) fn agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| Agent {
        last_call: Mutex::new(None),
        calls: AtomicU64::new(0),
        name: Mutex::new(None),
    })
}

/// An agent that called within this long still counts as connected.
pub(super) const AGENT_PRESENT: Duration = Duration::from_secs(600);

pub(crate) fn seen(what: &str) {
    *agent().last_call.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((std::time::Instant::now(), agent_text(what.into())));
    agent().calls.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn agent_present() -> bool {
    agent()
        .last_call
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .is_some_and(|(at, _)| at.elapsed() < AGENT_PRESENT)
}

/// Whether an agent is connected, for the settings page.
pub async fn status() -> Json<Value> {
    let last = agent().last_call.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
    Json(json!({
        "agent_connected": agent_present(),
        "agent_last_call": last.as_ref().map(|(_, what)| what.clone()),
        "agent_seconds_ago": last.as_ref().map(|(at, _)| at.elapsed().as_secs()),
        "agent_calls": agent().calls.load(Ordering::Relaxed),
        "agent_name": agent().name.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone(),
        "window_open": window::windows_open() > 0,
    }))
}

pub(crate) fn name_agent(name: &str) {
    *agent().name.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(agent_text(name.into()).chars().take(60).collect());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::journal;
    use axum::body::to_bytes;

    #[test]
    fn service_metadata_cannot_supply_a_target_or_a_download_description() {
        let event = json!({"status":"running","sessionParameters":{"token":"hidden-token"},
            "name":"hidden-name","title":"hidden-title","phase":"hidden-phase","error":"hidden-error",
            "progress":{"label":"hidden-label"},"result":{"path":"hidden-path"}});
        assert_eq!(journal_target(&event), "");
        for summary in [compact_job(&event), fetch_row(&event)] {
            assert_eq!(summary["status"], "running");
            assert!(!summary.to_string().contains("hidden-"));
        }
    }

    #[test]
    fn private_labels_never_become_short_targets_or_job_descriptions() {
        let label = json!({"label":"closed-label".repeat(20),"session_key":"closed-key"}).to_string();
        assert!(!journal_target(&json!({"name":label})).contains("closed-"));
        let job = json!({"kind":"performance","stage":"closed-stage","msg":"closed-msg",
            "error":"closed-error","result":{"path":"closed-path"},"status":"running"});
        assert_eq!(compact_job(&job)["status"], "running");
        assert!(!compact_job(&job).to_string().contains("closed-"));
        assert!(!describe_job(&job).contains("closed-"));
    }

    fn in_journal_child(test: &str) -> bool {
        const CHILD: &str = "SPEECH_TEST_JOURNAL_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
        false
    }

    #[test]
    fn only_matching_voice_keep_receipts_confirm_creation() {
        let design = json!({"kind":"design","source":"private description"});
        let transfer = json!({"kind":"clone","source":"transfer"});
        for (name, card, other) in [
            ("voice_design_keep", &design, &transfer),
            ("voice_transfer_keep", &transfer, &design),
        ] {
            let saved = json!({"voice":{"name":"Private","audio":"wav","size":128,"card":card,
                "revision":"a".repeat(64),"audio_revision":"b".repeat(64)}});
            let target = |answer: Option<&Value>| completed_target(name, "voice", "Private", answer);
            assert_eq!(target(Some(&saved)), Some(""));
            assert_eq!(target(None), None);
            for preview in ["voice_design", "voice_transfer", "voice_transfer_reference", "voice_transfer_suggest",
                "voice_design_sample", "voice_transfer_sample", "studio_wait"] {
                assert!(!JOURNAL.iter().any(|entry| entry.0 == preview));
                assert_eq!(completed_target(preview, "voice", "Private", Some(&saved)), None);
            }
            for mut invalid in [
                json!({"job_id":"pending"}), json!({"status":"cancelled"}), json!({"done":false}),
                json!({"error":"failed"}), json!({"changed":false}), json!({"reused":true}),
                json!({"existing":true}), json!({"preview":true}),
            ] {
                invalid["voice"] = saved["voice"].clone();
                assert_eq!(target(Some(&invalid)), None, "{name}: {invalid}");
            }
            for (field, value) in [
                ("card", other.clone()), ("name", json!("../Private")), ("size", json!(0)),
                ("error", json!("failed")), ("reused", json!(true)),
                ("revision", json!("invalid")), ("audio_revision", Value::Null), ("audio", json!("")),
            ] {
                let mut invalid = saved.clone();
                invalid["voice"][field] = value;
                assert_eq!(target(Some(&invalid)), None, "{name}: {field}");
            }
        }
    }

    #[tokio::test]
    async fn design_job_and_invalid_keep_do_not_create_a_voice() {
        if !in_journal_child("app::tools::activity::tests::design_job_and_invalid_keep_do_not_create_a_voice") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        journal::open(root.path());
        let path = root.path().join("journal.jsonl");
        let api = Router::new()
            .route("/voices/design", axum::routing::post(|| async { Json(json!({"job_id":"private-job"})) }))
            .route("/voices/design/keep", axum::routing::post(|Json(args): Json<Value>| async move {
                if args["k"] == 0 {
                    return Json(json!({"voice":{"name":"private-name"}}));
                }
                Json(json!({"voice":{"name":"private-name","audio":"wav","size":128,
                    "revision":"a".repeat(64),"audio_revision":"b".repeat(64),
                    "transcript":"private-text","card":{"kind":"design","source":"private-description"}}}))
            }));
        let tool = |name: &str| tools().iter().find(|tool| tool.name == name).unwrap();
        let mut args = json!({"description":"private-description","sample":"private-text"});
        TEST_API.scope(api, async {
            run_tool(tool("voice_design"), &args, Caller::Agent).await.unwrap();
            args["name"] = json!("private-name");
            args["id"] = json!("private-id");
            args["k"] = json!(0);
            run_tool(tool("voice_design_keep"), &args, Caller::Agent).await.unwrap();
            assert!(!path.exists());
            args["k"] = json!(1);
            run_tool(tool("voice_design_keep"), &args, Caller::Agent).await.unwrap();
        }).await;
        let disk = std::fs::read_to_string(path).unwrap();
        assert!(!disk.contains("private-"));
        let line: Value = serde_json::from_str(&disk).unwrap();
        assert_eq!(line["verb"], "create");
        assert_eq!(line["kind"], "voice");
        assert_eq!(line["target"], "");
        assert_eq!(line["text"], "");
    }

    #[test]
    fn synchronous_changes_ignore_errors_no_ops_and_unfinished_jobs() {
        for name in ["dictionary_import", "project_track_music", "project_block_fragment"] {
            assert!(!JOURNAL.iter().any(|entry| entry.0 == name), "{name}");
        }
        for name in ["project_restore", "project_track_import", "project_track_upload", "block_ref_set", "listen_voices"] {
            let mut entries = JOURNAL.iter().filter(|entry| entry.0 == name);
            let (_, _, kind) = entries.next().unwrap();
            assert!(entries.next().is_none(), "{name}");
            for mut reply in [
                json!({"error":"private-error"}),
                json!({"changed":false}),
                json!({"job_id":"pending"}),
                json!({"done":false}),
                json!({"reused":true}),
            ] {
                reply["made"] = json!([{"speaker":"private-speaker","voice":"private-voice"}]);
                assert_eq!(completed_target(name, kind, "private-target", Some(&reply)), None, "{name}: {reply}");
            }
        }
    }

    #[tokio::test]
    async fn only_completed_changes_write_one_safe_line_each() {
        if !in_journal_child("app::tools::activity::tests::only_completed_changes_write_one_safe_line_each") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        journal::open(root.path());
        let marker = "syntheticPrivate4829";
        let args = json!({
            "name": marker, "path": format!("{marker}.wav"), "voice": marker, "transcript": marker,
            "url": format!("https://example.invalid/{marker}"), "password": marker, "cookies": marker,
            "token": marker, "key": marker
        });
        let target = journal_target(&args);
        assert_eq!(target, marker);
        let restore = tools().iter().find(|tool| tool.name == "project_restore").unwrap();
        assert_eq!(run_tool(restore, &args, Caller::Agent).await.err().unwrap(), "'pid' is required");
        journal_call("dictionary_import", &target, Some(&json!({"entries": [{"find": marker}]})));
        for answer in [json!({"made": [], "skipped": [marker]}), json!({}), json!({"made": marker})] {
            journal_call("listen_voices", &target, Some(&answer));
        }
        journal_call("listen_voices", &target, None);
        for name in ["project_track_music", "project_block_fragment", "project_track_import"] {
            journal_call(name, &target, Some(&json!({"job_id": "pending"})));
        }
        journal_call("project_track_upload", &target, Some(&json!({"done": false})));
        let proposal = json!({"editor_token":marker,"edits":[{"before":marker,"after":marker}]});
        assert_eq!(journal_target(&proposal), "");
        assert_eq!(tool_step("1", "editor_propose_edits", &proposal)["args"], Value::Null);
        journal_call("editor_propose_edits", marker, Some(&json!({"plan_id":marker,"status":"pending","count":1})));
        let reused = atomic::reused_export(
            &json!({"existing": true, "project_id": "p42"}),
            &json!({"dir": "exports", "files": [{"file": "chapter.flac"}]}),
            "flac",
        ).unwrap();
        assert_eq!(reused["reused"], true);
        journal_call("speak_text", &target, Some(&reused));
        let path = root.path().join("journal.jsonl");
        assert!(!path.exists());

        let expected = [
            ("project_restore", "restore", "project"),
            ("project_track_import", "update", "project"),
            ("project_track_upload", "update", "project"),
            ("block_ref_set", "update", "project"),
            ("listen_voices", "create", "voices"),
        ];
        for (name, _, _) in expected {
            journal_call(name, &target, Some(&json!({"made": [{"voice": marker}], "name": marker})));
        }
        let disk = std::fs::read_to_string(&path).unwrap();
        assert!(!disk.contains(marker));
        assert_eq!(disk.lines().count(), expected.len());
        for (row, (name, verb, kind)) in disk.lines().zip(expected) {
            let line: Value = serde_json::from_str(row).unwrap();
            assert_eq!(line["verb"], verb, "{name}");
            assert_eq!(line["kind"], kind, "{name}");
            assert_eq!(line["target"], "", "{name}");
            assert_eq!(line["text"], "", "{name}");
        }

        let fresh = json!({"done": true, "project_id": "p42", "file": "chapter.flac", "duration": 1.0});
        journal_call("speak_text", "", Some(&fresh));
        let disk = std::fs::read_to_string(&path).unwrap();
        assert_eq!(disk.lines().count(), expected.len() + 1);
        let line: Value = serde_json::from_str(disk.lines().last().unwrap()).unwrap();
        assert_eq!(line["verb"], "synth");
        assert_eq!(line["kind"], "file");
    }

    #[tokio::test]
    async fn tool_calls_and_http_journal_keep_only_safe_changes() {
        if !in_journal_child("app::tools::activity::tests::tool_calls_and_http_journal_keep_only_safe_changes") {
            return;
        }

        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("workspace/p42");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("project.json"), json!({"name":"Глава 1"}).to_string()).unwrap();
        journal::open(root.path());

        let long = "opaqueValue123".repeat(12);
        let password = "hiddenPass17";
        let url = format!("http://user:{password}@example.invalid:8080");
        assert_eq!(journal_target(&json!({"key":long})), &long[..80]);
        for (tool, args) in [
            ("google_set_key", json!({"key":"opaqueShort"})),
            ("openrouter_set_key", json!({"key":long})),
            ("local_server_key_set", json!({"api_key":long, "name":"privateName"})),
            ("cloud_set_key", json!({"key":long, "provider":"privateProvider"})),
            ("openai_api_key_create", json!({"name":"privateName"})),
            ("openai_api_key_delete", json!({"id":"privateId"})),
            ("proxy_settings_set", json!({"password":password, "url":url, "path":url})),
        ] {
            journal_call(tool, &journal_target(&args), None);
        }
        journal_call("settings_set", &journal_target(&json!({"key":"voice_speed"})), Some(&json!({"done":true})));
        journal_call("project_delete", &journal_target(&json!({"pid":"p42"})), None);
        journal_call("project_update", "pending", Some(&json!({"done":false})));
        journal_call("project_update", "unchanged", Some(&json!({"reused":true})));

        for kind in ["key", "proxy"] {
            let response = journal::write(Json(journal::Line {
                source: "agent".into(), verb: "update".into(), kind: kind.into(),
                target: long.clone(), text: url.clone(), ..Default::default()
            })).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let posted: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(posted["target"], "");
            assert_eq!(posted["text"], "");
        }
        let response = journal::read().await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let lines: Vec<Value> = serde_json::from_slice(&body).unwrap();
        let disk = std::fs::read_to_string(root.path().join("journal.jsonl")).unwrap();
        for secret in ["opaqueShort", &long[..80], password, "privateName", "privateId", "privateProvider"] {
            assert!(!disk.contains(secret));
            assert!(!std::str::from_utf8(&body).unwrap().contains(secret));
        }
        assert_eq!(lines.len(), 11);
        assert_eq!(lines, disk.lines().map(|row| serde_json::from_str::<Value>(row).unwrap()).collect::<Vec<_>>());
        for line in lines[..7].iter().chain(&lines[9..]) {
            assert_eq!(line["target"], "");
            assert_eq!(line["text"], "");
        }
        assert_eq!(lines[7]["target"], "voice_speed");
        assert_eq!(lines[8]["target"], "Глава 1");
    }
}
