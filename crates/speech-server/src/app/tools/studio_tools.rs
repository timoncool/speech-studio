//! The rest of the studio as tools: the service, the voices' sound, the cloud models of fal and Runware, the
//! OpenAI-compatible API, recording and the queue, books and subtitles, the export files, the Assistant, the
//! diagnostics, the journal, the streams the window follows and the agent connection itself.

use std::path::PathBuf;

use axum::http::Method;
use serde_json::{json, Value};

use super::speech_tools::{list_scope, list_scope_schema, Dictionary};
use super::{body_without, composite, file_name, get, given, id_only, nothing, object, pid, post, project_only, project_path, query, segment, send, text, Call, Payload, Tool};

/// A file on this computer an agent names, checked before it is sent.
fn local_file(args: &Value, name: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(text(args, name)?);
    if !path.is_file() {
        return Err(format!("{} is not a file on this computer.", path.display()));
    }
    Ok(path)
}

/// A file sent to a route as the page uploads it, with the text fields given.
fn upload(route: &str, path: PathBuf, field: &str, fields: Vec<(String, String)>) -> Result<Call, String> {
    let name = file_name(&path);
    Ok(Call { method: Method::POST, path: route.into(), payload: Payload::Form { fields, files: vec![(field.to_string(), path, name)] } })
}

/// A stream the window follows, read for `seconds` (at most 55) or until it ends.
fn stream(method: Method, path: String, body: Option<Value>, args: &Value) -> Result<Call, String> {
    let seconds = args.get("seconds").and_then(Value::as_u64).unwrap_or(10).clamp(1, 55);
    Ok(Call { method, path, payload: Payload::Stream { body, seconds } })
}

fn seconds() -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": 55, "description": "how long to listen, 10 s by default" })
}

fn provider() -> Value {
    json!({ "type": "string", "enum": ["fal", "runware"] })
}

pub(super) fn listen_process_tools() -> [Tool; 2] {
    let [mut process, audio] = super::listen_process::tools();
    process.description = "Preview a Listening selection without editing. Use listen_get's _studio_rev. For separate_dialogue pass the selected DialogueSidon2 route_id as model for two 24 kHz tracks (indices 0 and 1). For beat_markers pass the selected Beat This! route_id as model. Job result contains absolute timestamps and downbeat flags, no audio. Follow with job_get or job_cancel.";
    process.schema = || {
        let [original, _] = super::listen_process::tools();
        let mut schema = (original.schema)();
        schema["properties"]["operation"]["enum"] = json!(["isolate_speech", "beat_markers", "separate_dialogue"]);
        schema["properties"]["model"] = json!({"type":"string","pattern":"^(roformer|r1-[0-9a-f]{64})$"});
        schema["oneOf"] = json!([
            {"properties":{"operation":{"const":"isolate_speech"},"model":{"const":"roformer"}}},
            {"properties":{"operation":{"const":"separate_dialogue"},"model":{"pattern":"^r1-[0-9a-f]{64}$"}}},
            {"properties":{"operation":{"const":"beat_markers"},"model":{"pattern":"^r1-[0-9a-f]{64}$"}}}
        ]);
        schema
    };
    process.call = |args| {
        if args["operation"] != "beat_markers" && args["operation"] != "separate_dialogue" {
            let [original, _] = super::listen_process::tools();
            return (original.call)(args);
        }
        let pid = args["pid"].as_str().ok_or("invalid pid")?;
        if !crate::platform::workspace::is_pid(pid) { return Err("invalid pid".into()); }
        let body = body_without(args, &["pid"]);
        let request: crate::listening::process::Request = serde_json::from_value(body.clone())
            .map_err(|e| format!("invalid preview arguments: {e}"))?;
        request.validate()?;
        post(format!("/listen/{pid}/process"), body)
    };
    [process, audio]
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        // ---------------------------------------------------------------- the service
        Tool {
            name: "studio_health",
            description: "The service's identity: status, app id, version, the executable that runs, its folder (repo_root) and port - what the desktop shell checks before starting a second copy.",
            schema: nothing,
            call: |_| get("/health".into()),
        },
        Tool {
            name: "folder_pick",
            description: "Ask the user to choose a folder in a dialog on their screen; answers its path (dir), null when they cancelled. Use it when the user, not you, should decide where something goes.",
            schema: nothing,
            call: |_| post("/pick-folder".into(), json!({})),
        },
        Tool {
            name: "models_import_pick",
            description: "Ask the user to choose a folder with model files in a dialog on their screen, then take every component found there as models_import does (id limits it to one component). Answers what was imported, or nothing when they cancelled.",
            schema: || object(json!({ "id": { "type": "string", "description": "one component id from models_status" } }), &[]),
            call: |args| post("/setup/browse".into(), match given(args, "id") { Some(id) => json!({ "id": id }), None => json!({}) }),
        },
        Tool {
            name: "studio_language_set",
            description: "The language the studio speaks in its messages and errors (the window sets it to the one it is shown in): en, ru, es, fr, pt or zh.",
            schema: || object(json!({ "lang": { "type": "string", "enum": ["en", "ru", "es", "fr", "pt", "zh"] } }), &["lang"]),
            call: |args| send(Method::PUT, "/settings/ui-lang".into(), json!({ "lang": text(args, "lang")? })),
        },
        Tool {
            name: "engine_tags",
            description: "The expression tags an engine reads (engine id from engines_list; higgs by default): their categories with each tag, the format a tag is written in, and whether the engine takes a block's direction. Tags differ per engine: write only the ones listed here.",
            schema: || object(json!({ "engine": { "type": "string" } }), &[]),
            call: |args| get(format!("/engine/tags{}", query(&[("engine", given(args, "engine"))]))),
        },
        // ---------------------------------------------------------------- the voices' sound
        Tool {
            name: "voice_sample",
            description: "A voice's reference sound as a file on this computer (path, type, size): listen to it or send it on. original true gives it as it was before voice_clean or voice_denoise.",
            schema: || object(json!({ "name": { "type": "string", "description": "voice name from voices_list" }, "original": { "type": "boolean" } }), &["name"]),
            call: |args| {
                let original = args.get("original").and_then(Value::as_bool).unwrap_or(false).then(|| "1".to_string());
                get(format!("/voices/sample{}", query(&[("name", Some(text(args, "name")?)), ("original", original)])))
            },
        },
        Tool {
            name: "voice_photo_get",
            description: "A voice's photo, as a picture you see.",
            schema: || id_only("name", "voice name from voices_list"),
            call: |args| get(format!("/voices/photo{}", query(&[("name", Some(text(args, "name")?))]))),
        },
        Tool {
            name: "voice_design_sample",
            description: "One candidate of voice_design as a sound file on this computer: id is the batch id its job answered, k the candidate's number.",
            schema: || object(json!({ "id": { "type": "string" }, "k": { "type": "integer" } }), &["id", "k"]),
            call: |args| get(format!("/voices/design/sample{}", query(&[("id", Some(text(args, "id")?)), ("k", given(args, "k"))]))),
        },
        // ---------------------------------------------------------------- videos and sound by link
        Tool {
            name: "url_probe_cookies_text",
            description: "url_probe with the cookies.txt content given as text (what the window sends when the user drops the file) instead of its path.",
            schema: || object(json!({ "url": { "type": "string" }, "cookies_text": { "type": "string", "description": "the content of a Netscape cookies.txt" } }), &["url", "cookies_text"]),
            call: |args| post("/url/probe".into(), json!({ "url": text(args, "url")?, "cookies_text": text(args, "cookies_text")? })),
        },
        Tool {
            name: "project_create_from_url",
            description: "Download a video or sound by link (YouTube and the other sites yt-dlp knows) into a new Listening recording: quality from url_probe (best by default), subs_lang to take the site's subtitles in that language, cookies the path of a cookies.txt for videos that need a signed-in browser. It runs in the background beside the jobs: its fetch.id goes to studio_wait (or url_fetch_get), and the finished download names the recording (pid).",
            schema: || object(json!({ "url": { "type": "string" }, "quality": { "type": "string" }, "subs_lang": { "type": "string" }, "cookies": { "type": "string", "description": "path of a Netscape cookies.txt" } }), &["url"]),
            call: |args| {
                let mut body = json!({ "url": text(args, "url")? });
                for field in ["quality", "subs_lang", "cookies"] {
                    if let Some(value) = given(args, field) {
                        body[field] = value.into();
                    }
                }
                post("/projects/from_url".into(), body)
            },
        },
        // ---------------------------------------------------------------- the pronunciation dictionary of a project
        Tool {
            name: "project_dictionary_counts",
            description: "How many times each pronunciation rule (of the studio's dictionary and the project's) fires in a project's text: a rule that never fires is misspelt or not needed.",
            schema: project_only,
            call: |args| get(project_path(args, "/dictionary-counts")?),
        },
        Tool {
            name: "project_unknown_words",
            description: "The words of a project's text that no dictionary knows (where the stress or the reading may come out wrong), with how often each occurs: the words to check and give a rule with dictionary_set.",
            schema: project_only,
            call: |args| get(project_path(args, "/unknown-words")?),
        },
        Tool {
            name: "project_block_fragment",
            description: "Voice again only the words of a char range of one block: `text` replaces those characters of the block's text (Unicode scalar indices from its start; a range that cuts through a word takes the whole word) and is voiced in the block's voice and direction, put in place of the words it replaced in the block's active take by the word times the recognition check heard. A take not checked is checked first. The words are placed by the block's prepared reading: a word a dictionary rule or the number normalizer expands keeps the source characters it stands for, and the phrase inherits the delivery the prepared block gives that place and the source take's native engine tempo. A take voiced for another text, or a block whose text, voice or take was changed meanwhile, is refused whole. The result is a new take in the block and the corrected phrase in its text; `adopted` is false when the take in place was kept and the block's text was left as it was.",
            schema: || {
                let mut schema = object(json!({
                    "pid": pid(),
                    "bid": { "type": "string", "description": "block id (project_get)" },
                    "from": { "type": "integer", "minimum": 0, "description": "first char to replace (Unicode scalar index)" },
                    "to": { "type": "integer", "minimum": 1, "description": "exclusive end of the range (Unicode scalar index, greater than from)" },
                    "text": { "type": "string", "minLength": 1, "description": "non-blank phrase to replace the chars from..to" },
                    "expect_text": { "type": "string", "description": "Exact full block text used to measure the range. Send with expect_take to reject a stale snapshot. Omit both to snapshot the current text and active take before queuing." },
                    "expect_take": { "type": ["integer", "null"], "minimum": 0, "maximum": u32::MAX, "description": "Active take number from the same snapshot as expect_text, or explicit null if there was no active take." }
                }), &["pid", "bid", "from", "to", "text"]);
                schema["dependentRequired"] = json!({ "expect_text": ["expect_take"], "expect_take": ["expect_text"] });
                schema
            },
            call: |args| {
                let id = |name: &str| {
                    let value = text(args, name)?;
                    if matches!(value.as_str(), "." | "..") {
                        return Err(format!("'{name}' must not be a dot segment"));
                    }
                    Ok(segment(&value))
                };
                let path = format!("/projects/{}/blocks/{}/fragment", id("pid")?, id("bid")?);
                let index = |name: &str| {
                    args.get(name).and_then(Value::as_u64)
                        .and_then(|value| usize::try_from(value).ok())
                        .ok_or_else(|| format!("'{name}' must be a non-negative Unicode scalar index"))
                };
                let from = index("from")?;
                let to = index("to")?;
                if from >= to {
                    return Err("'from' must be less than 'to'".into());
                }
                let phrase = args.get("text").and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty()).ok_or("'text' must be a non-blank string")?;
                let mut body = json!({ "from": from, "to": to, "text": phrase });
                match (args.get("expect_text"), args.get("expect_take")) {
                    (None, None) => {}
                    (Some(source), Some(take)) => {
                        let original = source.as_str().ok_or("'expect_text' must be a string")?;
                        if to > original.chars().count() {
                            return Err("'to' exceeds the Unicode scalar count of 'expect_text'".into());
                        }
                        if !take.is_null() && take.as_u64().and_then(|n| u32::try_from(n).ok()).is_none() {
                            return Err("'expect_take' must be a u32 or null".into());
                        }
                        body["expect_text"] = source.clone();
                        body["expect_take"] = take.clone();
                    }
                    _ => return Err("Provide both 'expect_text' and 'expect_take' or neither".into()),
                }
                post(path, body)
            },
        },
        Tool {
            name: "project_text_replace",
            description: "Replace all the text of a project with a given text, or clear the project with an empty text: the blocks of the old text and their statuses are gone, the project's name, settings and cast stay, and the takes of the removed blocks stay on disk. The split is the one project_create takes: paragraphs (long ones cut at sentences), blank (a paragraph between blank lines kept whole) or lines (one block per non-empty line).",
            schema: || object(json!({ "pid": pid(), "text": { "type": "string" }, "split": { "type": "string", "enum": ["paragraphs", "blank", "lines"] }, "narrator": { "type": "string" } }), &["pid", "text"]),
            call: |args| post(project_path(args, "/text")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "project_dictionary_get",
            description: "The project's pronunciation entries in order, applied before the global dictionary (dictionary_get): find, say, kind (word, regex or phonemes), whole_word, case_sensitive, lang, voice, engine, enabled and review. Each page has entries, total, next, more and rev. While more is true, pass from=next and the first rev. An oversized entry returns empty entries and a chunk instead: follow offset as described below. Read all pages before project_dictionary_set replaces the whole list.",
            schema: || Dictionary::Project.get_schema(),
            call: |args| Dictionary::Project.get(args),
        },
        Tool {
            name: "project_dictionary_set",
            description: "Save a project's own pronunciation dictionary whole (every page of project_dictionary_get, as it gives them; the studio's global dictionary is dictionary_set). The window reads a project without its dictionary, so rules of a project are changed with this tool, not with project_update.",
            schema: || Dictionary::Project.set_schema(),
            call: |args| Dictionary::Project.set(args),
        },
        Tool {
            name: "dictionary_try",
            description: "Hear a pronunciation rule before saving it: the phrase is voiced without and with the rule (an entry as dictionary_set takes it: find, say, kind word, regex or phonemes, whole_word, case_sensitive) in the project's engine and voice (or voice). A job: follow it with studio_wait; its result names the file, which dictionary_try_file gives.",
            schema: || object(json!({ "pid": pid(), "phrase": { "type": "string" }, "rule": { "type": "object", "properties": { "find": { "type": "string" }, "say": { "type": "string" }, "kind": { "type": "string", "enum": ["word", "regex", "phonemes"] }, "whole_word": { "type": "boolean" }, "case_sensitive": { "type": "boolean" } }, "required": ["find", "say"], "description": "one dictionary entry" }, "voice": { "type": "string" } }), &["pid", "phrase", "rule"]),
            call: |args| post(project_path(args, "/dictionary/try")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "dictionary_try_file",
            description: "The sound of a dictionary_try as a file on this computer: file is the name its job answered.",
            schema: || object(json!({ "pid": pid(), "file": { "type": "string", "description": "file name from the dictionary_try job" } }), &["pid", "file"]),
            call: |args| get(project_path(args, &format!("/tries/{}", segment(&text(args, "file")?)))?),
        },
        // ---------------------------------------------------------------- cloud models: fal and Runware
        Tool {
            name: "cloud_catalog",
            description: "The cloud speech models of fal and Runware (models) and the state of each provider's catalog and key (providers); task narrows the models to speech or transcribe.",
            schema: || object(json!({ "task": { "type": "string", "enum": ["speech", "transcribe"] } }), &[]),
            call: |args| get(format!("/cloud/catalog{}", query(&[("task", given(args, "task"))]))),
        },
        Tool {
            name: "cloud_catalog_refresh",
            description: "Read the catalogs of fal and Runware again now, in the background; cloud_catalog shows them when they arrive.",
            schema: nothing,
            call: |_| post("/cloud/catalog/refresh".into(), json!({})),
        },
        Tool {
            name: "cloud_model_form",
            description: "The settings a cloud model takes, read from its own schema: each field with its type, choices, default and limits - the values cloud_estimate and a block's cloud settings use.",
            schema: || object(json!({ "provider": provider(), "id": { "type": "string", "description": "model id from cloud_catalog" } }), &["provider", "id"]),
            call: |args| get(format!("/cloud/form{}", query(&[("provider", Some(text(args, "provider")?)), ("id", Some(text(args, "id")?))]))),
        },
        Tool {
            name: "cloud_estimate",
            description: "What a cloud model will cost before running it: runs times for chars characters of text with the settings in values. Nothing is paid.",
            schema: || object(json!({ "provider": provider(), "id": { "type": "string" }, "values": { "type": "object" }, "runs": { "type": "integer", "minimum": 1 }, "chars": { "type": "integer", "minimum": 0 } }), &["provider", "id"]),
            call: |args| post("/cloud/estimate".into(), json!({
                "provider": text(args, "provider")?,
                "id": text(args, "id")?,
                "values": args.get("values").cloned().unwrap_or_else(|| json!({})),
                "runs": args.get("runs").and_then(Value::as_u64).unwrap_or(1),
                "chars": args.get("chars").and_then(Value::as_u64).unwrap_or(0),
            })),
        },
        Tool {
            name: "cloud_keys",
            description: "Whether a key of fal and of Runware is stored and where it comes from (the studio's store or an environment variable). The keys themselves are never shown.",
            schema: nothing,
            call: |_| get("/cloud/keys".into()),
        },
        Tool {
            name: "cloud_set_key",
            description: "Store the key of fal or Runware: the provider checks it first and it is kept only if it works. It is never shown back.",
            schema: || object(json!({ "provider": provider(), "api_key": { "type": "string" } }), &["provider", "api_key"]),
            call: |args| send(Method::PUT, format!("/cloud/keys/{}", segment(&text(args, "provider")?)), json!({ "api_key": text(args, "api_key")? })),
        },
        Tool {
            name: "cloud_delete_key",
            description: "Remove the stored key of fal or Runware; its models stop until a key is set again.",
            schema: || object(json!({ "provider": provider() }), &["provider"]),
            call: |args| send(Method::DELETE, format!("/cloud/keys/{}", segment(&text(args, "provider")?)), json!({})),
        },
        Tool {
            name: "cloud_spend",
            description: "What the cloud models of fal and Runware cost so far (the price after each run and the estimate before it), with the daily limit for agents and programs (daily_limit_usd); pid narrows it to one project.",
            schema: || object(json!({ "pid": pid() }), &[]),
            call: |args| get(format!("/cloud/spend{}", query(&[("project", given(args, "pid"))]))),
        },
        // ---------------------------------------------------------------- the OpenAI-compatible API for other programs
        Tool {
            name: "openai_api_status",
            description: "The studio's OpenAI-compatible API for other programs on this computer (/v1/audio/speech, /v1/audio/transcriptions, /v1/models): whether a key guards it and where it comes from, and the model names it takes for speech (each with its engine) and for transcription. The key itself is never shown.",
            schema: nothing,
            call: |_| get("/openai/settings".into()),
        },
        Tool {
            name: "openai_api_key_create",
            description: "Make a new key for the OpenAI-compatible API, replacing the old one: from now on a program needs Authorization: Bearer <key>. The key is answered this once, for the user to give their program.",
            schema: nothing,
            call: |_| post("/openai/key".into(), json!({})),
        },
        Tool {
            name: "openai_api_key_delete",
            description: "Remove the key of the OpenAI-compatible API: programs on this computer reach it without one again.",
            schema: nothing,
            call: |_| send(Method::DELETE, "/openai/key".into(), json!({})),
        },
        Tool {
            name: "openai_api_log",
            description: "The latest requests other programs made to the OpenAI-compatible API, newest first: when, which endpoint, model, voice, the text's size, the status, how long it took and the error.",
            schema: nothing,
            call: |_| get("/openai/log".into()),
        },
        Tool {
            name: "openai_api_log_clear",
            description: "Empty the log of the OpenAI-compatible API's requests.",
            schema: nothing,
            call: |_| send(Method::DELETE, "/openai/log".into(), json!({})),
        },
        Tool {
            name: "openai_api_models",
            description: "GET /v1/models of the OpenAI-compatible API, as a program sees it: the model names it takes.",
            schema: nothing,
            call: |_| get("/v1/models".into()),
        },
        Tool {
            name: "openai_api_speech",
            description: "Call /v1/audio/speech as a program would (to check what it gets): model (an engine alias from openai_api_status), input text, voice (a library voice name), response_format (mp3 by default, wav, flac, aac, pcm), speed (0.25 to 4), instructions (the direction), and the studio's own engine settings over the engine's defaults: seed, temperature, top_k, top_p, max_tokens, steps (Supertonic), loudness (off, video, podcast, acx). Answers the sound as a file on this computer.",
            schema: || object(json!({ "model": { "type": "string" }, "input": { "type": "string" }, "voice": { "type": "string" }, "response_format": { "type": "string", "enum": ["mp3", "wav", "flac", "aac", "pcm"] }, "speed": { "type": "number" }, "instructions": { "type": "string" }, "seed": { "type": "integer", "minimum": 0 }, "temperature": { "type": "number" }, "top_k": { "type": "integer", "minimum": 0 }, "top_p": { "type": "number" }, "max_tokens": { "type": "integer", "minimum": 0 }, "steps": { "type": "integer", "minimum": 1 }, "loudness": { "type": "string", "enum": ["off", "video", "podcast", "acx"] } }), &["model", "input", "voice"]),
            call: |args| post("/v1/audio/speech".into(), args.clone()),
        },
        Tool {
            name: "openai_api_transcribe",
            description: "Call /v1/audio/transcriptions as a program would: a sound or video file on this computer (path), model (from openai_api_status), response_format (json, text, verbose_json, srt, vtt).",
            schema: || object(json!({ "path": { "type": "string" }, "model": { "type": "string" }, "response_format": { "type": "string", "enum": ["json", "text", "verbose_json", "srt", "vtt"] }, "language": { "type": "string" } }), &["path"]),
            call: |args| {
                let mut fields = Vec::new();
                for field in ["model", "response_format", "language"] {
                    if let Some(value) = given(args, field) {
                        fields.push((field.to_string(), value));
                    }
                }
                upload("/v1/audio/transcriptions", local_file(args, "path")?, "file", fields)
            },
        },
        // ---------------------------------------------------------------- Listening: sound in
        Tool {
            name: "block_ref_set",
            description: "Give one block of a Speech project its own reference instead of a library voice: a sound file on this computer and what is said in it (text; empty - the studio recognises it). whole true puts the whole clip into the engine's context, so the block continues that clip's speech (Higgs); otherwise the clip is cut to the reference limit like a library voice. The block goes stale. Clear it with project_update, own_ref null.",
            schema: || object(json!({ "pid": pid(), "block": { "type": "string", "description": "block id from project_get" }, "path": { "type": "string", "description": "a sound or video file on this computer" }, "text": { "type": "string" }, "whole": { "type": "boolean" } }), &["pid", "block", "path"]),
            call: |args| {
                let mut fields = Vec::new();
                if let Some(t) = args.get("text").and_then(Value::as_str) {
                    fields.push(("text".to_string(), t.to_string()));
                }
                if args.get("whole").and_then(Value::as_bool) == Some(true) {
                    fields.push(("whole".to_string(), "1".to_string()));
                }
                upload(&project_path(args, &format!("/blocks/{}/ref", segment(&text(args, "block")?)))?, local_file(args, "path")?, "file", fields)
            },
        },
        Tool {
            name: "listen_quick_text",
            description: "Transcribe a local audio or video file without saving a Listening project. Returns a job_id; the completed job result contains text.",
            schema: || object(json!({
                "path": {"type":"string","description":"Audio or video file on this computer"},
                "engine": {"type":"string","description":"Recognition engine; omit for the default"},
                "lang": {"type":"string","description":"Language code or auto"}
            }), &["path"]),
            call: |args| {
                let settings = json!({
                    "engine": args.get("engine").and_then(Value::as_str).unwrap_or_default(),
                    "lang": args.get("lang").and_then(Value::as_str).unwrap_or("auto"),
                });
                upload("/listen/quick/text", local_file(args, "path")?, "file",
                    vec![("settings".to_owned(), settings.to_string())])
            },
        },
        Tool {
            name: "listen_upload",
            description: "Make a Listening recording of a sound or video file by uploading a copy of it, as the window does with a dropped file (listen_create_from_file reads it where it lies). Answers the recording's id.",
            schema: || id_only("path", "a sound or video file on this computer"),
            call: |args| upload("/listen/upload", local_file(args, "path")?, "file", Vec::new()),
        },
        Tool {
            name: "listen_record_live",
            description: "What live recognition of the microphone recording under way has heard: its phrases with their start and end in seconds, whether it still runs, and why it stopped when it failed.",
            schema: || object(json!({}), &[]),
            call: |_| get("/listen/record/live".into()),
        },
        Tool {
            name: "listen_record_stop",
            description: "Stop the microphone recording the person started in Listening and keep it as a Listening recording: answers its id; listen_transcribe recognises it.",
            schema: nothing,
            call: |_| post("/listen/record/stop".into(), json!({})),
        },
        Tool {
            name: "listen_audio",
            description: "A Listening recording's sound as a file on this computer.",
            schema: || id_only("pid", "recording id"),
            call: |args| get(format!("/listen/{}/audio", segment(&text(args, "pid")?))),
        },
        // ---------------------------------------------------------------- Speech: the queue, history, the live sound
        Tool {
            name: "project_queue",
            description: "The requests of a project waiting behind its running voicing, in order, each with its number (n) and when it was added.",
            schema: project_only,
            call: |args| get(project_path(args, "/queue")?),
        },
        Tool {
            name: "project_google_report",
            description: "Google Gemini voicing of a project: the batch waiting at Google now (its state and how many phrases are ready), the last job's result (mode standard or batch, phrases asked, ready, failed with Google's reason, cost estimate, seconds) and every finished or expired batch. The mode is the setting google_tts_mode: standard (direct requests, or_concurrency at a time), batch (half the tariff, Google takes up to a day) or auto (direct up to 10 phrases, batch from 11).",
            schema: project_only,
            call: |args| get(project_path(args, "/google")?),
        },
        Tool {
            name: "project_queue_clear",
            description: "Take every waiting request of a project off its queue; the voicing that runs goes on.",
            schema: project_only,
            call: |args| send(Method::DELETE, project_path(args, "/queue")?, json!({})),
        },
        Tool {
            name: "project_queue_remove",
            description: "Take one waiting request off a project's queue by its number (n) in project_queue.",
            schema: || object(json!({ "pid": pid(), "n": { "type": "integer", "minimum": 0 } }), &["pid", "n"]),
            call: |args| send(Method::DELETE, project_path(args, &format!("/queue/{}", args.get("n").and_then(Value::as_u64).ok_or("'n' is required")?))?, json!({})),
        },
        Tool {
            name: "history_list",
            description: "The takes voiced, across projects or in one (pid): the project, the block, its speaker and text, the take's number and file, when it was made, its length, how long it took (rtf), the first sound (first_ms), the seed and sampling, the voice and engine, its recognition error (wer) and whether it is the block's active take. Defaults to the library. Use scope=live for Live sessions or scope=all for both. A pid alone selects exactly that project, even a Live session; an explicit scope further limits it.",
            schema: || object(json!({ "pid": pid(), "scope": list_scope_schema() }), &[]),
            call: |args| {
                let scope = list_scope(args)?;
                let project = match args.get("pid") {
                    None => None,
                    Some(Value::String(id)) if !id.trim().is_empty() => Some(id.clone()),
                    Some(_) => return Err("'pid' must be a non-blank string".into()),
                };
                get(format!("/history{}", query(&[("pid", project), ("scope", scope)])))
            },
        },
        Tool {
            name: "speech_live_watch",
            description: "Listen to what is being voiced right now, for seconds: each block that starts, restarts (a defective take said again) and ends, with how soon its first sound came (first_ms); the sound itself is kept as a WAV file per block on this computer (files).",
            schema: || object(json!({ "seconds": seconds() }), &[]),
            call: |args| stream(Method::GET, "/speech/live".into(), None, args),
        },
        Tool {
            name: "say_start",
            description: "Start speaking aloud in the studio as you write: say_text sends your text piece by piece while you write it, each finished phrase is voiced at once and heard from the studio's window, without waiting for the end. voice is a voice of voices_list or an engine's own voice, engine an id of engines_list (default qwen3-tts: the first sound in about 0.1 s), lang a code or auto, direction how it should sound. Refused when the studio's window is not open, there being nothing to play it on. reading: literal (default) or markdown (send unchanged pieces; reads completed headings, paragraphs, items and link labels without destinations, URLs, tables or code blocks). Answers the session id.",
            schema: || object(json!({ "reading": { "type": "string", "enum": ["literal", "markdown"], "default": "literal" }, "voice": { "type": "string" }, "engine": { "type": "string" }, "lang": { "type": "string" }, "direction": { "type": "string" } }), &[]),
            call: |args| post("/speech/say".into(), args.clone()),
        },
        Tool {
            name: "say_text",
            description: "More text for a say_start session, as soon as you have it - a few words are enough; a phrase is said once it is finished (a full stop, a question or exclamation mark, a line break, or a long phrase at its comma). end true says what is left and closes the session. Answers at once.",
            schema: || object(json!({ "session": { "type": "string" }, "text": { "type": "string" }, "end": { "type": "boolean" } }), &["session", "text"]),
            // the text is passed as written: a piece's spaces join it to the next one
            call: |args| post(format!("/speech/say/{}", segment(&text(args, "session")?)), json!({ "text": args.get("text").and_then(Value::as_str).ok_or("'text' is required")?, "end": args.get("end").and_then(Value::as_bool).unwrap_or(false) })),
        },
        Tool {
            name: "say_stop",
            description: "Stop speaking in this session now: what waits is dropped, the phrase being voiced is cut off and the window falls silent - for when the person starts talking over the studio (a voice_floor event waiting for you is told as stopped). say_state then shows the phrases cut off as interrupted.",
            schema: || object(json!({ "session": { "type": "string" } }), &["session"]),
            call: |args| send(Method::DELETE, format!("/speech/say/{}", segment(&text(args, "session")?)), json!({})),
        },
        Tool {
            name: "say_continue",
            description: "Go on speaking after the person spoke over the studio (a voice_floor event waiting for you): their words were a remark, not a turn. The studio's voice, turned down while you decided, comes back up and the event is told as continued. Answers no_floor when no event waits (you decided late: the studio has stopped by itself after the setting live_interrupt_ms).",
            schema: || object(json!({ "session": { "type": "string" } }), &["session"]),
            call: |args| post(format!("/speech/say/{}/continue", segment(&text(args, "session")?)), json!({})),
        },
        Tool {
            name: "voice_floor",
            description: "Wait for the person to speak over the studio while it says something aloud in Live: the events after the first `after` (the `heard` of the last answer, 0 at first), waiting up to seconds (at most 55). Each: n, partial (what they are saying), words, at (seconds of the recording), mode, decided (null: it waits for you; stop, continue, ended - the studio finished by itself -, none - mode never) and auto (the studio decided on its own). The setting live_interrupt says who decides: agent (the default) - the studio goes on, about 18 dB quieter, and you decide: say_stop to give the person the floor, say_continue to go on; with no word from you within live_interrupt_ms (1200 by default) it stops by itself (auto true); always - it stops at once; never - it never stops, the event only tells you. A backchannel ('угу', 'yeah'), a cough or one word is no event. pending is the event waiting for you.",
            schema: || object(json!({ "after": { "type": "integer", "minimum": 0 }, "seconds": seconds() }), &[]),
            call: |args| get(format!("/speech/listen/floor{}", query(&[("after", args.get("after").and_then(Value::as_u64).map(|v| v.to_string())), ("seconds", args.get("seconds").and_then(Value::as_u64).map(|v| v.to_string()))]))),
        },
        Tool {
            name: "say_silence",
            description: "Stop everything said aloud now, in every session, as Live's stop button does.",
            schema: nothing,
            call: |_| send(Method::DELETE, "/speech/say".into(), json!({})),
        },
        Tool {
            name: "voice_listen_start",
            description: "Join the spoken conversation the person started with Live's microphone button: each phrase they end with a pause is recognised for voice_listen, and their speaking over the studio is a voice_floor event (by the setting live_interrupt: you decide, the studio stops at once, or never). Only the person turns the microphone on, with their own button in the window; no tool and no ui_* click does. When it is off this answers mic_off: ask the person to press Live, then call this again. engine changes the recogniser of the running conversation at once, the microphone recording on (the setting asr_engine is only the default for new recordings); the answer names the recogniser that hears now (asr), as mic_state does, and echo_guard: how the studio keeps from hearing itself (mode of the setting live_echo_guard, owner_gate whether the owner's voice gate takes part, problem when it cannot). Pair it with say_start: listen, answer with say_text as you write, listen again.",
            schema: || object(json!({ "lang": { "type": "string" }, "device": { "type": "string", "description": "a microphone of voice_record_devices; none: the default one" }, "engine": { "type": "string", "enum": ["parakeet", "nemotron", "gigaam", "whisper", "tinyasr"], "description": "the recogniser; none: the one in the settings" },
                "profile":{"type":"string","enum":["haru_4b_q8_0"],"description":"Join native Live only; omit engine, generation and live_profile."},
                "generation": {"type":"integer","minimum":1},
                "live_profile": {"type":"object","additionalProperties":false,"properties":{
                    "input":{"enum":["default","half_duplex"]},
                    "asr":{"type":"string","description":"Streaming audio.cpp ASR route_id; omit engine"},
                    "turn":{"type":"string","description":"timer, default or Smart Turn route_id"}
                }}
            }), &[]),
            call: |args| {
                crate::app::duplex_api::native_profile(args)?;
                post("/speech/listen".into(), args.clone())
            },
        },
        Tool {
            name: "voice_listen_playback",
            description: "Cumulative native frames actually played in this reply (24 kHz Haru). Only the native output owner can confirm; agents are denied. Never grants microphone access.",
            schema: || json!({"type":"object","additionalProperties":false,"properties":{
                "session_id":{"type":"string","minLength":1,"maxLength":128},
                "epoch":{"type":"integer","minimum":0},
                "reply_id":{"type":"string","minLength":1,"maxLength":128},
                "played_frames":{"type":"integer","minimum":0},
                "interrupted":{"type":"boolean","description":"Final Haru count after a receipt_required cut."}
            }, "required":["session_id","epoch","reply_id","played_frames"]}),
            call: |args| {
                crate::app::duplex_api::Receipt::parse(args)?;
                post("/speech/listen/playback".into(), args.clone())
            },
        },
        Tool {
            name: "voice_listen",
            description: "Wait up to seconds (at most 55) for final Live lines numbered n above after. Start after at 0, then pass heard. To also wake on a new draft at a short pause, start draft_after at 0 and advance it only when draft.n increases. Keep these cursors separate: draft may be null or unchanged, and lines may arrive with it. Both draft.text and partial are provisional: never answer or act on them. Process final lines only; skip echo true (the studio's own voice). typed true means the person typed the line. gated counts phrases withheld by the voice gate or wake word. If lines is empty and listening is true, wait again.",
            schema: || object(json!({
                "after": { "type": "integer", "minimum": 0 },
                "draft_after": { "type": "integer", "minimum": 0, "maximum": u64::MAX, "description": "Last draft.n seen (0 initially). Omit to wait for final lines only." },
                "seconds": seconds()
            }), &[]),
            call: |args| {
                let draft_after = args.get("draft_after").map(|value| {
                    value.as_u64().ok_or("'draft_after' must be an unsigned 64-bit integer")
                }).transpose()?;
                get(format!("/speech/listen/next{}", query(&[
                    ("after", args.get("after").and_then(Value::as_u64).map(|v| v.to_string())),
                    ("draft_after", draft_after.map(|v| v.to_string())),
                    ("seconds", args.get("seconds").and_then(Value::as_u64).map(|v| v.to_string())),
                ])))
            },
        },
        Tool {
            name: "voice_metrics",
            description: "Measure how the person speaks in the Live conversation, over their lines n from `from` to `to` of voice_listen (both counted; none: all): wpm (words a minute, from the recogniser's word timings when it gave them - wpm_source words - else from the lines' edges - lines), pauses (each silence of 500 ms or more inside their speech: start and end in seconds of the recording, ms, between_words true inside a line or false between two lines with no speech of the studio's in between, long from 1000 ms; pauses_500, pauses_1000), fillers (each filler word with its count and where, ms; RU and EN, plus the words of fillers.json in the studio's working folder; recognition often drops hesitation sounds like 'эээ' and 'um', so it is a lower bound), start_latency (ms from the end of each reply of the studio's to the person's first word: turns, the last and the median; below 0: they spoke over it), speech_secs, silence_secs (neither of you speaking), words. Lines of the studio's own voice heard back (echo) and typed lines are left out and counted; untimed_lines have no word timings (a streaming recogniser like Nemotron gives none) and are measured by their edges, so their inner pauses are not seen. The numbers are counted by the studio: quote them, do not count yourself.",
            schema: || object(json!({ "from": { "type": "integer", "minimum": 1 }, "to": { "type": "integer", "minimum": 1 } }), &[]),
            call: |args| get(format!("/speech/listen/metrics{}", query(&[("from", args.get("from").and_then(Value::as_u64).map(|v| v.to_string())), ("to", args.get("to").and_then(Value::as_u64).map(|v| v.to_string()))]))),
        },
        Tool {
            name: "voice_lines",
            description: "The person's lines of the Live conversation n from `from` to `to` (both counted; none: all), numbered as voice_listen numbers them, each with its words and where each starts and ends in seconds of the recording, to quote the person's own words back. words_source asr: the recogniser timed the words; none: it gave no timings (words null, never made up); typed: the person typed it. words false leaves the timings out. echo and typed as in voice_listen.",
            schema: || object(json!({ "from": { "type": "integer", "minimum": 1 }, "to": { "type": "integer", "minimum": 1 }, "words": { "type": "boolean" } }), &[]),
            call: |args| get(format!("/speech/listen/lines{}", query(&[("from", args.get("from").and_then(Value::as_u64).map(|v| v.to_string())), ("to", args.get("to").and_then(Value::as_u64).map(|v| v.to_string())), ("words", args.get("words").and_then(Value::as_bool).map(|v| v.to_string()))]))),
        },
        Tool {
            name: "say_voice",
            description: "The voice the person chose in Live for speaking aloud: engine, voice and sampling; say_start takes each one it is not given.",
            schema: nothing,
            call: |_| get("/speech/say/voice".into()),
        },
        Tool {
            name: "say_voice_set",
            description: "Choose the voice for speaking aloud, as Live's voice tab does: engine (engines_list), voice (voices_list; none: the engine's default) and sampling params (the engine's; none: its defaults).",
            schema: || object(json!({ "engine": { "type": "string" }, "voice": { "type": "string" }, "params": { "type": "object" } }), &["engine"]),
            call: |args| post("/speech/say/voice".into(), json!({ "engine": text(args, "engine")?, "voice": args.get("voice"), "params": args.get("params") })),
        },
        Tool {
            name: "mic_test_stop",
            description: "End the microphone test the person started: how long it heard, how loud at most, and the file of what it heard (mic_test_audio).",
            schema: nothing,
            call: |_| post("/record/test/stop".into(), json!({})),
        },
        Tool {
            name: "mic_test_audio",
            description: "The last microphone test's recording as a file on this computer.",
            schema: nothing,
            call: |_| get("/record/test/audio".into()),
        },
        Tool {
            name: "voice_listen_mute",
            description: "Mute the conversation's microphone, as the person's mute button in Live does. Only the person turns it back on: muted false answers mic_only_person. While muted it hears silence, and the conversation, what was heard and voice_listen go on.",
            schema: || object(json!({ "muted": { "type": "boolean" }, "toggle": { "type": "boolean" },
                "session_id":{"type":"string"}, "epoch":{"type":"integer","minimum":0} }), &[]),
            call: |args| post("/speech/listen/mute".into(), args.clone()),
        },
        Tool {
            name: "mic_state",
            description: "What the microphone does now, as the window's indicator shows it: on or not, for what (live, listening, voice, test), for how many seconds, whether the conversation is muted, and in Live the recogniser that hears now (asr) and its language. The microphone turns off by itself when no window of the studio has been open for a few seconds.",
            schema: nothing,
            call: |_| get("/mic/state".into()),
        },
        Tool {
            name: "studio_timings",
            description: "How long each step took, latest last, to compare engines with the person: asr - each phrase heard live (the recogniser, the speech's length, recognise_ms, after_speech_ms from the end of the person's speech to its text); tts - each phrase said aloud (engine and voice, heard_ms from its text arriving to its first sound, first_ms the engine's own time to it, synth_ms, audio_secs, queue_wait_ms the silence heard before it because it was not ready); load - an engine loaded for speaking (ms). kind picks one of them; last how many (100).",
            schema: || object(json!({ "kind": { "type": "string", "enum": ["asr", "tts", "load"] }, "last": { "type": "integer", "minimum": 1 } }), &[]),
            call: |args| get(format!("/timings{}", query(&[("kind", given(args, "kind")), ("last", args.get("last").and_then(Value::as_u64).map(|v| v.to_string()))]))),
        },
        Tool {
            name: "live_bench",
            description: "Measure Live and keep each run as a separate JSON file in the studio's bench folder (returns its path). latency - median and p95 after_speech_ms, first_ms, heard_ms, queue_wait_ms and gaps over 300 ms for the last rounds conversation steps (default 200); floor - false cuts and missed turns on built-in phrases or bench/floor.json [{text or audio, lang, interrupt}]; asr - WER on bench/asr.json [{audio, text, lang}], timed over rounds repetitions; duplex - plays rounds A/B pairs aloud from bench/duplex/manifest.json (default 1, max 10), without microphone or downloads. Check playback and interruptions; Russian meaning needs listening.",
            schema: || object(json!({ "kind": { "type": "string", "enum": ["latency", "floor", "asr", "duplex"], "description": "duplex plays paired local bench/duplex scenarios aloud on the installed native backend. Check exclusions and listen for Russian causality; no microphone." }, "rounds": { "type": "integer", "minimum": 1 } }), &["kind"]),
            call: |args| {
                let kind = text(args, "kind")?;
                if kind == "duplex" && (args.get("rounds").is_some_and(|r| !matches!(r.as_u64(), Some(1..=10)))
                    || args.as_object().is_some_and(|fields| fields.keys().any(|k| k != "kind" && k != "rounds"))) {
                    return Err("duplex takes only kind and optional rounds (1-10)".into());
                }
                post("/speech/bench".into(), json!({ "kind": kind, "rounds": args.get("rounds").and_then(Value::as_u64).unwrap_or(0) }))
            },
        },
        Tool {
            name: "live_role_list",
            description: "Roles for a Live conversation: ready ideas of who you play for the person to practise with (interviewer, investor, client, skeptic, boss, difficult colleague, audience, language partner, debate opponent, and the person's own). Each is a file in the studio's roles folder (folder): name, goal, persona, opens (a first line), turns, difficulty 1-3, lang, voice, checks (what counts as success), notes (what the person should avoid), last_review; playing is the one in play. A role is a suggestion, not a frame. lang gives the texts in another language than the window's.",
            schema: || object(json!({ "lang": { "type": "string" } }), &[]),
            call: |args| get(format!("/speech/roles{}", query(&[("lang", given(args, "lang"))]))),
        },
        Tool {
            name: "live_role_set",
            description: "Take a role for the Live conversation; the person may pick one in Live's window too (studio_status shows it as live_role). id: a role of live_role_list as it is; role: fields over it for this conversation (turns, persona, opens, anything), or with no id a role of your own (it needs a name; any other field is yours, fields of your own are kept as given); save true keeps it as a file under its id for next time, so the person and you can make up new roles and scenarios by talking - a hard conversation, a diction or language drill, a speech exercise, an improvisation, a scene of a play; lang: the language of its texts. Neither id nor role ends the role in play; remove true with an id puts that role's file into the bin. Nothing is enforced: the answer's brief says how a role works best, turns_taken counts your turns.",
            schema: || object(json!({ "id": { "type": "string" }, "role": { "type": "object" }, "lang": { "type": "string" }, "save": { "type": "boolean" }, "remove": { "type": "boolean" } }), &[]),
            call: |args| post("/speech/role".into(), json!({ "id": args.get("id"), "role": args.get("role"), "lang": args.get("lang"), "save": args.get("save"), "remove": args.get("remove") })),
        },
        Tool {
            name: "live_role_review",
            description: "The review of the conversation held under the role in play, kept as a file beside the roles: the person's numbers over their lines since the role was taken (metrics as voice_metrics: wpm, pauses, fillers, start_latency), their lines to quote, your turns, and before - how the numbers moved against the last review of the same role. Give what you noticed: quotes (three of the person's phrases worth repeating to them), fixes (three things to change), goal (one aim for the next round). Call it when the conversation is over, then tell the person.",
            schema: || object(json!({ "quotes": { "type": "array", "items": { "type": "string" } }, "fixes": { "type": "array", "items": { "type": "string" } }, "goal": { "type": "string" } }), &[]),
            call: |args| post("/speech/role/review".into(), json!({ "quotes": args.get("quotes"), "fixes": args.get("fixes"), "goal": args.get("goal") })),
        },
        Tool {
            name: "voice_listen_type",
            description: "Put a phrase into the conversation as if the person said it, as typing in Live's text field does: voice_listen gives it next.",
            schema: || object(json!({ "text": { "type": "string" } }), &["text"]),
            call: |args| post("/speech/listen/text".into(), json!({ "text": text(args, "text")? })),
        },
        Tool {
            name: "voice_listen_stop",
            description: "Turn the conversation's microphone off, as Live's end button does: what was heard stays a Listening recording (its id and how many phrases). Only the person turns it on again. To end only your part of the conversation, close your say_start session with say_stop.",
            schema: || object(json!({"session_id":{"type":"string"}, "epoch":{"type":"integer","minimum":0}}), &[]),
            call: |args| {
                let suffix = if args.get("session_id").is_some() || args.get("epoch").is_some() {
                    query(&[("session_id", Some(text(args,"session_id")?.to_string())),
                        ("epoch", Some(args["epoch"].as_u64().ok_or("epoch")?.to_string()))])
                } else { String::new() };
                send(Method::DELETE, format!("/speech/listen{suffix}"), json!({}))
            },
        },
        Tool {
            name: "say_state",
            description: "A say_start session: each phrase's generation state (said, waiting, interrupted or failed), length, first_ms (engine to first sound), heard_ms (from text arrival, including load and queue), queue_wait_ms (estimated gap before this phrase; zero if ready in time, none for the first), longest such gap and count over gaps_over_ms (300), waiting text and whether input is open. last limits the list to the last N phrases. Generation and timings do not prove playback. Optional played gives the attempt, confirmed continuous frames from zero, status (unknown, partial, complete or interrupted) and prefix. Missing means unknown. When asked to repeat what was heard, repeat only the confirmed prefix, not the last action. Interrupted speech does not mean an action was cancelled. If unsure, check its result instead of running it again.",
            schema: || object(json!({ "session": { "type": "string" }, "last": { "type": "integer", "minimum": 1 } }), &["session"]),
            call: |args| get(format!("/speech/say/{}{}", segment(&text(args, "session")?), query(&[("last", args.get("last").and_then(Value::as_u64).map(|v| v.to_string()))]))),
        },
        Tool {
            name: "job_events",
            description: "A job's progress as the window follows it, for seconds or until it ends: every stage, message and percent in order (studio_wait answers only where it got).",
            schema: || object(json!({ "job_id": { "type": "string" }, "seconds": seconds() }), &["job_id"]),
            call: |args| stream(Method::GET, format!("/jobs/{}/events", segment(&text(args, "job_id")?)), None, args),
        },
        // ---------------------------------------------------------------- Speech: projects from files, packages
        Tool {
            name: "project_package",
            description: "Pack a project into one .speechproj file in its export folder (the project and the voices it uses; with its voiced sound unless audio is false) to move it to another computer. Answers the file's name and size; project_export_file or project_export_save takes it from there.",
            schema: || object(json!({ "pid": pid(), "audio": { "type": "boolean" } }), &["pid"]),
            call: |args| post(project_path(args, "/package")?, json!({ "audio": args.get("audio").and_then(Value::as_bool).unwrap_or(true) })),
        },
        Tool {
            name: "project_import_package",
            description: "Make a project of a .speechproj file (project_package): answers its id and the voices it added to the library.",
            schema: || id_only("path", "the .speechproj file"),
            call: |args| upload("/speechproj/import", local_file(args, "path")?, "file", Vec::new()),
        },
        Tool {
            name: "project_create_from_subtitles",
            description: "Make a Speech project of a subtitles file (SRT, VTT, ASS, SSA): its lines become blocks. name names it (the file's name otherwise).",
            schema: || object(json!({ "path": { "type": "string" }, "name": { "type": "string" } }), &["path"]),
            call: |args| upload("/projects/from-subtitles", local_file(args, "path")?, "file", given(args, "name").map(|name| vec![("name".to_string(), name)]).unwrap_or_default()),
        },
        Tool {
            name: "book_preview",
            description: "Read a book (EPUB, FB2, PDF, DOCX, HTML, Markdown, TXT) to choose its chapters: answers its id, title, author, language, whether it has a cover, and the chapters (index, title, characters, estimated seconds of speech, its opening, skip naming one to leave out: empty, toc, front or cover), removed (footnote marks and site addresses taken out of the text) and names (capitalised words inside sentences met three times or more, the most frequent first). book_chapter gives a whole one; project_create_from_book makes the audiobook project.",
            schema: || id_only("path", "the book file"),
            call: |args| upload("/books/preview", local_file(args, "path")?, "file", Vec::new()),
        },
        Tool {
            name: "book_chapter",
            description: "One chapter of a book read by book_preview: its title and text.",
            schema: || object(json!({ "id": { "type": "string", "description": "book id from book_preview" }, "index": { "type": "integer", "minimum": 0 } }), &["id", "index"]),
            call: |args| get(format!("/books/{}/chapters/{}", segment(&text(args, "id")?), args.get("index").and_then(Value::as_u64).ok_or("'index' is required")?)),
        },
        Tool {
            name: "project_create_from_book",
            description: "Make an audiobook project of a book read by book_preview: chapters lists the ones to take (index, and a title or text of your own to replace theirs), voice the narrator, name the project's name, names the names book_preview found that go into the project's dictionary as rules to check (to set their stress), dialogue true puts the direct speech (a dialogue dash, quotations) apart from the author's words under its own speaker, as text_direct_speech cuts it. With into (a project id) the book is edited and that project is rebuilt from it instead: each paragraph that reads as the project's blocks (whatever markup, stress marks or speakers were added) keeps them with their takes, other paragraphs become new blocks, blocks whose text is gone are dropped; dry_run true answers only the counts (kept, added, dropped, dropped_voiced), the real run keeps a copy of the old project (backup).",
            schema: || object(json!({ "id": { "type": "string" }, "name": { "type": "string" }, "voice": { "type": "string" }, "dialogue": { "type": "boolean" }, "into": { "type": "string" }, "dry_run": { "type": "boolean" }, "names": { "type": "array", "items": { "type": "string" } }, "chapters": { "type": "array", "items": { "type": "object", "properties": { "index": { "type": "integer" }, "title": { "type": "string" }, "text": { "type": "string" } }, "required": ["index"] } } }), &["id", "chapters"]),
            call: |args| post("/projects/from-book".into(), args.clone()),
        },
        // ---------------------------------------------------------------- Speech: takes and export files
        Tool {
            name: "project_take_file",
            description: "A block's take as a sound file on this computer: file is the take's name from project_get.",
            schema: || object(json!({ "pid": pid(), "file": { "type": "string" } }), &["pid", "file"]),
            call: |args| get(project_path(args, &format!("/takes/{}", segment(&text(args, "file")?)))?),
        },
        Tool {
            name: "project_track_import",
            description: "Put sounds of this computer on a track of the book or play - music, sounds, ambience - beside the voices: paths are sound files and folders (a folder gives its sound files by name), copied into the project's media and laid one after another from at seconds (by default after the track's last clip), on the track whose id track names or a new one called name. The export mixes the tracks under the voices; each clip's start, cut and mix and each track's gain_db and muted are edited with project_update. Answers the project.",
            schema: || object(json!({ "pid": pid(), "paths": { "type": "array", "items": { "type": "string" } }, "track": { "type": "string" }, "name": { "type": "string" }, "at": { "type": "number", "minimum": 0 } }), &["pid", "paths"]),
            call: |args| post(project_path(args, "/tracks/import")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "music_studios",
            description: "Ultimate Music Studio on this computer: its id (yue2-studio), page and song_create fields for project_track_music. running=false means the studio is unavailable now, not that it is uninstalled.",
            schema: || object(json!({}), &[]),
            call: |_| get("/music/studios".into()),
        },
        Tool {
            name: "project_track_music",
            description: "Make music in Ultimate Music Studio (studio: yue2-studio) using the song form values from music_studios. Follow the returned job id with studio_wait. The song stays in the studio's library and its audio is copied to the project's media as a clip on track or a new track called name. Set at in seconds or omit it to append after the last clip.",
            schema: || object(json!({ "pid": pid(), "studio": { "type": "string", "enum": ["yue2-studio"] }, "values": { "type": "object" }, "track": { "type": "string" }, "name": { "type": "string" }, "at": { "type": "number", "minimum": 0 } }), &["pid", "studio", "values"]),
            call: |args| {
                if args["studio"] != "yue2-studio" {
                    return Err("'studio' must be yue2-studio (Ultimate Music Studio)".into());
                }
                post(project_path(args, "/tracks/music")?, body_without(args, &["pid"]))
            },
        },
        Tool {
            name: "project_track_upload",
            description: "Put one sound file on a track by uploading a copy of it, as the window does with a file picked there (project_track_import reads files and folders where they lie): path is the file, track the id of a track or none for a new one called name, at its start in seconds. Answers the project.",
            schema: || object(json!({ "pid": pid(), "path": { "type": "string" }, "track": { "type": "string" }, "name": { "type": "string" }, "at": { "type": "number", "minimum": 0 } }), &["pid", "path"]),
            call: |args| {
                let fields = ["track", "name", "at"].iter().filter_map(|k| args.get(*k).map(|v| (k.to_string(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())))).collect();
                upload(&project_path(args, "/tracks/upload")?, local_file(args, "path")?, "file", fields)
            },
        },
        Tool {
            name: "project_media_file",
            description: "A track clip's sound as a file on this computer: file is the clip's file from project_get (its tracks).",
            schema: || object(json!({ "pid": pid(), "file": { "type": "string" } }), &["pid", "file"]),
            call: |args| get(project_path(args, &format!("/media/{}", segment(&text(args, "file")?)))?),
        },
        Tool {
            name: "project_media_peaks",
            description: "A track clip's waveform as the track editor draws it: peaks of each 1/25 s (0..1, not scaled) and its length in seconds; file is the clip's file from project_get.",
            schema: || object(json!({ "pid": pid(), "file": { "type": "string" } }), &["pid", "file"]),
            call: |args| get(project_path(args, &format!("/media/{}/peaks", segment(&text(args, "file")?)))?),
        },
        Tool {
            name: "project_take_peaks",
            description: "A take's waveform as the track editor draws it: peaks of each 1/25 s (the loudest sample, 0..1, not scaled) and its length in seconds; file is the take's name from project_get.",
            schema: || object(json!({ "pid": pid(), "file": { "type": "string" } }), &["pid", "file"]),
            call: |args| get(project_path(args, &format!("/takes/{}/peaks", segment(&text(args, "file")?)))?),
        },
        Tool {
            name: "project_export_file",
            description: "An export of a project (file from project_exports) as a file on this computer.",
            schema: || object(json!({ "pid": pid(), "file": { "type": "string" } }), &["pid", "file"]),
            call: |args| get(project_path(args, &format!("/exports/{}", segment(&text(args, "file")?)))?),
        },
        Tool {
            name: "project_export_save",
            description: "Copy an export of a project (file from project_exports) to path: a file, or a folder to put it in under its name.",
            schema: || object(json!({ "pid": pid(), "file": { "type": "string" }, "path": { "type": "string" } }), &["pid", "file", "path"]),
            call: |args| post(project_path(args, "/save-export")?, json!({ "file": text(args, "file")?, "path": text(args, "path")? })),
        },
        Tool {
            name: "project_exports_to_folder",
            description: "Copy exports of a project (files from project_exports) into folder; without folder the user chooses it in a dialog on their screen.",
            schema: || object(json!({ "pid": pid(), "files": { "type": "array", "items": { "type": "string" } }, "folder": { "type": "string" } }), &["pid", "files"]),
            call: |args| post(project_path(args, "/exports-to-folder")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "project_export_reveal",
            description: "Show an export of a project in Explorer, selected, for the user.",
            schema: || object(json!({ "pid": pid(), "file": { "type": "string" } }), &["pid", "file"]),
            call: |args| post(project_path(args, &format!("/exports/{}/reveal", segment(&text(args, "file")?)))?, json!({})),
        },
        Tool {
            name: "project_export_save_as",
            description: "Ask the user where to save an export of a project, in a save dialog on their screen, and copy it there: answers the path, null when they cancelled.",
            schema: || object(json!({ "pid": pid(), "file": { "type": "string" } }), &["pid", "file"]),
            call: |args| post(project_path(args, &format!("/exports/{}/save-as", segment(&text(args, "file")?)))?, json!({})),
        },
        // ---------------------------------------------------------------- the Assistant panel
        Tool {
            name: "assistant_models",
            description: "Who answers in the Assistant panel (assistant), chosen independently of the director. agent: models:[], default:null, has_key:false. agent_connected means recent activity; only agent_polling means an agent is waiting now. The external agent calls assistant_requests_wait and replies with assistant_request_answer; the studio does not start polling for it. server: models:[{id,name}], default is a model id or null, has_key says whether an optional key is bound to this server. Keep the nonempty opaque server_id for assistant_chat. openrouter: models that support tools, with pricing, default and has_key; calls are billed to the user's OpenRouter key.",
            schema: nothing,
            call: |_| get("/chat/models".into()),
        },
        Tool {
            name: "assistant_chat",
            description: "Send messages to the Assistant panel and read its replies and tool events for seconds or until it finishes. Check assistant_models first: assistant confirms the expected recipient, it does not switch it. agent needs no model. server needs both model and server_id from the same catalog. openrouter needs a model and uses the user's paid OpenRouter key. A model alone cannot confirm a server. On 409 assistant_changed, stop and check assistant_models and the recipient again. Never retry automatically, substitute a default or a new id, or switch providers. Resend only after explicit confirmation.",
            schema: || {
                let mut schema = object(json!({
                    "assistant": { "type": "string", "enum": ["agent", "server", "openrouter"], "description": "Expected recipient from assistant_models, not a setting." },
                    "model": { "type": "string", "pattern": "\\S", "description": "Model id from assistant_models; required for server and openrouter." },
                    "server_id": { "type": "string", "pattern": "\\S", "description": "Only for assistant=server: copy the opaque recipient id from assistant_models exactly. It is not a URL or a key." },
                    "messages": {
                        "type": "array", "minItems": 1,
                        "items": {
                            "type": "object", "additionalProperties": false,
                            "properties": {
                                "role": { "type": "string", "enum": ["user", "assistant"] },
                                "content": { "type": "string" }
                            },
                            "required": ["role", "content"]
                        },
                        "contains": { "properties": { "content": { "pattern": "\\S" } } }
                    },
                    "project_id": { "type": "string" },
                    "language": { "type": "string" },
                    "seconds": seconds()
                }), &["messages"]);
                schema["additionalProperties"] = json!(false);
                schema["allOf"] = json!([
                    {
                        "if": { "required": ["assistant"], "properties": { "assistant": { "const": "server" } } },
                        "then": { "required": ["model", "server_id"] },
                        "else": { "not": { "required": ["server_id"] } }
                    },
                    {
                        "if": { "required": ["assistant"], "properties": { "assistant": { "const": "openrouter" } } },
                        "then": { "required": ["model"] }
                    }
                ]);
                schema
            },
            call: |args| {
                let assistant = match args.get("assistant") {
                    None => None,
                    Some(Value::String(name)) if matches!(name.as_str(), "agent" | "server" | "openrouter") => Some(name.as_str()),
                    _ => return Err("'assistant' must be agent, server or openrouter".into()),
                };
                if assistant == Some("server") {
                    if args.get("server_id").is_none() {
                        return Err("assistant=server requires 'server_id' from assistant_models".into());
                    }
                } else if args.get("server_id").is_some() {
                    return Err("'server_id' is only valid with assistant=server".into());
                }
                if matches!(assistant, Some("server" | "openrouter")) && args.get("model").is_none() {
                    return Err("server and openrouter require 'model' from assistant_models".into());
                }
                let messages = args["messages"].as_array().ok_or("'messages' must be an array")?;
                let mut has_content = false;
                for message in messages {
                    if !matches!(message["role"].as_str(), Some("user" | "assistant"))
                        || !message.as_object().is_some_and(|fields| fields.len() == 2)
                    {
                        return Err("Each message must have only 'role' (user or assistant) and 'content'".into());
                    }
                    let content = message["content"].as_str().ok_or("Message 'content' must be a string")?;
                    has_content |= !content.trim().is_empty();
                }
                if !has_content {
                    return Err("'messages' needs at least one non-blank message".into());
                }
                let mut body = json!({ "messages": messages });
                for (name, value) in args.as_object().ok_or("assistant_chat expects an object")? {
                    match name.as_str() {
                        "messages" => continue,
                        "seconds" => {
                            if !matches!(value.as_u64(), Some(1..=55)) {
                                return Err("'seconds' must be an integer from 1 to 55".into());
                            }
                            continue;
                        }
                        "assistant" | "model" | "server_id" | "project_id" | "language" => {
                            let field = value.as_str().ok_or_else(|| format!("'{name}' must be a string"))?;
                            if matches!(name.as_str(), "model" | "server_id") && field.trim().is_empty() {
                                return Err(format!("'{name}' must be a non-blank id from assistant_models"));
                            }
                            body[name] = value.clone();
                        }
                        _ => return Err("Unsupported assistant_chat argument".into()),
                    }
                }
                stream(Method::POST, "/chat".into(), Some(body), args)
            },
        },
        // ---------------------------------------------------------------- diagnostics and the journal
        Tool {
            name: "diagnostics_get",
            description: "The studio's diagnostics: version, system, graphics card against CUDA, ffmpeg, every component and whether it is on disk, what the engines' DLLs miss, and the latest log lines - as text to read and as data.",
            schema: nothing,
            call: |_| get("/diagnostics".into()),
        },
        Tool {
            name: "diagnostics_report",
            description: "Pack a bug report (the diagnostics, the activity journal and the log, keys masked) into a ZIP file: answers its path.",
            schema: nothing,
            call: |_| post("/diagnostics/report".into(), json!({})),
        },
        Tool {
            name: "diagnostics_report_reveal",
            description: "Show a bug report (path from diagnostics_report) in Explorer, selected, for the user.",
            schema: || id_only("path", "the report's path"),
            call: |args| post("/diagnostics/report/reveal".into(), json!({ "path": text(args, "path")? })),
        },
        Tool {
            name: "diagnostics_logs_reveal",
            description: "Open the folder of the studio's logs in Explorer, for the user.",
            schema: nothing,
            call: |_| post("/diagnostics/logs/reveal".into(), json!({})),
        },
        Tool {
            name: "journal_get",
            description: "The studio's activity journal, oldest first: what agents and the Assistant changed (verb, kind, target) and what the window told the user, each with its id and time.",
            schema: nothing,
            call: |_| get("/journal".into()),
        },
        Tool {
            name: "journal_note",
            description: "Write a line into the activity journal the user reads: text, and tone agent (default), work, done or error.",
            schema: || object(json!({ "text": { "type": "string" }, "tone": { "type": "string", "enum": ["agent", "work", "done", "error"] } }), &["text"]),
            call: |args| post("/journal".into(), json!({ "source": "studio", "tone": given(args, "tone").unwrap_or_else(|| "agent".into()), "text": text(args, "text")? })),
        },
        Tool {
            name: "journal_clear",
            description: "Empty the activity journal.",
            schema: nothing,
            call: |_| send(Method::DELETE, "/journal".into(), json!({})),
        },
        Tool {
            name: "journal_delete",
            description: "Remove one line of the activity journal by its id (journal_get).",
            schema: || object(json!({ "id": { "type": "integer", "minimum": 0 } }), &["id"]),
            call: |args| send(Method::DELETE, format!("/journal/{}", args.get("id").and_then(Value::as_u64).ok_or("'id' is required")?), json!({})),
        },
        // ---------------------------------------------------------------- this connection and the windows
        Tool {
            name: "agent_status",
            description: "This connection as the studio's settings show it: whether an agent is connected, its last call and how long ago, how many calls it made, and whether a window of the studio is open.",
            schema: nothing,
            call: |_| composite("agent"),
        },
        Tool {
            name: "windows_watch",
            description: "The studio's open windows (the last is the one the ui_* tools work in) and, for seconds, what the studio tells them: what changed behind them (a project, the journal, the voices) and the commands the ui_* tools send.",
            schema: || object(json!({ "seconds": seconds() }), &[]),
            call: |_| composite("windows"),
        },
        Tool {
            name: "window_focus",
            description: "Make an open window (its number from windows_watch) the one the ui_* tools work in, as when the user turns to it.",
            schema: || object(json!({ "window": { "type": "integer", "minimum": 0 } }), &["window"]),
            call: |_| composite("window_focus"),
        },
        Tool {
            name: "window_command_drop",
            description: "Give up a ui_* command a window has not answered (its id from windows_watch): the call waiting for it ends now with reason as its error.",
            schema: || object(json!({ "id": { "type": "string" }, "reason": { "type": "string" } }), &["id"]),
            call: |_| composite("window_drop"),
        },
        // ---------------------------------------------------------------- the voice gate (Live keys on the owner's voice)
        Tool {
            name: "voice_gate",
            description: "The voice gate's settings and state: whether it is on, the cosine threshold, the wake word (or none), whether to start on login, whether the owner has enrolled a voice, stale (a print an earlier version took with the recording's silence, which recognises no phrase of the owner: the gate does not use it until they enrol again), and the wake words on offer.",
            schema: nothing,
            call: |_| get("/voice-gate".into()),
        },
        Tool {
            name: "voice_gate_set",
            description: "Change the voice gate's settings: enabled, threshold (0..1, the voice strictness), wake_word (a word, or null for any speech from the owner), wake_lang (eSpeak-ng voice code for the phrase, e.g. ru/en/cmn), wake_threshold (0..1, the wake-phrase strictness), autostart. Only the fields given are changed.",
            schema: || object(json!({ "enabled": { "type": "boolean" }, "threshold": { "type": "number", "minimum": 0, "maximum": 1 }, "wake_word": { "type": ["string", "null"] }, "wake_lang": { "type": ["string", "null"] }, "wake_threshold": { "type": "number", "minimum": 0, "maximum": 1 }, "autostart": { "type": "boolean" } }), &[]),
            call: |args| post("/voice-gate".into(), args.clone()),
        },
        Tool {
            name: "voice_gate_enroll",
            description: "Learn the owner's voice from the last microphone recording (record one first with record_test), so the gate recognises it; the model is downloaded on first use.",
            schema: nothing,
            call: |_| post("/voice-gate/enroll".into(), json!({})),
        },
        Tool {
            name: "voice_gate_forget",
            description: "Forget the owner's enrolled voice.",
            schema: nothing,
            call: |_| send(Method::DELETE, "/voice-gate/owner".into(), json!({})),
        },
        Tool {
            name: "voice_gate_test",
            description: "Start ({on:true}) or stop ({on:false}) the live voice check: while on, the microphone records and recent speech is matched against the enrolled voice (read the match with voice_gate_score), so the owner sees how the model hears them and tunes the sensitivity. The microphone is the person's — an agent only reads.",
            schema: || object(json!({ "on": { "type": "boolean" } }), &[]),
            call: |args| post("/voice-gate/test".into(), args.clone()),
        },
        Tool {
            name: "voice_gate_score",
            description: "The live match of the voice check (voice_gate_test) against the enrolled voice, 0..1, with the configured threshold; ready is false until there is enough speech.",
            schema: nothing,
            call: |_| get("/voice-gate/score".into()),
        },
        Tool {
            name: "voice_gate_wake_score",
            description: "The live phone overlap of the voice check (voice_gate_test) with the configured wake phrase, 0..1, with the wake threshold; ready is false until there is enough speech or no phrase is set. The owner says the phrase and sees whether, and how strongly, it is recognised.",
            schema: nothing,
            call: |_| get("/voice-gate/wake-score".into()),
        },
        Tool {
            name: "studio_batch",
            description: "Run several tools in one call, in order, through this MCP server: calls is a list of {name, arguments}. It stops at the first that fails unless keep_going is true; answers each one's result or error. One call's time limit still applies, so put long work in jobs and studio_wait for them.",
            schema: || object(json!({ "calls": { "type": "array", "items": { "type": "object", "properties": { "name": { "type": "string" }, "arguments": { "type": "object" } }, "required": ["name"] } }, "keep_going": { "type": "boolean" } }), &["calls"]),
            call: |_| composite("batch"),
        },
    ]
}

/// What the live stream said, the sound of each block written to a WAV file in place of its pieces.
pub(super) async fn live_files(read: Value) -> Result<Value, String> {
    use base64::Engine;
    let mut events = Vec::new();
    let mut sound: Vec<((String, String), u32, Vec<f32>)> = Vec::new();
    for event in read["events"].as_array().cloned().unwrap_or_default() {
        if event["kind"] != "chunk" {
            events.push(event);
            continue;
        }
        let key = (event["project"].as_str().unwrap_or_default().to_string(), event["block"].as_str().unwrap_or_default().to_string());
        let rate = event["sr"].as_u64().and_then(|rate| u32::try_from(rate).ok()).filter(|rate| *rate > 0).ok_or("a live piece came without its sample rate")?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(event["data"].as_str().unwrap_or_default()).map_err(|e| format!("a live piece: {e}"))?;
        let samples = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        match sound.iter_mut().find(|(known, known_rate, _)| *known == key && *known_rate == rate) {
            Some((_, _, all)) => all.extend(samples),
            None => sound.push((key, rate, samples.collect())),
        }
    }
    let folder = super::agent_files().await?;
    let mut files = Vec::new();
    for ((project, block), rate, samples) in sound {
        let file = folder.join(format!("speech_live_watch-{}-{}-{}.wav", segment(&project), segment(&block), super::chrono_stamp()));
        let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
        let mut writer = hound::WavWriter::create(&file, spec).map_err(|e| format!("{}: {e}", file.display()))?;
        for sample in &samples {
            writer.write_sample(*sample).map_err(|e| format!("{}: {e}", file.display()))?;
        }
        writer.finalize().map_err(|e| format!("{}: {e}", file.display()))?;
        files.push(json!({ "project": project, "block": block, "file": file.to_string_lossy(), "seconds": samples.len() as f64 / f64::from(rate) }));
    }
    Ok(json!({ "events": events, "files": files, "ended": read["ended"] }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplex_bench_forwards_only_the_pair_count() {
        let tools = tools();
        let bench = tools.iter().find(|tool| tool.name == "live_bench").unwrap();
        assert!((bench.schema)()["properties"]["kind"]["enum"].as_array().unwrap().contains(&json!("duplex")));
        let args = json!({"kind":"duplex","rounds":2});
        let call = (bench.call)(&args).unwrap();
        assert_eq!(call.path, "/speech/bench");
        assert_eq!(call.method, Method::POST);
        assert!(matches!(call.payload, Payload::Json(body) if body == args));
        assert!((bench.call)(&json!({"kind":"duplex","path":"other"})).is_err());
        assert!((bench.call)(&json!({"kind":"duplex","rounds":11})).is_err());
    }

    #[test]
    fn dialogue_tool_only_for_native_separation_routes() {
        let [tool, _] = listen_process_tools();
        let mut args = json!({"pid":"recording1","operation":"separate_dialogue","rev":1,"start":0,"end":1});
        for task in ["sep", "diar", "ops"] {
            args["model"] = json!(crate::engines::profiles::route_id(&json!({"engine":"audio.cpp",
                "family":"dialogue_sidon2","model":"dialogue_sidon2_q8_0","task":task,
                "mode":"offline","planned_backend":"cpu"})));
            if task == "sep" {
                let call = (tool.call)(&args).unwrap();
                assert_eq!(call.path, "/listen/recording1/process");
                assert!(matches!(call.payload, Payload::Json(body) if body == body_without(&args, &["pid"])));
            } else {
                assert!((tool.call)(&args).is_err());
            }
        }
    }

    #[test]
    fn marker_tool_accepts_only_a_beat_route_and_never_a_write() {
        let [tool, _] = listen_process_tools();
        let id = crate::engines::profiles::route_id(&json!({"engine":"audio.cpp","family":"beat_this",
            "model":"beat_this_small0","task":"midi","mode":"offline","planned_backend":"cpu"}));
        let mut args = json!({"pid":"recording1","operation":"beat_markers","model":id,"rev":1,"start":2,"end":4});
        let call = (tool.call)(&args).unwrap();
        assert_eq!(call.path, "/listen/recording1/process");
        assert!(matches!(call.payload, Payload::Json(body) if body == body_without(&args, &["pid"])));
        args["keep"] = json!(true);
        assert!((tool.call)(&args).is_err());
        args.as_object_mut().unwrap().remove("keep");
        args["model"] = json!(format!("r1-{}", "a".repeat(64)));
        assert!((tool.call)(&args).is_err());
        args["model"] = json!("roformer");
        assert!((tool.call)(&args).is_err());
        args["operation"] = json!("isolate_speech");
        assert!((tool.call)(&args).is_ok());
    }

    #[test]
    fn history_list_keeps_pid_with_and_without_scope() {
        let tools = tools();
        let history = tools.iter().find(|tool| tool.name == "history_list").unwrap();
        assert_eq!((history.schema)()["properties"]["pid"], pid());
        for (args, expected) in [
            (json!({"pid":"session"}), "/history?pid=session"),
            (json!({"pid":"session","scope":"library"}), "/history?pid=session&scope=library"),
            (json!({"pid":"session","scope":"all"}), "/history?pid=session&scope=all"),
            (json!({"pid":"p /?&scope=all#%","scope":"live"}), "/history?pid=p%20%2F%3F%26scope%3Dall%23%25&scope=live"),
        ] {
            let call = (history.call)(&args).unwrap();
            assert_eq!(call.method, Method::GET);
            assert_eq!(call.path, expected);
            assert!(matches!(call.payload, Payload::None));
        }
        assert!((history.call)(&json!({"pid":"session","scope":null})).is_err());
        for invalid in [json!(null), json!(" "), json!([]), json!(false), json!(1)] {
            assert!((history.call)(&json!({"pid":invalid,"scope":"all"})).is_err());
        }
    }

    #[test]
    fn assistant_models_describes_each_recipient_without_starting_a_poll() {
        let tools = tools();
        let models = tools.iter().find(|tool| tool.name == "assistant_models").unwrap();
        assert_eq!((models.schema)(), nothing());
        let call = (models.call)(&json!({})).unwrap();
        assert_eq!(call.method, Method::GET);
        assert_eq!(call.path, "/chat/models");
        assert!(matches!(call.payload, Payload::None));
        for term in [
            "models:[]", "default:null", "has_key:false", "agent_connected", "recent activity", "agent_polling",
            "assistant_requests_wait", "assistant_request_answer", "models:[{id,name}]", "optional key",
            "opaque server_id", "openrouter", "OpenRouter key",
        ] {
            assert!(models.description.contains(term), "{term}");
        }
    }

    #[test]
    fn assistant_chat_schema_requires_only_the_selected_recipients_fields() {
        let tools = tools();
        let chat = tools.iter().find(|tool| tool.name == "assistant_chat").unwrap();
        for term in ["assistant_models", "does not switch", "409 assistant_changed", "Never retry automatically"] {
            assert!(chat.description.contains(term), "{term}");
        }
        let schema = (chat.schema)();
        assert_eq!(schema["required"], json!(["messages"]));
        assert_eq!(schema["additionalProperties"], false);
        let fields = &schema["properties"];
        assert_eq!(fields.as_object().unwrap().len(), 7);
        assert_eq!(fields["assistant"]["enum"], json!(["agent", "server", "openrouter"]));
        for name in ["assistant", "model", "server_id", "project_id", "language"] {
            assert_eq!(fields[name]["type"], "string");
        }
        for name in ["model", "server_id"] {
            assert_eq!(fields[name]["pattern"], r"\S");
            assert!(fields[name]["description"].as_str().unwrap().contains("assistant_models"));
        }
        assert_eq!(fields["seconds"], seconds());
        let messages = &fields["messages"];
        assert_eq!(messages["type"], "array");
        assert_eq!(messages["minItems"], 1);
        assert_eq!(messages["contains"]["properties"]["content"]["pattern"], r"\S");
        let item = &messages["items"];
        assert_eq!(item["required"], json!(["role", "content"]));
        assert_eq!(item["additionalProperties"], false);
        assert_eq!(item["properties"]["role"]["enum"], json!(["user", "assistant"]));
        assert_eq!(item["properties"]["content"]["type"], "string");
        for (index, mode, required) in [(0, "server", json!(["model", "server_id"])), (1, "openrouter", json!(["model"]))] {
            let rule = &schema["allOf"][index];
            assert_eq!(rule["if"]["required"], json!(["assistant"]));
            assert_eq!(rule["if"]["properties"]["assistant"]["const"], mode);
            assert_eq!(rule["then"]["required"], required);
        }
        assert_eq!(schema["allOf"][0]["else"]["not"]["required"], json!(["server_id"]));
    }

    #[test]
    fn assistant_chat_stream_preserves_history_and_recipient_without_substitution() {
        let tools = tools();
        let chat = tools.iter().find(|tool| tool.name == "assistant_chat").unwrap();
        let messages = json!([{"role":"assistant","content":"Hello"}, {"role":"user","content":" Hi "}]);
        for (mut expected, timeout) in [
            (json!({"assistant":"agent"}), None),
            (json!({"assistant":"openrouter", "model":"org/chat"}), Some(1)),
            (json!({"assistant":"server", "model":"chat", "server_id":" id:/?#% ", "project_id":"p", "language":"ru"}), Some(55)),
            (json!({"assistant":"server", "model":"chat", "server_id":"other-server"}), Some(17)),
            (json!({"model":"legacy"}), None),
        ] {
            expected["messages"] = messages.clone();
            let mut args = expected.clone();
            if let Some(seconds) = timeout {
                args["seconds"] = json!(seconds);
            }
            let call = (chat.call)(&args).unwrap();
            assert_eq!(call.method, Method::POST);
            assert_eq!(call.path, "/chat");
            let Payload::Stream { body: Some(body), seconds } = call.payload else { panic!("expected chat stream") };
            assert_eq!(body, expected);
            assert_eq!(seconds, timeout.unwrap_or(10));
        }
    }

    #[test]
    fn assistant_chat_rejects_missing_or_conflicting_recipient_fields() {
        let tools = tools();
        let chat = tools.iter().find(|tool| tool.name == "assistant_chat").unwrap();
        let base = json!({"messages":[{"role":"user","content":"Hi"}], "model":"chat"});
        for invalid in [json!("unknown"), json!(" server "), json!(null), json!(1)] {
            let mut args = base.clone();
            args["assistant"] = invalid;
            assert!((chat.call)(&args).is_err());
        }
        for mode in [None, Some("agent"), Some("openrouter")] {
            let mut args = base.clone();
            if let Some(mode) = mode {
                args["assistant"] = json!(mode);
            }
            for id in [json!("id"), json!(null), json!("")] {
                args["server_id"] = id;
                assert!((chat.call)(&args).is_err(), "{args}");
            }
        }
        let mut server = base.clone();
        server["assistant"] = json!("server");
        server["server_id"] = json!("id");
        let mut cloud = base;
        cloud["assistant"] = json!("openrouter");
        for (mut args, field) in [(server.clone(), "server_id"), (server, "model"), (cloud, "model")] {
            args.as_object_mut().unwrap().remove(field);
            assert!((chat.call)(&args).is_err(), "missing {field}");
            for invalid in [json!(null), json!(""), json!(" "), json!("\t\n"), json!(1), json!(true)] {
                args[field] = invalid;
                assert!((chat.call)(&args).is_err(), "{args}");
            }
        }
    }

    #[test]
    fn assistant_chat_rejects_invalid_messages_and_unsupported_arguments() {
        let tools = tools();
        let chat = tools.iter().find(|tool| tool.name == "assistant_chat").unwrap();
        let mut args = json!({"assistant":"agent"});
        assert!((chat.call)(&args).is_err());
        for messages in [
            json!(null), json!({}), json!([]), json!(["text"]), json!([{"role":"user"}]), json!([{"content":"Hi"}]),
            json!([{"role":"system","content":"Hi"}]), json!([{"role":"user","content":false}]),
            json!([{"role":"user","content":" "}]), json!([{"role":"user","content":"Hi","token":"synthetic"}]),
        ] {
            args["messages"] = messages;
            assert!((chat.call)(&args).is_err(), "{args}");
        }
        args["messages"] = json!([{"role":"user","content":"Hi"}]);
        for field in ["url", "srv_url", "token", "tokens", "password", "passwords", "api_key", "extra"] {
            let mut invalid = args.clone();
            invalid[field] = json!("synthetic");
            let Err(error) = (chat.call)(&invalid) else { panic!("accepted {field}") };
            assert!(!error.contains("synthetic"));
        }
        for (field, value) in [("project_id", json!({})), ("language", json!(1)), ("seconds", json!(0)), ("seconds", json!(56))] {
            let mut invalid = args.clone();
            invalid[field] = value;
            assert!((chat.call)(&invalid).is_err(), "{field}");
        }
    }

    #[test]
    fn project_dictionary_pages_keep_the_escaped_pid_and_zero_revision_across_chunks() {
        let tools = tools();
        let get = tools.iter().find(|tool| tool.name == "project_dictionary_get").unwrap();
        let schema = (get.schema)();
        assert_eq!(schema["required"], json!(["pid"]));
        assert_eq!(schema["properties"]["pid"]["type"], "string");
        assert!((get.call)(&json!({})).is_err());
        for (args, query) in [
            (json!({"pid": "p/a?"}), "from=0"),
            (json!({"pid": "p/a?", "offset": 0}), "from=0&offset=0"),
            (json!({"pid": "p/a?", "from": 7, "limit": 1, "rev": 0}), "from=7&limit=1&rev=0"),
            (json!({"pid": "p/a?", "from": 7, "limit": 1, "offset": 28000, "rev": 0}),
                "from=7&limit=1&offset=28000&rev=0"),
            (json!({"pid": "p/a?", "from": 8, "rev": 0}), "from=8&rev=0"),
        ] {
            let call = (get.call)(&args).unwrap();
            assert_eq!(call.method, Method::GET);
            assert_eq!(call.path, format!("/projects/p%2Fa%3F/dictionary?{query}"));
            assert!(matches!(call.payload, Payload::None));
        }
    }

    #[test]
    fn project_dictionary_revision_is_a_safe_integer_on_read_and_replacement() {
        let tools = tools();
        let get = tools.iter().find(|tool| tool.name == "project_dictionary_get").unwrap();
        let set = tools.iter().find(|tool| tool.name == "project_dictionary_set").unwrap();
        assert_eq!((set.schema)()["required"], json!(["pid", "entries", "rev"]));
        assert!((set.call)(&json!({"entries": []})).is_err());
        for rev in [json!(null), json!("0"), json!(false), json!(-1), json!(0.5),
            json!([]), json!({}), json!(9_007_199_254_740_992u64)] {
            assert!((get.call)(&json!({"pid": "p", "rev": rev})).is_err(), "{rev}");
            assert!((set.call)(&json!({"pid": "p", "rev": rev, "entries": []})).is_err(), "{rev}");
        }
        let mut args = json!({"pid": "p", "rev": 9_007_199_254_740_991u64});
        assert_eq!((get.call)(&args).unwrap().path, "/projects/p/dictionary?from=0&rev=9007199254740991");
        args["entries"] = json!([]);
        let call = (set.call)(&args).unwrap();
        assert_eq!(call.method, Method::PUT);
        assert_eq!(call.path, "/projects/p/dictionary?rev=9007199254740991");
        let Payload::Json(body) = call.payload else { panic!("expected JSON") };
        assert_eq!(body, json!({"entries": []}));
    }

    fn fragment() -> &'static Tool {
        super::super::tools().iter().find(|tool| tool.name == "project_block_fragment").unwrap()
    }

    fn assert_fragment(args: &Value, path: &str, expected: Value) {
        let call = (fragment().call)(args).unwrap();
        assert_eq!(call.method, Method::POST);
        assert_eq!(call.path, path);
        let Payload::Json(body) = call.payload else { panic!("expected JSON") };
        assert_eq!(body, expected);
    }

    #[test]
    fn fragment_schema_and_route_sample_require_a_nonempty_range() {
        let tool = fragment();
        let schema = (tool.schema)();
        assert_eq!(schema["required"], json!(["pid", "bid", "from", "to", "text"]));
        assert_eq!(schema["properties"]["expect_text"]["type"], "string");
        let take = &schema["properties"]["expect_take"];
        assert_eq!(take["type"], json!(["integer", "null"]));
        assert_eq!(take["minimum"], 0);
        assert_eq!(take["maximum"], u32::MAX);

        let mut args = json!({
            "pid": "x1", "bid": "x1", "from": 0, "to": 1, "text": "x1", "expect_text": "x1", "expect_take": 1
        });
        assert_fragment(
            &args,
            "/projects/x1/blocks/x1/fragment",
            json!({"from": 0, "to": 1, "text": "x1", "expect_text": "x1", "expect_take": 1}),
        );
        args["from"] = json!(1);
        assert!((tool.call)(&args).is_err());
    }

    #[test]
    fn fragment_forwards_the_supplied_snapshot_for_server_staleness_checks() {
        let original = " Я\u{1F600}кот";
        for take in [Value::Null, json!(0), json!(u32::MAX)] {
            let mut args = json!({
                "pid": "p", "bid": "b", "from": 4, "to": 6, "text": " ит ",
                "expect_text": original, "expect_take": take
            });
            assert_fragment(
                &args,
                "/projects/p/blocks/b/fragment",
                json!({"from": 4, "to": 6, "text": " ит ", "expect_text": original, "expect_take": take}),
            );
            args["to"] = json!(7);
            assert!((fragment().call)(&args).is_err());
        }
    }

    #[test]
    fn fragment_without_snapshot_escapes_ids_and_only_sends_the_edit() {
        let args = json!({
            "pid": "p/a", "bid": "b?#%", "from": 2, "to": 5, "text": "new",
            "path": "/other", "file": "other.wav"
        });
        assert_fragment(
            &args,
            "/projects/p%2Fa/blocks/b%3F%23%25/fragment",
            json!({"from": 2, "to": 5, "text": "new"}),
        );
    }

    #[test]
    fn fragment_rejects_invalid_arguments_before_routing() {
        let call = fragment().call;
        let valid = json!({
            "pid": "p", "bid": "b", "from": 1, "to": 2, "text": "new", "expect_text": "old", "expect_take": null
        });
        for key in ["pid", "bid", "from", "to", "text", "expect_text", "expect_take"] {
            let mut args = valid.clone();
            args.as_object_mut().unwrap().remove(key);
            assert!(call(&args).is_err(), "missing {key}");
        }
        for (key, invalid) in [
            ("pid", json!(["", "..", null, 1])),
            ("bid", json!([" ", ".", false])),
            ("from", json!([-1, 0.5, "0", null, false, 3, u64::MAX])),
            ("to", json!([0, -1, 2.5, "2", null, true, u64::MAX])),
            ("text", json!(["", " \n\t", null, 1])),
            ("expect_text", json!(["", null, 1, false, ["old"]])),
            ("expect_take", json!([-1, 1.5, "1", true, {}, [], 4294967296u64, u64::MAX])),
        ] {
            for value in invalid.as_array().unwrap() {
                let mut args = valid.clone();
                args[key] = value.clone();
                assert!(call(&args).is_err(), "{key} = {value}");
            }
        }
    }
}
