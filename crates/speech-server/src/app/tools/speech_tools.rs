//! Tools of Speech and Listening: each is a route of the studio's API, as the window calls it.

use std::path::PathBuf;

use axum::http::Method;
use axum::response::Response;
use serde_json::{json, Value};

use super::{body_without, get, object, pid, post, project_only, project_path, query, segment, send, text, Call, Payload, Tool};
use crate::app::{revisions::parse_revision, text_api::DICTIONARY_REV_HEADER};

fn listen_pid() -> Value {
    json!({ "type": "string", "description": "recording id (listen_create_from_file, projects_list with kind listening)" })
}

fn listen_only() -> Value {
    object(json!({ "pid": listen_pid() }), &["pid"])
}

fn listen_path(args: &Value, rest: &str) -> Result<String, String> {
    Ok(format!("/listen/{}{rest}", segment(&text(args, "pid")?)))
}

fn local_file(args: &Value, name: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(text(args, name)?);
    if !path.is_file() {
        return Err(format!("{} is not a file on this computer.", path.display()));
    }
    Ok(path)
}

const LIST_SCOPES: [&str; 3] = ["library", "live", "all"];

pub(super) fn list_scope_schema() -> Value {
    json!({
        "type": "string", "enum": LIST_SCOPES,
        "description": "library excludes Live sessions; live selects only sessions with a Live marker; all includes both. Older projects without a marker stay in the library regardless of name."
    })
}

pub(super) fn list_scope(args: &Value) -> Result<Option<String>, String> {
    let fields = args.as_object().ok_or("List arguments must be an object")?;
    match fields.get("scope") {
        None => Ok(None),
        Some(Value::String(scope)) if LIST_SCOPES.contains(&scope.as_str()) => Ok(Some(scope.clone())),
        Some(_) => Err("bad_scope: 'scope' must be library, live or all".into()),
    }
}

pub(super) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn dictionary_number(args: &Value, name: &str, minimum: u64) -> Result<Option<u64>, String> {
    let Some(value) = args.get(name) else { return Ok(None) };
    value.as_u64()
        .filter(|number| (minimum..=MAX_SAFE_INTEGER).contains(number))
        .map(Some)
        .ok_or_else(|| format!("'{name}' must be an integer from {minimum} to {MAX_SAFE_INTEGER}"))
}

pub(super) enum Dictionary {
    Global,
    Project,
}

impl Dictionary {
    fn path(&self, args: &Value) -> Result<String, String> {
        match self {
            Self::Global => Ok("/dictionary".into()),
            Self::Project => project_path(args, "/dictionary"),
        }
    }

    fn revision_schema(&self) -> Value {
        match self {
            Self::Global => json!({
                "type": "string", "minLength": 1,
                "description": "Global dictionary snapshot (64 lowercase SHA-256 hex digits). Pass the first page's rev on subsequent pages and replacement; a mismatch returns 409 dictionary_changed."
            }),
            Self::Project => json!({
                "type": "integer", "minimum": 0, "maximum": MAX_SAFE_INTEGER,
                "description": "Project revision. Pass the first page's rev on subsequent pages and replacement; a mismatch returns 409 project_changed."
            }),
        }
    }

    pub(super) fn get_schema(&self) -> Value {
        let mut properties = json!({
            "from": { "type": "integer", "minimum": 0, "maximum": MAX_SAFE_INTEGER, "default": 0,
                "description": "Entry index, starting at 0. Use next from the previous page; at the end next equals total." },
            "limit": { "type": "integer", "minimum": 1, "maximum": MAX_SAFE_INTEGER,
                "description": "Maximum entries per page. Pretty JSON targets 40000 bytes and never exceeds 60000." },
            "offset": { "type": "integer", "minimum": 0, "maximum": MAX_SAFE_INTEGER,
                "description": "Byte offset within one oversized entry, not an entry index. For a non-null chunk.next_offset, repeat from=chunk.index with that offset and the same rev (required for nonzero offset). Decode each chunk.data_base64 (standard Base64) and join the bytes up to chunk.total_bytes before parsing compact UTF-8 JSON. When next_offset is null, next advances by one; omit offset for the next entry." },
            "rev": self.revision_schema()
        });
        match self {
            Self::Global => object(properties, &[]),
            Self::Project => {
                properties["pid"] = pid();
                object(properties, &["pid"])
            }
        }
    }

    pub(super) fn set_schema(&self) -> Value {
        let mut properties = json!({
            "entries": { "type": "array", "items": { "type": "object" },
                "description": "All entries in order. An explicit empty array clears the dictionary." },
            "rev": self.revision_schema()
        });
        match self {
            Self::Global => {
                properties["rev"]["pattern"] = json!("^[0-9a-f]{64}$");
                object(properties, &["entries", "rev"])
            }
            Self::Project => {
                properties["pid"] = pid();
                object(properties, &["pid", "entries", "rev"])
            }
        }
    }

    fn revision(&self, args: &Value) -> Result<Option<String>, String> {
        match self {
            Self::Global => match args.get("rev") {
                None => Ok(None),
                Some(Value::String(token)) if !token.trim().is_empty() => Ok(Some(token.clone())),
                Some(_) => Err("'rev' must be a non-empty string".into()),
            },
            Self::Project => Ok(dictionary_number(args, "rev", 0)?.map(|rev| rev.to_string())),
        }
    }

    pub(super) fn get(&self, args: &Value) -> Result<Call, String> {
        if !args.is_object() {
            return Err("Dictionary arguments must be an object".into());
        }
        let path = self.path(args)?;
        let from = dictionary_number(args, "from", 0)?.unwrap_or(0);
        let limit = dictionary_number(args, "limit", 1)?;
        let offset = dictionary_number(args, "offset", 0)?;
        let rev = self.revision(args)?;
        if offset.is_some_and(|bytes| bytes != 0) && rev.is_none() {
            return Err("A nonzero 'offset' requires 'rev'".into());
        }
        let page = query(&[
            ("from", Some(from.to_string())),
            ("limit", limit.map(|count| count.to_string())),
            ("offset", offset.map(|bytes| bytes.to_string())),
            ("rev", rev),
        ]);
        get(format!("{path}{page}"))
    }

    pub(super) fn set(&self, args: &Value) -> Result<Call, String> {
        let path = self.path(args)?;
        if args.get("base_rev").is_some() {
            return Err("Use 'rev', not 'base_rev', to replace a dictionary".into());
        }
        let entries = args.get("entries").and_then(Value::as_array)
            .ok_or("'entries' is required and must be an array")?;
        let rev = self.revision(args).map_err(|_| "invalid_revision")?.ok_or("invalid_revision")?;
        if matches!(self, Self::Global) && (rev.len() != 64 || !rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))) {
            return Err("invalid_revision".into());
        }
        let snapshot = query(&[("rev", Some(rev))]);
        send(Method::PUT, format!("{path}{snapshot}"), json!({ "entries": entries }))
    }
}

pub(super) async fn snapshot(response: Response, read: &str, writing: bool) -> Result<Value, String> {
    let global = read == "dictionary_get";
    let header = if global { DICTIONARY_REV_HEADER } else { super::REV_HEADER };
    let mut headers = response.headers().get_all(header).into_iter();
    let raw = headers.next().ok_or_else(|| format!("missing {header}"))?;
    if headers.next().is_some() {
        return Err(format!("repeated {header}"));
    }
    let invalid = || format!("invalid {header}");
    let revision = if global {
        let token = raw.to_str().map_err(|_| invalid())?;
        if token.len() != 64 || !token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(invalid());
        }
        Value::from(token)
    } else {
        Value::from(parse_revision(raw.as_bytes()).ok_or_else(invalid)?)
    };

    let reply = super::reply_of(response).await?;
    let mut value: Value = serde_json::from_slice(&reply.bytes).map_err(|error| format!("invalid snapshot JSON: {error}"))?;
    let fields = value.as_object_mut().ok_or("expected a snapshot object")?;
    let key = if read == "project_get" {
        "_studio_rev"
    } else {
        let entries = fields.get("entries").and_then(Value::as_array).ok_or("expected dictionary entries")?;
        if !entries.iter().all(Value::is_object) {
            return Err("expected dictionary entry objects".into());
        }
        if !writing && !fields.contains_key("rev") {
            return Err("missing dictionary page revision".into());
        }
        "rev"
    };
    if fields.get(key).is_some_and(|body| *body != revision) {
        return Err(format!("{key} does not match {header}"));
    }
    fields.insert(key.into(), revision);
    Ok(value)
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        // ---------------------------------------------------------------- Speech projects
        Tool {
            name: "projects_list",
            description: "The projects: Speech scripts (kind speech: name, blocks, ready) and Listening recordings (kind listening: name, duration, lines, speakers, transcribed), the newest first. Defaults to the library. Use scope=live for Live sessions or scope=all for both.",
            schema: || object(json!({ "scope": list_scope_schema() }), &[]),
            call: |args| get(format!("/projects{}", query(&[("scope", list_scope(args)?)]))),
        },
        Tool {
            name: "project_create",
            description: "A new Speech project from a text: paragraphs become blocks; lines like \"Anna: ...\" or \"[Anna] ...\" become a dialogue, each speaker with a voice of its own. split takes paragraphs (a long paragraph cut at sentences), blank (a paragraph between blank lines kept whole, however long) or lines (each line a block). voice is a voice name of voices_list (none: the engine's base voice); engine an id of engines_list (default higgs; drama3 needs a 6 GB card and, under 24 GB, 32 GB of RAM); lang a code or auto. corpus ru_hard instead of text makes the engine check: hard Russian phrases (homographs, «ё», stress people get wrong, numbers, dates, abbreviations), a block each, with the check by recognition on - voice it with project_synth and read project_quality for the phrases the engine says wrong.",
            schema: || object(json!({ "name": { "type": "string" }, "text": { "type": "string" }, "corpus": { "type": "string", "enum": ["ru_hard"] }, "voice": { "type": "string" }, "lang": { "type": "string" }, "engine": { "type": "string", "enum": crate::engines::all().iter().map(|e| e.id).collect::<Vec<_>>() }, "split": { "type": "string", "enum": ["paragraphs", "blank", "lines"], "description": "paragraphs (default: a long paragraph cut at sentences), blank (a paragraph between blank lines kept whole) or lines (one block per non-empty line)" } }), &[]),
            call: |args| post("/projects".into(), args.clone()),
        },
        Tool {
            name: "project_restore",
            description: "Take a deleted project back: project_delete moves a project (Speech or Listening) to the system's recycle bin, and this restores the one deleted last under that pid, as the window's Undo does. Fails when the bin was emptied or the project is already in place.",
            schema: project_only,
            call: |args| post(project_path(args, "/restore")?, json!({})),
        },
        Tool {
            name: "project_get",
            description: "A Speech project whole: settings, cast (speaker -> voice), chapters with blocks, each block with its text, speaker, voice, direction, takes (with their check: WER, similarity, issues) and status (new, stale, ready, error). Keep _studio_rev with this snapshot for project_update. The project's pronunciation dictionary is not part of it: project_dictionary_get reads its rules.",
            schema: project_only,
            call: |args| get(project_path(args, "")?),
        },
        Tool {
            name: "project_update",
            description: "Save the whole Speech project from project_get with your edits. Keep project._studio_rev or pass it as base_rev to reject intervening saves; omitting both disables this check. On project_changed read again and reapply your edits. Returns the saved project with its new _studio_rev. Changed blocks go stale automatically. Only project_dictionary_set changes the project's pronunciation dictionary.",
            schema: || object(json!({
                "pid": pid(),
                "project": { "type": "object", "properties": {
                    "_studio_rev": { "type": "integer", "minimum": 0, "maximum": MAX_SAFE_INTEGER }
                } },
                "base_rev": { "type": "integer", "minimum": 0, "maximum": MAX_SAFE_INTEGER,
                    "description": "Revision of the snapshot you edited. Must match project._studio_rev if both are supplied." }
            }), &["pid", "project"]),
            call: |args| {
                let path = project_path(args, "")?;
                if args.get("rev").is_some() {
                    return Err("Use 'base_rev', not 'rev', for project_update".into());
                }
                let project = args.get("project").filter(|value| value.is_object()).ok_or("'project' must be an object")?;
                let embedded = dictionary_number(project, "_studio_rev", 0)?;
                let explicit = dictionary_number(args, "base_rev", 0)?;
                if embedded.is_some() && explicit.is_some() && embedded != explicit {
                    return Err("'base_rev' and 'project._studio_rev' must match".into());
                }
                let snapshot = query(&[("rev", embedded.or(explicit).map(|rev| rev.to_string()))]);
                send(Method::PUT, format!("{path}{snapshot}"), body_without(project, &["_studio_rev"]))
            },
        },
        Tool {
            name: "project_delete",
            description: "Move a project (Speech or Listening) to the recycle bin with its takes and exports.",
            schema: project_only,
            call: |args| send(Method::DELETE, project_path(args, "")?, json!({})),
        },
        Tool {
            name: "project_synth",
            description: "Voice blocks of a Speech project: a job, follow it with studio_wait. Without ids, the blocks that are new or stale; ids voices those blocks; force voices them again even when ready (a new take each); from voices from that block to the end. While a voicing runs, a new call is queued after it.",
            schema: || object(json!({ "pid": pid(), "ids": { "type": "array", "items": { "type": "string" } }, "from": { "type": "string" }, "force": { "type": "boolean" } }), &["pid"]),
            call: |args| post(project_path(args, "/synth")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "project_enrich",
            description: "The director model suggests: with mode tags (the default) expression tags for blocks by their meaning, only tags the block's engine reads, and with mode punctuation the punctuation for reading aloud (commas, dashes and full stops where speech pauses, a run-on sentence cut in two), tags kept - both never changing a word; with mode rewrite the blocks worded anew as instruction says (shorter, more formal, another joke), each still one spoken line of its speaker. A job, follow it with studio_wait. Its result lists each changed block as id, before and after, and how many answers were turned down; nothing is applied - put the texts you accept with project_update. Without ids, every block.",
            schema: || object(json!({ "pid": pid(), "ids": { "type": "array", "items": { "type": "string" } }, "mode": { "type": "string", "enum": ["tags", "punctuation", "rewrite"] }, "instruction": { "type": "string" } }), &["pid"]),
            call: |args| post(project_path(args, "/enrich")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "project_extend",
            description: "The director model writes what comes next in a project's script, for the speakers it has, from the line after its last one (it reads the script's last lines; nothing written is repeated or changed): minutes of speech to add (5), direction - where the script goes, when there is a wish. A job, follow it with studio_wait. Its result is lines (speaker, text, direction); nothing is applied - add the ones you accept after the last block with project_update.",
            schema: || object(json!({ "pid": pid(), "minutes": { "type": "integer", "minimum": 1, "maximum": 20 }, "direction": { "type": "string" } }), &["pid"]),
            call: |args| post(project_path(args, "/extend")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "project_export",
            description: "Build the project's audio into one file (format wav, flac, mp3, ogg, m4a or m4b with chapters) with subtitles beside it (srt, vtt, ass and lrc) and optionally its sample_rate, bits and kbps, or with per_block one file per block. With format epub build one synchronized EPUB 3 book (or the selected chapter id from project_get, never a title or ordinal): a job, follow it with studio_wait, then project_export_file with result.file only after success. The EPUB result is exactly file, manifest, duration and sync (word, phrase or mixed); the book is rebuilt from the actual montage and text-highlighting precision is reported honestly. EPUB is not an audio codec and refuses per_block, per_chapter, stems, allow_unvoiced, part_minutes and manual sample_rate, bits or kbps. Audio exports name the files in the project's exports folder, among them player: an HTML page that plays the file beside it with the text, lighting the line and the word being read (a click on a line plays from it), and recipe: a JSON of how it was made (each block's take, engine, voice, seed and sampling, and the project's settings). It refuses while project_export_check lists problems; allow_duration lets only takes that do not fit their cue through, and allow_unvoiced exports the done part, leaving out and counting (result skipped) the blocks with no take.",
            schema: || {
                let mut schema = object(json!({
                    "pid": pid(),
                    "format": { "type": "string", "enum": ["wav", "flac", "mp3", "ogg", "m4a", "m4b", "epub"], "description": "audio codec, or epub for a synchronized EPUB 3 book (not an audio codec)" },
                    "per_block": { "type": "boolean", "description": "audio only; refused for epub" },
                    "chapter": { "type": "string", "description": "optional chapter id from project_get, never a title or an ordinal; for format epub it exports only that chapter" },
                    "part_minutes": { "type": "integer", "minimum": 1, "description": "audio only; refused for epub" },
                    "per_chapter": { "type": "boolean", "description": "audio only, one file per chapter levelled as one book; refused for epub" },
                    "stems": { "type": "boolean", "description": "audio only, also a ZIP (result stems) with a FLAC track per speaker; refused for epub" },
                    "allow_duration": { "type": "boolean", "description": "explicit permission for takes that do not fit their cue; also accepted for epub" },
                    "allow_unvoiced": { "type": "boolean", "description": "audio only; refused for epub" },
                    "sample_rate": { "type": "integer", "enum": [16000, 22050, 24000, 32000, 44100, 48000], "description": "audio only; Hz; mp3 takes 32000, 44100 or 48000; refused for epub" },
                    "bits": { "type": "integer", "enum": [16, 24, 32], "description": "audio only; wav 16, 24 or 32 (float), flac 16 or 24; refused for epub" },
                    "kbps": { "type": "integer", "minimum": 64, "maximum": 320, "description": "audio only; mp3, ogg, m4a and m4b; refused for epub" }
                }), &["pid", "format"]);
                schema["allOf"] = json!([{
                    "if": { "required": ["format"], "properties": { "format": { "const": "epub" } } },
                    "then": {
                        "properties": {
                            "per_block": { "const": false },
                            "per_chapter": { "const": false },
                            "stems": { "const": false },
                            "allow_unvoiced": { "const": false }
                        },
                        "not": { "anyOf": [
                            { "required": ["part_minutes"] },
                            { "required": ["sample_rate"] },
                            { "required": ["bits"] },
                            { "required": ["kbps"] }
                        ] }
                    }
                }]);
                schema
            },
            call: |args| post(project_path(args, "/export")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "project_export_check",
            description: "What keeps a project from being exported: each problem names its block and state (new, stale, failed, missing — the take file is gone, modified — the take file changed after it was voiced, duration — the take does not fit its cue even sped up). Empty means it can be exported.",
            schema: project_only,
            call: |args| get(project_path(args, "/export-check")?),
        },
        Tool {
            name: "block_fix",
            description: "Mend a block's failed active take where it went wrong: its words, sentence by sentence, are aligned with the words recognition heard (the take is checked first if it was not), a sentence with words missed, extra, wrong or stretched is voiced again alone and put in its place at the take's loudness, a tail after the last word is cut and a long gap shortened; a defect of the whole sound, another voice or a block of one sentence is voiced again whole. A job (studio_wait): its result is mode (patch, whole, none - the take passes), the new take, the active take (the new one only when it checks better), passed, the sentences voiced again and the cuts.",
            schema: || object(json!({ "pid": pid(), "bid": { "type": "string" } }), &["pid", "bid"]),
            call: |args| {
                let bid = args.get("bid").and_then(Value::as_str).ok_or("bid is required")?;
                post(project_path(args, &format!("/blocks/{bid}/fix"))?, json!({}))
            },
        },
        Tool {
            name: "block_ab",
            description: "A blind comparison of two local engines on a block: a job (studio_wait) that makes a take with each side's engine and voice (voice omitted: the block's own), keeping the block's active take. Its result is the take of each side. To pick one, project_update the block: its engine and voice set to that side's, active to its take, and the vote appended to the block's ab list ({sides: [{engine, voice, take}, ...], picked: the index of the side, or null for no difference heard}); the window plays the takes unnamed for the user to choose.",
            schema: || object(json!({ "pid": pid(), "bid": { "type": "string" }, "sides": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "object", "properties": { "engine": { "type": "string", "enum": crate::engines::all().iter().filter(|e| !crate::engines::is_cloud(e.id)).map(|e| e.id).collect::<Vec<_>>() }, "voice": { "type": "string" } }, "required": ["engine"] } } }), &["pid", "bid", "sides"]),
            call: |args| {
                let bid = args.get("bid").and_then(Value::as_str).ok_or("bid is required")?;
                post(project_path(args, &format!("/blocks/{bid}/ab"))?, body_without(args, &["pid", "bid"]))
            },
        },
        Tool {
            name: "project_quality",
            description: "How a Speech project's voicing sounds by the check of its active takes: total and ready blocks, checked (passed + failed), passed, failed, unchecked (ids of ready blocks whose words were not checked by recognition), light (green when at least `green` of the checked passed, amber from `amber`, red below, none when nothing is checked) and worst: the failed takes, the worst first, each with block, chapter, speaker, take, text (expected), heard, wer, issues, notes and voice similarity. project_check_takes checks the unchecked.",
            schema: project_only,
            call: |args| get(project_path(args, "/quality")?),
        },
        Tool {
            name: "project_check_takes",
            description: "Check the active takes of ready blocks by recognition now, whatever the project's check settings: ids, or every one whose words were not checked yet. A job (studio_wait): its result is how many were checked and the ids that failed; the takes keep the check, project_quality reports it.",
            schema: || object(json!({ "pid": pid(), "ids": { "type": "array", "items": { "type": "string" } } }), &["pid"]),
            call: |args| post(project_path(args, "/check")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "project_timeline",
            description: "The project on the export's time scale: each block that goes into the export with its speaker, start and end in seconds (by its take, or estimated from the text while it is not voiced) and the overlap with the previous block when a negative pause after that block makes this one interrupt it. A block's cut_previous true cuts the interrupted reply off; a pause after of 0 on the previous block joins them back to back.",
            schema: project_only,
            call: |args| get(project_path(args, "/timeline")?),
        },
        Tool {
            name: "project_exports",
            description: "The files built for a project (audio, subtitles, chapters, transcripts) with their size, and the folder they are in.",
            schema: project_only,
            call: |args| get(project_path(args, "/exports")?),
        },
        Tool {
            name: "project_exports_all",
            description: "Every audio file built for any Speech project, newest first: its project (pid and name), file, size, time and the recipe beside it (how it was made), if any. project_export_file, project_export_save_as and project_export_reveal take the pid and file.",
            schema: super::nothing,
            call: |_| get("/renders".into()),
        },
        Tool {
            name: "project_auto_cast",
            description: "Pick library voices for the characters that have no voice in the cast: never a voice of the other gender, then the nearest age and the project's language, a voice to one character only, the project's own voices left out. A character's gender and age come from the director's casting (two passes: first the characters with gender and age, then their lines) or from settings you put into the project's characters (project_update: characters {name: {gender: female|male, age: child|teen|adult|senior}}). Answers picks (speaker, voice or null when none fits); nothing changes until you put the voices into cast with project_update.",
            schema: project_only,
            call: |args| get(project_path(args, "/auto-cast")?),
        },
        Tool {
            name: "project_lint",
            description: "Check a project before voicing it: block by block, what would go wrong (level error: an empty block, an engine unavailable or without the project's language, no voice where the engine needs one, a voice missing or without the reference text Drama 3 needs, a broken dictionary rule) or not be read as written (level warn: markup that would not work - a pause or tempo tag that does not parse or a tempo out of range, ** or [[ ]] left open, a span tag without its pair, an engine tag not <|category:value|> - tags or stress marks the engine does not read, a direction it ignores, what normalisation left unread).",
            schema: project_only,
            call: |args| get(project_path(args, "/lint")?),
        },
        Tool {
            name: "project_cast_characters",
            description: "The director model splits one chapter of a Speech project into the narrator and the characters, word for word, and replaces the chapter's blocks with their lines: a job, follow it with studio_wait. Two passes: first the characters who speak, each under one name with gender and age (kept in the project's characters), then every line goes to one of them. Characters keep the names met before in the project; project_auto_cast then picks their voices.",
            schema: || object(json!({ "pid": pid(), "chapter": { "type": "string", "description": "chapter id from project_get" } }), &["pid", "chapter"]),
            call: |args| post(project_path(args, "/cast")?, json!({ "chapter": text(args, "chapter")? })),
        },
        Tool {
            name: "podcast_write",
            description: "The director model writes a podcast dialogue on a topic for 2-6 named speakers, each with a manner of speech, and opens it as a new Speech project: a job, follow it with studio_wait; its result has project_id.",
            schema: || object(json!({ "topic": { "type": "string" }, "speakers": { "type": "array", "items": { "type": "object", "properties": { "name": { "type": "string" }, "manner": { "type": "string" } }, "required": ["name"] } }, "minutes": { "type": "integer" }, "lang": { "type": "string" }, "name": { "type": "string" } }), &["topic", "speakers"]),
            call: |args| post("/projects/podcast".into(), args.clone()),
        },
        Tool {
            name: "engines_list",
            description: "The voicing engines with what each understands: languages, sampling parameters with their range and default, seed modes, expression tags (`tags` by category in `tag_format`; `sentence_tags` go at the start of a sentence, `glued_tags` are followed with no space by the sound's onomatopoeia, a `scope` category wraps a span as <tag>...</tag>), whether the block's direction reaches it (`direction`, with the engine's own voices only when `direction_presets_only`), voice cloning, its own voices with a description, and why one is not available here (Drama 3 needs a 6 GB card and, under 24 GB, 32 GB of RAM).",
            schema: super::nothing,
            call: |_| get("/engines".into()),
        },
        // ---------------------------------------------------------------- text preparation
        Tool {
            name: "text_prepare",
            description: "How a text will be read: the pronunciation dictionary, Russian normalisation (numbers, dates, time, money, phones, e-mail and sites, codes, Roman numerals in words with their cases) and stress marks with ё, each step traced, and the text the engine gets. With a project's pid its dictionary, engine and settings apply (normalize, normalize_off, auto_stress; a block's id adds its voice); lang overrides the project's language.",
            schema: || object(json!({ "text": { "type": "string" }, "pid": pid(), "block": { "type": "string" }, "lang": { "type": "string" } }), &["text"]),
            call: |args| post("/text/prepare".into(), args.clone()),
        },
        Tool {
            name: "text_spell_numerals",
            description: "Spell numbers, dates and degrees in ru, en, es, fr, pt or zh without saving. Supply the UI locale and each block's effective language and engine ID. Returns blocks in order, null for unsupported languages.",
            schema: || object(json!({
                "locale": { "type": "string" },
                "blocks": { "type": "array", "items": object(json!({
                    "text": { "type": "string" },
                    "lang": { "type": "string" },
                    "engine": { "type": "string" }
                }), &["text", "lang", "engine"]) }
            }), &["locale", "blocks"]),
            call: |args| post("/text/spell-numerals".into(), args.clone()),
        },
        Tool {
            name: "text_stress",
            description: "Stress marks and ё for a Russian text, with the homographs the model is unsure of and their variants.",
            schema: || object(json!({ "text": { "type": "string" }, "lang": { "type": "string" } }), &["text"]),
            call: |args| post("/text/stress".into(), args.clone()),
        },
        Tool {
            name: "text_direct_speech",
            description: "A text's direct speech apart from the author's words, as books print it: a paragraph opening with a dash (`— Привет, — сказал он. — Как дела?`) or a quotation after a colon, at the paragraph's start or before the author's words after a dash. Answers the parts in order (speech true for a line) and the speaker name lines get; put them into a project as blocks with project_update. A book takes it at creation with dialogue true (project_create_from_book).",
            schema: || object(json!({ "text": { "type": "string" } }), &["text"]),
            call: |args| post("/text/direct-speech".into(), args.clone()),
        },
        Tool {
            name: "dictionary_get",
            description: "The global pronunciation dictionary: entries (word, regex or phonemes), total, next, more and rev. While more is true, pass from=next and the first rev. An oversized entry returns empty entries and a chunk instead: follow offset as described below. Read all pages before dictionary_set replaces the whole list.",
            schema: || Dictionary::Global.get_schema(),
            call: |args| Dictionary::Global.get(args),
        },
        Tool {
            name: "dictionary_set",
            description: "Save the global pronunciation dictionary whole (every page of dictionary_get, as it gives them; each finds `find` and says `say`, kind word, regex or phonemes, with whole_word, case_sensitive, lang, voice, engine, enabled and review: approved when checked by ear, fix, or empty). A project's own entries are read and saved with project_dictionary_get and project_dictionary_set.",
            schema: || Dictionary::Global.set_schema(),
            call: |args| Dictionary::Global.set(args),
        },
        Tool {
            name: "dictionary_import",
            description: "Read a local Balabolka dictionary file (.dic, .rex or .bxd): parse only. Returns entries without saving or changing any dictionary.",
            schema: || object(json!({ "path": { "type": "string" } }), &["path"]),
            call: |args| {
                let path = local_file(args, "path")?;
                let name = super::file_name(&path);
                Ok(Call { method: Method::POST, path: "/dictionary/import".into(), payload: Payload::Form { fields: Vec::new(), files: vec![("file".to_string(), path, name)] } })
            },
        },
        // ---------------------------------------------------------------- Listening
        Tool {
            name: "listen_create_from_file",
            description: "A Listening project of an audio or video file on this computer (the file is copied in); the same file again finds the same project. Recognise it with listen_transcribe.",
            schema: || object(json!({ "path": { "type": "string" } }), &["path"]),
            call: |args| post("/listen/from-path".into(), json!({ "path": local_file(args, "path")? })),
        },
        Tool {
            name: "listen_get",
            description: "A Listening project: the recording, recognition settings, speakers (key -> name), lines with speaker, times, text, words with times and the cut marks, hidden hallucinations with their reason.",
            schema: listen_only,
            call: |args| get(listen_path(args, "")?),
        },
        Tool {
            name: "listen_update",
            description: "Save a Listening project as edited: send it whole as listen_get gave it, with renamed speakers, edited lines, hidden or returned lines, words marked cut, recognition settings (engine, lang, speakers 0 auto or 1-8, separate, filter) or corrections.",
            schema: || object(json!({ "pid": listen_pid(), "project": { "type": "object" } }), &["pid", "project"]),
            call: |args| send(Method::PUT, listen_path(args, "")?, args.get("project").cloned().ok_or("'project' is required")?),
        },
        Tool {
            name: "listen_transcribe",
            description: "Recognise the recording with the project's settings: a job, follow it with studio_wait. The previous transcript is replaced; speaker names stay by key.",
            schema: || object(json!({
                "pid":listen_pid(), "operation":{"enum":["vad_preview","transcribe_ranges"]},
                "mode":{"enum":["range_preview"]}, "start":{"type":"number"}, "end":{"type":"number"},
                "engine":{"type":"string"}, "lang":{"type":"string"},
                "route_id":{"type":"string"}, "rev":{"type":"integer"}, "recognition_generation":{"type":"integer"},
                "source_version":{"type":"string"}, "rate":{"type":"integer"}, "frames":{"type":"integer"},
                "segments":{"type":"array","items":{"type":"object","additionalProperties":false,
                    "required":["start_sample","end_sample"],"properties":{
                        "start_sample":{"type":"integer","minimum":0},"end_sample":{"type":"integer","minimum":1}}}}
            }), &["pid"]),
            call: |args| post(listen_path(args, "/transcribe")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "listen_cut",
            description: "Delete the words marked cut: a job that makes a new Listening project with the recording without them and its lines on shifted times (the original stays); the result has its pid.",
            schema: listen_only,
            call: |args| post(listen_path(args, "/cut")?, json!({})),
        },
        Tool {
            name: "listen_watch_start",
            description: "Recognise a folder of recordings in the background: every sound or video file in folder becomes a Listening recording, is recognised (engine and lang for new ones, the studio's and auto by default) and written as formats (srt, vtt, ass, txt, json; rules and digits as listen_export takes them) into out (the folder itself by default). keep goes on watching the folder for new files. What is done survives a restart: the work goes on where it stopped, and a file done before is not done again unless it changed. Answers listen_watch_status.",
            schema: || object(json!({ "profiles": {"type":"object"}, "folder": { "type": "string" }, "out": { "type": "string" }, "formats": { "type": "array", "items": { "type": "string", "enum": ["srt", "vtt", "ass", "txt", "json"] } }, "keep": { "type": "boolean" }, "engine": { "type": "string" }, "lang": { "type": "string" }, "rules": { "type": "string" }, "digits": { "type": "boolean" } }), &["folder", "formats"]),
            call: |args| post("/listen/watch".into(), body_without(args, &[])),
        },
        Tool {
            name: "listen_watch_status",
            description: "The folder of recordings recognised in the background: its settings, whether it runs, and each file with its recording (pid), state (queued, working, done, error), error and the files written.",
            schema: || object(json!({}), &[]),
            call: |_| get("/listen/watch".into()),
        },
        Tool {
            name: "listen_watch_stop",
            description: "Stop the folder's background recognition after the recording being recognised now; listen_watch_start goes on with the rest.",
            schema: || object(json!({}), &[]),
            call: |_| post("/listen/watch/stop".into(), json!({})),
        },
        Tool {
            name: "listen_stats",
            description: "Who speaks how much in a Listening recording, over the lines shown: per speaker its talk seconds and share of all talk (%), lines, words, pace (words a minute) and longest stretch without another speaker, the most talkative first.",
            schema: || object(json!({ "pid": listen_pid() }), &["pid"]),
            call: |args| get(listen_path(args, "/stats")?),
        },
        Tool {
            name: "listen_subtitle_rules",
            description: "The broadcasters' subtitle rules listen_export can lay subtitles out by (Generic, Netflix, Amazon, BBC, Arte, DCMP): each with its characters per line, lines per screen, fastest reading (characters a second) and shortest and longest showing.",
            schema: || object(json!({}), &[]),
            call: |_| get("/listen/subtitle-rules".into()),
        },
        Tool {
            name: "listen_export",
            description: "The transcript as a file in the project's exports and as text: srt, vtt (speakers as voice tags), ass, txt (speakers and times optional) or json with word timings. For srt, vtt and ass, rules names a broadcaster's subtitle rules (listen_subtitle_rules): the lines go onto screens by its line length, lines and longest showing, at the heard word times; without it the subtitles are the lines as recognised. too_fast counts the screens still faster to read than the rules allow. digits writes numbers said in words as digits (ru, en, es, fr, pt, de, it, nl, da; with the recording's language auto, Russian lines by their letters); digits_unknown counts the lines whose language is not known for it, left as they are. The transcript itself stays as heard.",
            schema: || object(json!({ "pid": listen_pid(), "format": { "type": "string", "enum": ["srt", "vtt", "ass", "txt", "json"] }, "speakers": { "type": "boolean" }, "times": { "type": "boolean" }, "rules": { "type": "string", "enum": dub_captions::PROFILES.iter().map(|p| p.name).collect::<Vec<_>>() }, "digits": { "type": "boolean" } }), &["pid", "format"]),
            call: |args| post(listen_path(args, "/export")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "listen_check",
            description: "The recognised text against the text the recording should say: word error rate, and each word same, missed, extra or replaced.",
            schema: || object(json!({ "pid": listen_pid(), "reference": { "type": "string" } }), &["pid", "reference"]),
            call: |args| post(listen_path(args, "/check")?, json!({ "reference": text(args, "reference")? })),
        },
        Tool {
            name: "listen_align",
            description: "Lay a known text over a recognised recording (forced alignment): the answer is the recording's lines with the reference text, each word at the time it was heard, a line per sentence with the speaker heard there. Nothing is saved: put the lines into the recording with listen_update to keep them.",
            schema: || object(json!({ "pid": listen_pid(), "reference": { "type": "string" } }), &["pid", "reference"]),
            call: |args| post(listen_path(args, "/aligned")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "listen_to_speech",
            description: "A Speech project of the transcript: the lines as blocks with the same speakers on the recording's times; speakers with a voice of that name in the library get it.",
            schema: listen_only,
            call: |args| post(listen_path(args, "/to-speech")?, json!({})),
        },
        Tool {
            name: "listen_speakers_match",
            description: "Who each speaker of a transcribed recording is like, by the voice print (WeSpeaker): the most alike named speaker (a profile kept with listen_speaker_remember) or library voice, its score and whether it is the same person by the studio's threshold. Rename the speaker with listen_update when it is.",
            schema: || object(json!({"pid":listen_pid(), "speaker":{"type":"string"}, "reference_voice":{"type":"string"},
                "route_id":{"type":"string"}, "rev":{"type":"integer"}, "recognition_generation":{"type":"integer"}}), &["pid"]),
            call: |args| post(listen_path(args, "/speakers/match")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "listen_speaker_remember",
            description: "Keep a recording's speaker voice print under the name the speaker has there (speaker: its key), so later recordings recognise the person; a name kept before learns from this recording too.",
            schema: || object(json!({ "pid": listen_pid(), "speaker": { "type": "string" } }), &["pid", "speaker"]),
            call: |args| post(listen_path(args, "/speakers/remember")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "speaker_profiles_list",
            description: "The named speakers the studio recognises by voice, with how many recordings each was learnt from.",
            schema: super::nothing,
            call: |_| get("/speaker-profiles".into()),
        },
        Tool {
            name: "speaker_profile_delete",
            description: "Forget a named speaker's voice print.",
            schema: || object(json!({ "name": { "type": "string" } }), &["name"]),
            call: |args| send(Method::DELETE, format!("/speaker-profiles/{}", segment(&text(args, "name")?)), Value::Null),
        },
        Tool {
            name: "listen_voices",
            description: "Voices of the recording's speakers (or of one speaker key): the best clean piece of each speaker's speech goes into the voice library with its text and word times.",
            schema: || object(json!({ "pid": listen_pid(), "speaker": { "type": "string" } }), &["pid"]),
            call: |args| post(listen_path(args, "/voices")?, body_without(args, &["pid"])),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{route_answer, track, Answer, REV_HEADER};
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{header, Request, StatusCode};
    use axum::response::IntoResponse;
    use axum::{Extension, Json, Router};
    use crate::app::revisions::{revision_at, save_with_revision, Workspace};
    use tower::ServiceExt;

    fn tool(name: &str) -> &'static Tool {
        super::super::tools().iter().find(|tool| tool.name == name).unwrap()
    }

    async fn invoke(api: &Router, name: &str, args: &Value) -> Result<Value, String> {
        let call = (tool(name).call)(args)?;
        let mut journaled = false;
        let result = route_answer(api.clone(), call, name, args, |answer| {
            assert!(answer.is_some());
            journaled = true;
        }).await;
        assert_eq!(journaled, result.is_ok(), "{name}");
        let Answer::Json(value) = result? else { panic!("{name} must return JSON") };
        Ok(value)
    }

    #[test]
    fn projects_and_history_list_accept_only_explicit_known_scopes() {
        for (name, path) in [("projects_list", "/projects"), ("history_list", "/history")] {
            let list = tool(name);
            let schema = (list.schema)();
            assert_eq!(schema["required"], json!([]));
            let scope = &schema["properties"]["scope"];
            assert_eq!(scope["type"], "string");
            assert_eq!(scope["enum"], json!(["library", "live", "all"]));
            for (args, suffix) in [
                (json!({}), ""),
                (json!({"scope":"library"}), "?scope=library"),
                (json!({"scope":"live"}), "?scope=live"),
                (json!({"scope":"all"}), "?scope=all"),
            ] {
                let call = (list.call)(&args).unwrap();
                assert_eq!(call.method, Method::GET);
                assert_eq!(call.path, format!("{path}{suffix}"));
                assert!(matches!(call.payload, Payload::None));
            }
            for invalid in [
                json!(null), json!(false), json!(1), json!({}), json!(["live","all"]),
                json!(""), json!(" live "), json!("LIVE"), json!("unknown"), json!("live&scope=all"),
            ] {
                let Err(error) = (list.call)(&json!({"scope":invalid})) else { panic!("{name}: {invalid}") };
                assert!(error.contains("bad_scope"));
            }
        }
    }

    #[tokio::test]
    async fn numeral_preview_preserves_authored_block_strings_like_http() {
        let root = tempfile::tempdir().unwrap();
        let api = crate::app::text_api::router().with_state(crate::AppState::new(root.path()));
        let args = json!({"locale":"en-US", "blocks":[
            {"text":"Say {name} \"hello\"", "lang":"en", "engine":"other"},
            {"text":"Say {name} \"hello\" 2", "lang":"en", "engine":"other"},
            {"text":"2", "lang":"de", "engine":"other"}
        ]});
        let request = Request::post("/text/spell-numerals")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(args.to_string())).unwrap();
        let reply = api.clone().oneshot(request).await.unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(reply.into_body(), 4096).await.unwrap();
        let http: Value = serde_json::from_slice(&bytes).unwrap();
        let preview: crate::app::text_api::NumeralResponse = serde_json::from_value(http.clone()).unwrap();
        assert_eq!(preview.blocks.len(), args["blocks"].as_array().unwrap().len());
        assert_eq!(serde_json::to_value(preview).unwrap(), http);
        assert_eq!(http, json!({"blocks":["Say {name} \"hello\"", "Say {name} \"hello\" two", null]}));
        assert_eq!(invoke(&api, "text_spell_numerals", &args).await.unwrap(), http);
    }

    #[test]
    fn numeral_preview_rejects_metadata_and_nested_payloads() {
        for value in [
            json!({"blocks":["text"], "metadata":{"path":"private"}}),
            json!({"blocks":[{"text":"nested"}]}),
            json!({"blocks":[["nested"]]}),
            json!({"error":"not a preview"}),
        ] {
            assert!(serde_json::from_value::<crate::app::text_api::NumeralResponse>(value).is_err());
        }
    }

    #[test]
    fn project_update_accepts_only_one_consistent_safe_base() {
        let update = tool("project_update");
        let schema = (update.schema)();
        assert_eq!(schema["required"], json!(["pid", "project"]));
        let base = &schema["properties"]["base_rev"];
        assert_eq!(base["type"], "integer");
        assert_eq!(base["minimum"], 0);
        assert_eq!(base["maximum"], MAX_SAFE_INTEGER);
        let embedded = &schema["properties"]["project"]["properties"]["_studio_rev"];
        for field in ["type", "minimum", "maximum"] {
            assert_eq!(embedded[field], base[field]);
        }
        for (args, expected) in [
            (json!({"pid":"p", "project":{}}), "/projects/p"),
            (json!({"pid":"p", "project":{"_studio_rev":0}}), "/projects/p?rev=0"),
            (json!({"pid":"p", "project":{}, "base_rev":MAX_SAFE_INTEGER}), "/projects/p?rev=9007199254740991"),
            (json!({"pid":"p", "project":{"_studio_rev":5}, "base_rev":5}), "/projects/p?rev=5"),
        ] {
            let call = (update.call)(&args).unwrap();
            assert_eq!(call.method, Method::PUT);
            assert_eq!(call.path, expected);
            let Payload::Json(body) = call.payload else { panic!("expected JSON") };
            assert_eq!(body, json!({}));
        }
        for args in [
            json!({"pid":"p", "project":null}),
            json!({"pid":"p", "project":[]}),
            json!({"pid":"p", "project":{}, "rev":0}),
            json!({"pid":"p", "project":{"_studio_rev":0}, "base_rev":1}),
        ] {
            assert!((update.call)(&args).is_err(), "{args}");
        }
        for bad in [json!(null), json!("0"), json!(false), json!(-1), json!(0.5), json!([]), json!({}), json!(MAX_SAFE_INTEGER + 1)] {
            assert!((update.call)(&json!({"pid":"p", "project":{"_studio_rev":bad}, "base_rev":0})).is_err());
            assert!((update.call)(&json!({"pid":"p", "project":{"_studio_rev":0}, "base_rev":bad})).is_err());
        }
    }

    #[tokio::test]
    async fn dictionary_replacements_return_their_own_revision_and_keep_server_chunks() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let workspace = state.workspace.clone();
        crate::speech::save(&workspace, "mcpdict", &crate::speech::from_text("Book", "Hello", "Reader")).unwrap();
        let api = crate::app::text_api::router()
            .with_state(state)
            .layer(axum::middleware::from_fn(track))
            .layer(Extension(Workspace(workspace)));
        let entries = json!([{"id":"rule", "find":"cat", "say":"kitten", "note":"x".repeat(70_000)}]);
        for (read, write, args, conflict) in [
            ("dictionary_get", "dictionary_set", json!({}), "dictionary_changed"),
            ("project_dictionary_get", "project_dictionary_set", json!({"pid":"mcpdict"}), "project_changed"),
        ] {
            let first = invoke(&api, read, &args).await.unwrap();
            let mut replace = args.clone();
            replace["entries"] = entries.clone();
            replace["rev"] = first["rev"].clone();
            let saved = invoke(&api, write, &replace).await.unwrap();
            assert_eq!(saved["entries"][0]["note"], entries[0]["note"]);
            assert_ne!(saved["rev"], first["rev"]);
            if read == "dictionary_get" {
                let token = saved["rev"].as_str().unwrap();
                assert_eq!(token.len(), 64);
                assert!(token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
            } else {
                assert_eq!(saved["rev"], first["rev"].as_u64().unwrap() + 1);
            }
            replace["entries"] = json!([]);
            let error = invoke(&api, write, &replace).await.unwrap_err();
            assert_eq!(serde_json::from_str::<Value>(&error).unwrap()["error"], conflict);
            let mut page = args;
            page["rev"] = saved["rev"].clone();
            page["offset"] = json!(100);
            let chunk = invoke(&api, read, &page).await.unwrap();
            assert_eq!(chunk["rev"], saved["rev"]);
            assert_eq!(chunk["entries"], json!([]));
            assert_eq!(chunk["total"], 1);
            assert_eq!(chunk["next"], 0);
            assert_eq!(chunk["more"], true);
            assert_eq!(chunk["chunk"]["offset"], 100);
            let raw = super::super::respond_with(api.clone(), (tool(read).call)(&page).unwrap()).await.unwrap();
            let reply = super::super::reply_of(raw).await.unwrap();
            assert_eq!(chunk, serde_json::from_slice::<Value>(&reply.bytes).unwrap());
        }
    }

    #[tokio::test]
    async fn malformed_snapshots_and_unconfirmed_writes_are_not_successes() {
        let digest = "ab".repeat(32);
        for (read, write, args, header, valid, invalid) in [
            ("project_get", "project_update", json!({"pid":"p", "project":{}}), REV_HEADER, "0", "9007199254740992"),
            ("project_dictionary_get", "project_dictionary_set", json!({"pid":"p", "entries":[],"rev":0}), REV_HEADER, "0", "-1"),
            ("dictionary_get", "dictionary_set", json!({"entries":[],"rev":digest}), DICTIONARY_REV_HEADER, digest.as_str(), "ABC"),
        ] {
            for (headers, body) in [
                (vec![], r#"{"entries":[]}"#),
                (vec![invalid], r#"{"entries":[]}"#),
                (vec![valid, valid], r#"{"entries":[]}"#),
                (vec![valid], "null"),
                (vec![valid], "{"),
                (vec![valid], r#"{"entries":[],"rev":1,"_studio_rev":1}"#),
            ] {
                let headers: Vec<_> = headers.into_iter().map(str::to_owned).collect();
                let api = Router::new().fallback(move || async move {
                    let mut response = Response::builder().header(header::CONTENT_TYPE, "application/json");
                    for value in headers {
                        response = response.header(header, value);
                    }
                    response.body(Body::from(body)).unwrap()
                });
                assert!(invoke(&api, read, &args).await.is_err());
                let error = invoke(&api, write, &args).await.unwrap_err();
                assert!(error.contains("may have succeeded") && error.contains(read), "{error}");
            }
        }
    }

    #[tokio::test]
    async fn dictionary_snapshots_require_typed_page_revisions_and_entry_objects() {
        let digest = "ab".repeat(32);
        for (read, write, header, token, wrong_type) in [
            ("dictionary_get", "dictionary_set", DICTIONARY_REV_HEADER, digest.as_str(), json!(0)),
            ("project_dictionary_get", "project_dictionary_set", REV_HEADER, "0", json!("0")),
        ] {
            let args = json!({"pid":"p", "entries":[], "rev":if read == "dictionary_get" { json!(digest) } else { json!(0) }});
            for page in [
                json!({"entries":[], "total":0, "next":0, "more":false}),
                json!({"entries":[], "total":0, "next":0, "more":false, "rev":wrong_type}),
            ] {
                let token = token.to_owned();
                let api = Router::new().fallback(move || async move { ([(header, token)], Json(page)) });
                assert!(invoke(&api, read, &args).await.unwrap_err().contains("rev"));
            }
            let token = token.to_owned();
            let api = Router::new().fallback(move || async move {
                ([(header, token)], Json(json!({"entries":[null]})))
            });
            let error = invoke(&api, write, &args).await.unwrap_err();
            assert!(error.contains("may have succeeded") && error.contains(read), "{error}");
        }
    }

    #[tokio::test]
    async fn snapshot_puts_send_one_base_and_never_retry_or_refresh_on_error() {
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

        let digest = "ab".repeat(32);
        for (read, write, args, base) in [
            ("project_get", "project_update", json!({"pid":"p", "project":{"name":"edit"}, "base_rev":0}), "0"),
            ("project_dictionary_get", "project_dictionary_set", json!({"pid":"p", "entries":[], "rev":0}), "0"),
            ("dictionary_get", "dictionary_set", json!({"entries":[], "rev":digest}), digest.as_str()),
        ] {
            let conflict = if write == "dictionary_set" { "dictionary_changed" } else { "project_changed" };
            for status in [StatusCode::CONFLICT, StatusCode::OK] {
                let requests = Arc::new(AtomicUsize::new(0));
                let count = requests.clone();
                let expected = format!("rev={base}");
                let api = Router::new().fallback(move |request: Request<Body>| async move {
                    count.fetch_add(1, Ordering::Relaxed);
                    assert_eq!(request.method(), Method::PUT);
                    assert_eq!(request.uri().query(), Some(expected.as_str()));
                    assert!(!request.headers().contains_key(REV_HEADER));
                    assert!(!request.headers().contains_key(DICTIONARY_REV_HEADER));
                    if status == StatusCode::CONFLICT {
                        (status, Json(json!({"error":conflict}))).into_response()
                    } else {
                        axum::response::Html("not a snapshot").into_response()
                    }
                });
                let error = invoke(&api, write, &args).await.unwrap_err();
                assert_eq!(requests.load(Ordering::Relaxed), 1);
                if status == StatusCode::CONFLICT {
                    assert_eq!(serde_json::from_str::<Value>(&error).unwrap(), json!({"error":conflict}));
                } else {
                    assert!(error.contains("may have succeeded") && error.contains(read), "{error}");
                }
            }
        }
    }

    #[tokio::test]
    async fn project_snapshots_are_exact_across_agents_and_window_edits() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("mcpsnapshot");
        let file = dir.join("project.json");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(&file, br#"{"name":"original","settings":{"or_key":"synthetic"}}"#).unwrap();
        let api = Router::new()
            .route("/projects/{pid}", axum::routing::get(|State(dir): State<PathBuf>| async move {
                Json(serde_json::from_slice::<Value>(&std::fs::read(dir.join("project.json")).unwrap()).unwrap())
            }).put(|State(dir): State<PathBuf>, Json(body): Json<Value>| async move {
                assert!(body.get("_studio_rev").is_none());
                let saved = save_with_revision(&dir, || {
                    std::fs::write(dir.join("project.json"), body.to_string()).map_err(|error| error.to_string())
                });
                match saved {
                    Ok(()) => Json(body).into_response(),
                    Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
                }
            }))
            .with_state(dir.clone())
            .layer(axum::middleware::from_fn(track))
            .layer(Extension(Workspace(root.path().to_owned())));
        let args = json!({"pid":"mcpsnapshot"});
        let mut a = invoke(&api, "project_get", &args).await.unwrap();
        let b = invoke(&api, "project_get", &args).await.unwrap();
        assert_eq!(a, json!({"name":"original", "settings":{"or_key_set":true}, "_studio_rev":0}));
        assert_eq!(b, a);
        a["name"] = json!("A");
        let saved = invoke(&api, "project_update", &json!({"pid":"mcpsnapshot", "project":a})).await.unwrap();
        assert_eq!(saved["_studio_rev"], 1);
        assert_eq!(invoke(&api, "project_get", &args).await.unwrap(), saved);
        let before = std::fs::read(&file).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&before).unwrap(), json!({"name":"A", "settings":{"or_key_set":true}}));
        let error = invoke(&api, "project_update", &json!({"pid":"mcpsnapshot", "project":b})).await.unwrap_err();
        assert_eq!(serde_json::from_str::<Value>(&error).unwrap()["error"], "project_changed");
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(revision_at(&dir).unwrap(), 1);
        let fresh = invoke(&api, "project_get", &args).await.unwrap();
        assert_eq!(fresh, saved);
        let edit = json!({"pid":"mcpsnapshot", "project":fresh, "base_rev":1});
        let updated = invoke(&api, "project_update", &edit).await.unwrap();
        assert_eq!(updated["_studio_rev"], 2);

        let window = Request::put("/projects/mcpsnapshot")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-speech-window", "editor")
            .header(REV_HEADER, "2")
            .body(Body::from(r#"{"name":"window"}"#)).unwrap();
        let response = api.clone().oneshot(window).await.unwrap();
        assert_eq!(response.headers()[REV_HEADER], "3");
        let stale = json!({"pid":"mcpsnapshot", "project":updated});
        assert!(invoke(&api, "project_update", &stale).await.unwrap_err().contains("project_changed"));
        assert_eq!(invoke(&api, "project_get", &args).await.unwrap(), json!({"name":"window", "_studio_rev":3}));
        let legacy = json!({"pid":"mcpsnapshot", "project":{"name":"legacy"}});
        assert_eq!(invoke(&api, "project_update", &legacy).await.unwrap(), json!({"name":"legacy", "_studio_rev":4}));
        let mut explicit = json!({"pid":"mcpsnapshot", "project":{"name":"explicit"}, "base_rev":3});
        assert!(invoke(&api, "project_update", &explicit).await.unwrap_err().contains("project_changed"));
        assert_eq!(revision_at(&dir).unwrap(), 4);
        explicit["base_rev"] = json!(4);
        assert_eq!(invoke(&api, "project_update", &explicit).await.unwrap(), json!({"name":"explicit", "_studio_rev":5}));
        assert_eq!(serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap(), explicit["project"]);
    }

    #[test]
    fn dictionary_schemas_describe_pages_and_whole_replacements() {
        for (prefix, get_required, set_required) in [
            ("", json!([]), json!(["entries","rev"])),
            ("project_", json!(["pid"]), json!(["pid", "entries","rev"])),
        ] {
            let get = (tool(&format!("{prefix}dictionary_get")).schema)();
            let set = (tool(&format!("{prefix}dictionary_set")).schema)();
            assert_eq!(get["required"], get_required);
            assert_eq!(set["required"], set_required);
            assert_eq!(get["properties"]["from"]["default"], 0);
            for (name, minimum) in [("from", 0), ("limit", 1), ("offset", 0)] {
                let field = &get["properties"][name];
                assert_eq!(field["type"], "integer");
                assert_eq!(field["minimum"], minimum);
                assert_eq!(field["maximum"], 9_007_199_254_740_991u64);
                assert!(!field["description"].as_str().unwrap().is_empty());
                assert!(set["properties"].get(name).is_none());
            }
            assert_eq!(set["properties"]["entries"]["type"], "array");
            assert_eq!(set["properties"]["entries"]["items"]["type"], "object");
            let rev = &get["properties"]["rev"];
            let mut expected = rev.clone();
            if prefix.is_empty() { expected["pattern"] = json!("^[0-9a-f]{64}$"); }
            assert_eq!(set["properties"]["rev"], expected);
            if prefix.is_empty() {
                assert_eq!(rev["type"], "string");
                assert_eq!(rev["minLength"], 1);
            } else {
                assert_eq!(rev["type"], "integer");
                assert_eq!(rev["minimum"], 0);
                assert_eq!(rev["maximum"], 9_007_199_254_740_991u64);
            }
        }
    }

    #[test]
    fn dictionary_get_requests_the_first_page_and_follows_entry_and_byte_cursors() {
        let get = tool("dictionary_get").call;
        let rev = "ab".repeat(32);
        for (args, expected) in [
            (json!({}), "/dictionary?from=0".to_string()),
            (json!({"from": 0, "limit": 1, "offset": 0}), "/dictionary?from=0&limit=1&offset=0".into()),
            (json!({"from": 3, "rev": rev}), format!("/dictionary?from=3&rev={rev}")),
            (json!({"from": 3, "limit": 2, "offset": 28000, "rev": rev}),
                format!("/dictionary?from=3&limit=2&offset=28000&rev={rev}")),
            (json!({"from": 4, "rev": rev}), format!("/dictionary?from=4&rev={rev}")),
            (json!({"rev": " x1&limit=2?#% "}), "/dictionary?from=0&rev=%20x1%26limit%3D2%3F%23%25%20".into()),
        ] {
            let call = get(&args).unwrap();
            assert_eq!(call.method, Method::GET);
            assert_eq!(call.path, expected);
            assert!(matches!(call.payload, Payload::None));
        }
    }

    #[test]
    fn dictionary_pages_reject_invalid_numbers_and_unpinned_offsets() {
        for (name, mut args) in [
            ("dictionary_get", json!({})),
            ("project_dictionary_get", json!({"pid": "p"})),
        ] {
            let get = tool(name).call;
            assert!(get(&json!([])).is_err());
            args["offset"] = json!(1);
            assert!(get(&args).is_err());
            args["rev"] = if name == "dictionary_get" { json!("x1") } else { json!(0) };
            for key in ["from", "limit", "offset"] {
                for invalid in [json!(null), json!(-1), json!(1.5), json!("1"), json!(false),
                    json!([]), json!({}), json!(9_007_199_254_740_992u64)] {
                    args[key] = invalid;
                    assert!(get(&args).is_err(), "{name}: {args}");
                }
                args[key] = json!(9_007_199_254_740_991u64);
                assert!(get(&args).unwrap().path.contains(&format!("{key}=9007199254740991")));
            }
            args["limit"] = json!(0);
            assert!(get(&args).is_err());
        }
    }

    #[test]
    fn dictionary_replacements_require_explicit_arrays_and_reject_base_rev() {
        for (name, mut args, path) in [
            ("dictionary_set", json!({}), "/dictionary"),
            ("project_dictionary_set", json!({"pid": "p"}), "/projects/p/dictionary"),
        ] {
            let set = tool(name).call;
            assert!(set(&args).is_err());
            for invalid in [json!(null), json!({}), json!("[]"), json!(0), json!(false)] {
                args["entries"] = invalid;
                assert!(set(&args).is_err(), "{name}: {args}");
            }
            args["entries"] = json!([]);
            assert!(set(&args).is_err());
            args["rev"] = if name == "dictionary_set" { json!("a".repeat(64)) } else { json!(0) };
            let call = set(&args).unwrap();
            assert_eq!(call.method, Method::PUT);
            assert_eq!(call.path, format!("{path}?rev={}", if name == "dictionary_set" { "a".repeat(64) } else { "0".into() }));
            let Payload::Json(body) = call.payload else { panic!("expected JSON") };
            assert_eq!(body, json!({"entries": []}));
            args["base_rev"] = json!(0);
            assert!(set(&args).is_err());
        }
    }

    #[test]
    fn dictionary_replacements_preserve_complete_rules_without_paging_the_body() {
        for (name, mut args, path) in [
            ("dictionary_set", json!({"rev": "a".repeat(64)}), "/dictionary?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            ("project_dictionary_set", json!({"pid": "a/b", "rev": 0}), "/projects/a%2Fb/dictionary?rev=0"),
        ] {
            for phrase in ["ёж".to_string(), "ёж".repeat(20_000)] {
                let entries = json!([{
                    "find": "Ёж", "say": phrase, "kind": "word", "whole_word": true,
                    "case_sensitive": false, "lang": "ru", "voice": "Анна", "engine": "higgs",
                    "enabled": false, "review": "approved"
                }, {"find": "猫", "say": "кот"}]);
                args["entries"] = entries.clone();
                let call = (tool(name).call)(&args).unwrap();
                assert_eq!(call.method, Method::PUT);
                assert_eq!(call.path, path);
                let Payload::Json(body) = call.payload else { panic!("expected JSON") };
                assert_eq!(body, json!({"entries": entries}));
            }
        }
    }

    #[test]
    fn dictionary_get_and_set_never_drop_an_invalid_revision() {
        for rev in [json!(null), json!(""), json!("  "), json!(0), json!(true), json!([]), json!({})] {
            assert!((tool("dictionary_get").call)(&json!({"rev": rev})).is_err());
            assert!((tool("dictionary_set").call)(&json!({"rev": rev, "entries": []})).is_err());
        }
    }

    #[test]
    fn dictionary_import_is_parse_only() {
        let import = tool("dictionary_import");
        assert!(import.description.contains("parse only"));
        assert_eq!((import.schema)()["required"], json!(["path"]));
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("sample.dic");
        std::fs::write(&path, b"").unwrap();
        let call = (import.call)(&json!({"path": path})).unwrap();
        assert_eq!(call.method, Method::POST);
        assert_eq!(call.path, "/dictionary/import");
        let Payload::Form { fields, files } = call.payload else { panic!("expected file upload") };
        assert!(fields.is_empty());
        assert_eq!(files, vec![("file".to_string(), path, "sample.dic".to_string())]);
    }
}
