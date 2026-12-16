//! Tools of Speech and Listening: each is a route of the studio's API, as the window calls it.

use std::path::PathBuf;

use axum::http::Method;
use serde_json::{json, Value};

use super::{body_without, dictionary_page_path, get, object, pid, post, project_only, project_path, segment, send, text, with_rev, Call, Payload, Tool};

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

fn director_block(args: &Value, operation: &str) -> Result<String, String> {
    let bid = segment(&text(args, "bid")?);
    project_path(args, &format!("/blocks/{bid}/director-review/{operation}"))
}

fn director_item(args: &Value, collection: &str, key: &str, tail: &str) -> Result<String, String> {
    let id = segment(&text(args, key)?);
    project_path(args, &format!("/director-review/{collection}/{id}{tail}"))
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        // ---------------------------------------------------------------- Speech projects
        Tool {
            name: "project_director_analyze",
            description: "Analyze the voice montage. Returns a job ID for studio_wait. Reads saved takes and ASR timings, computes tempo and adjacent joins and flags tempo jumps between sufficiently long takes in the same speaker and language. Supply joins as [{left,right}] to render up to 16 previews and set jev:true to evaluate eligible joins with Qwen-Audio-Jev Tiny. The Jev answer is a listening hint. Example: {pid:'project',joins:[{left:'b1',right:'b2'}],jev:true}.",
            schema: || object(json!({"pid":pid(),"chapter":{"type":"string"},"ids":{"type":"array","items":{"type":"string"}},"tempo_threshold":{"type":"number","minimum":0,"maximum":100},"joins":{"type":"array","maxItems":16,"items":{"type":"object","properties":{"left":{"type":"string"},"right":{"type":"string"}},"required":["left","right"]}},"jev":{"type":"boolean"}}), &["pid"]),
            call: |args| post(project_path(args, "/director-review/analyze")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "project_director_report",
            description: "Read the last director review. It includes tempo, join timings, preview audio URLs and Jev answers when requested. A stale report must be analyzed again. Example: {pid:'project'}.",
            schema: project_only,
            call: |args| get(project_path(args, "/director-review")?),
        },
        Tool {
            name: "block_director_candidate",
            description: "Save a candidate beside the approved or current take without activating it. Optionally run QC, choose a library voice for a reference in the target language, or set the opening speaking rate from 0.7 to 1.3. For Drama 3 use match_previous:{block, take} instead of voice/rate to match the preceding active take and run QC. Compare with neighbors before accepting. Follow with studio_wait. Example: {pid:'project',bid:'block',voice:'Russian narrator',rate:0.9,check:true}.",
            schema: || object(json!({"pid":pid(),"bid":{"type":"string"},"check":{"type":"boolean"},"voice":{"type":"string"},"rate":{"type":"number","minimum":0.7,"maximum":1.3},"match_previous":object(json!({"block":{"type":"string"},"take":{"type":"integer","minimum":1}}), &["block","take"])}), &["pid","bid"]),
            call: |args| post(director_block(args, "candidate")?, body_without(args, &["pid","bid"])),
        },
        Tool {
            name: "block_director_pronunciation",
            description: "Assess the first 24 seconds of the chosen saved take (default active) with local Jev for clarity and perceived accent in the project's language. Returns both distributions and saved recognition QC. Use the output as a listening hint and verify by ear. Follow with studio_wait. Example: {pid:'project',bid:'block',take:2}.",
            schema: || object(json!({"pid":pid(),"bid":{"type":"string"},"take":{"type":"integer","minimum":1}}), &["pid","bid"]),
            call: |args| post(director_block(args, "pronunciation")?, body_without(args, &["pid","bid"])),
        },
        Tool {
            name: "block_director_compare",
            description: "Prepare blind manual A/B for a saved candidate and the approved take, or the take in baseline_chapter. Follow with studio_wait. Playback URLs use the Studio's loopback origin. Reveal the takes only after listening. If can_accept is false the comparison is for listening only. Example: {pid:'project',bid:'block',candidate_take:2,mode:'neighbors'}.",
            schema: || object(json!({"pid":pid(),"bid":{"type":"string"},"candidate_take":{"type":"integer","minimum":1},"mode":{"type":"string","enum":["line","neighbors"]},"baseline_chapter":{"type":"string"}}), &["pid","bid","candidate_take"]),
            call: |args| post(director_block(args, "compare")?, body_without(args, &["pid","bid"])),
        },
        Tool {
            name: "block_director_accept",
            description: "Accept after the user's listening decision or a clear Jev winner in an explicitly delegated run of the jev-clone-selection guide. Send candidate_take, mode, fingerprint and comparison. Set approved_take to the comparison's approved_take, or reference_take when comparing against the current unapproved recording. Updates active, approved and pinned together. On conflict prepare A/B again. Keeping the reference or declaring a tie needs no call.",
            schema: || object(json!({"pid":pid(),"bid":{"type":"string"},"candidate_take":{"type":"integer","minimum":1},"approved_take":{"type":"integer","minimum":1},"fingerprint":{"type":"string"},"comparison":{"type":"string"},"mode":{"type":"string","enum":["line","neighbors"]}}), &["pid","bid","candidate_take","approved_take","fingerprint","comparison"]),
            call: |args| post(director_block(args, "accept")?, body_without(args, &["pid","bid"])),
        },
        Tool {
            name: "project_director_tempo_mark_set",
            description: "Save a tempo mark spanning ordered blocks in one chapter. The range can precede synthesis. Optional min_wpm and max_wpm override the median; reference_block and reference_take choose an approved take. Set join_left and join_right explicitly to mark an intentional pause. Example: {pid:'project',id:'slow-ending',chapter:'chapter',start_block:'b1',end_block:'b3',kind:'slow_down',max_wpm:120}.",
            schema: || object(json!({"pid":pid(),"id":{"type":"string"},"chapter":{"type":"string"},"start_block":{"type":"string"},"end_block":{"type":"string"},"kind":{"type":"string","enum":["slow_down","build","pause_before_climax","note"]},"comment":{"type":"string"},"min_wpm":{"type":"number","minimum":0},"max_wpm":{"type":"number","minimum":0},"reference_block":{"type":"string"},"reference_take":{"type":"integer","minimum":1},"join_left":{"type":"string"},"join_right":{"type":"string"}}), &["pid","id","chapter","start_block","end_block","kind"]),
            call: |args| send(Method::PUT, director_item(args, "tempo-marks", "id", "")?, body_without(args, &["pid"])),
        },
        Tool {
            name: "project_director_tempo_mark_delete",
            description: "Remove one tempo mark by ID. Read IDs with project_director_report. Example: {pid:'project',id:'slow-ending'}.",
            schema: || object(json!({"pid":pid(),"id":{"type":"string"}}), &["pid","id"]),
            call: |args| send(Method::DELETE, director_item(args, "tempo-marks", "id", "")?, json!({})),
        },
        Tool {
            name: "project_director_issue_set",
            description: "Record the listener's decision and remark on an individual signal in the relisten queue. Copy the issue fingerprint from project_director_report. On 409 refresh the analysis. This changes only queue state. Example: {pid:'project',id:'issue',status:'accepted',remark:'Deliberate pause',expected_fingerprint:'from-report'}.",
            schema: || object(json!({"pid":pid(),"id":{"type":"string"},"status":{"type":"string","enum":["open","fix","accepted"]},"remark":{"type":"string"},"expected_fingerprint":{"type":"string"}}), &["pid","id","status","expected_fingerprint"]),
            call: |args| send(Method::PUT, director_item(args, "issues", "id", "")?, body_without(args, &["pid","id"])),
        },
        Tool {
            name: "project_director_baseline_get",
            description: "Get a chapter's current revision and compare with its saved baseline. Shows changed blocks, unavailable reference audio, and compact uniform shifts. Example: {pid:'project',chapter:'chapter'}.",
            schema: || object(json!({"pid":pid(),"chapter":{"type":"string"}}), &["pid","chapter"]),
            call: |args| get(director_item(args, "chapters", "chapter", "/baseline")?),
        },
        Tool {
            name: "project_director_baseline_set",
            description: "Save one named control version of a chapter. Use revision from project_director_baseline_get as expected_revision; explicitly set replace:true to overwrite an existing baseline and allow_missing:true to include unvoiced or missing lines. Changes no active takes. Example: {pid:'project',chapter:'chapter',name:'First edit',expected_revision:5,allow_missing:true}.",
            schema: || object(json!({"pid":pid(),"chapter":{"type":"string"},"name":{"type":"string"},"expected_revision":{"type":"integer","minimum":0},"replace":{"type":"boolean"},"allow_missing":{"type":"boolean"}}), &["pid","chapter","name","expected_revision"]),
            call: |args| send(Method::PUT, director_item(args, "chapters", "chapter", "/baseline")?, body_without(args, &["pid","chapter"])),
        },
        Tool {
            name: "projects_list",
            description: "The projects: Speech scripts (kind speech: name, blocks, ready) and Listening recordings (kind listening: name, duration, lines, speakers, transcribed), the newest first.",
            schema: super::nothing,
            call: |_| get("/projects".into()),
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
            description: "A Speech project whole: settings, cast (speaker -> voice), chapters with blocks, each block with its text, speaker, voice, direction, takes (with their check: WER, similarity, issues) and status (new, stale, ready, error). The project's pronunciation dictionary is not part of it: project_dictionary_get reads its rules.",
            schema: project_only,
            call: |args| get(project_path(args, "")?),
        },
        Tool {
            name: "project_update",
            description: "Save a Speech project as edited: send the whole project as project_get gave it with your changes (texts, speakers, cast, settings, blocks added or removed). Changed blocks go stale by themselves. The project's pronunciation dictionary is left as stored: its rules are changed with project_dictionary_set. Refused with project_changed when the window saved it meanwhile: read it again.",
            schema: || object(json!({ "pid": pid(), "project": { "type": "object" } }), &["pid", "project"]),
            call: |args| send(Method::PUT, project_path(args, "")?, args.get("project").cloned().ok_or("'project' is required")?),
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
            description: "Build the project's audio into one file (format wav, flac, mp3, ogg, m4a or m4b with chapters) with subtitles beside it (srt, vtt, ass and lrc) and optionally its sample_rate, bits and kbps, or with per_block one file per block: a job, follow it with studio_wait; its result names the files in the project's exports folder, among them player: an HTML page that plays the file beside it with the text, lighting the line and the word being read (a click on a line plays from it), and recipe: a JSON of how it was made (each block's take, engine, voice, seed and sampling, and the project's settings). It refuses while project_export_check lists problems; allow_duration lets only takes that do not fit their cue through, and allow_unvoiced exports the done part, leaving out and counting (result skipped) the blocks with no take.",
            schema: || object(json!({ "pid": pid(), "format": { "type": "string", "enum": ["wav", "flac", "mp3", "ogg", "m4a", "m4b"] }, "per_block": { "type": "boolean" }, "chapter": { "type": "string" }, "part_minutes": { "type": "integer", "minimum": 1 }, "per_chapter": { "type": "boolean", "description": "a file per chapter, levelled as one book so the chapters keep their levels against each other" }, "stems": { "type": "boolean", "description": "also a ZIP (result stems) with a FLAC track per speaker, as long as the file, only that speaker's lines in their places with the file's gain, so the tracks add up to the file - for mixing" }, "allow_duration": { "type": "boolean" }, "allow_unvoiced": { "type": "boolean" }, "sample_rate": { "type": "integer", "enum": [16000, 22050, 24000, 32000, 44100, 48000], "description": "Hz; mp3 takes 32000, 44100 or 48000" }, "bits": { "type": "integer", "enum": [16, 24, 32], "description": "wav 16, 24 or 32 (float); flac 16 or 24" }, "kbps": { "type": "integer", "minimum": 64, "maximum": 320, "description": "mp3, ogg, m4a and m4b" } }), &["pid", "format"]),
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
            description: "Spell numbers, dates and degrees in editable blocks for Russian, English, Spanish, French, Portuguese and Chinese. Pass the user's locale, each block's effective language and engine. Results stay in request order; unsupported languages return null. The tool does not save or synthesize: use project_update for accepted changes.",
            schema: || object(json!({ "locale": { "type": "string" }, "blocks": { "type": "array", "items": { "type": "object", "properties": { "text": { "type": "string" }, "lang": { "type": "string" }, "engine": { "type": "string" } }, "required": ["text", "lang", "engine"] } } }), &["locale", "blocks"]),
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
            description: "The global pronunciation dictionary: entries (word, regex or phonemes) with what to find, what to say and where they apply. Read all pages with the same rev before saving. If a page returns oversized, fetch that entry with entry_id and offset, then continue at next_offset; concatenate decoded data_base64 bytes and parse the JSON entry. Pass rev on every page and chunk. dictionary_set replaces the whole list.",
            schema: || object(json!({ "from": { "type": "integer", "minimum": 0 }, "limit": { "type": "integer", "minimum": 1 }, "entry_id": { "type": "string", "description": "oversized.entry_id: retrieve one serialized entry in bounded chunks" }, "offset": { "type": "integer", "minimum": 0, "description": "0 initially; then next_offset from the previous chunk" }, "chunk_bytes": { "type": "integer", "minimum": 1, "maximum": 16384 }, "rev": { "type": "string", "description": "token from the first page; pass it to every page, chunk, and set" } }), &[]),
            call: |args| get(dictionary_page_path("/dictionary".into(), args)),
        },
        Tool {
            name: "dictionary_set",
            description: "Save the global pronunciation dictionary whole (every page of dictionary_get, as it gives them; each finds `find` and says `say`, kind word, regex or phonemes, with whole_word, case_sensitive, lang, voice, engine, enabled and review: approved when checked by ear, fix, or empty). A project's own entries are read and saved with project_dictionary_get and project_dictionary_set. Pass the rev the pages were read at: the studio refuses the save with project_changed when the dictionary was saved since.",
            schema: || object(json!({ "entries": { "type": "array", "items": { "type": "object" } }, "rev": { "type": "string", "description": "the token the pages were read at (the rev of dictionary_get): the studio refuses the save when the dictionary was saved since" } }), &["entries"]),
            call: |args| send(Method::PUT, with_rev("/dictionary".into(), args), body_without(args, &["rev"])),
        },
        Tool {
            name: "dictionary_import",
            description: "Import a Balabolka dictionary file of this computer (.dic, .rex or .bxd) into the global dictionary.",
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
            schema: listen_only,
            call: |args| post(listen_path(args, "/transcribe")?, json!({})),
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
            schema: || object(json!({ "folder": { "type": "string" }, "out": { "type": "string" }, "formats": { "type": "array", "items": { "type": "string", "enum": ["srt", "vtt", "ass", "txt", "json"] } }, "keep": { "type": "boolean" }, "engine": { "type": "string" }, "lang": { "type": "string" }, "rules": { "type": "string" }, "digits": { "type": "boolean" } }), &["folder", "formats"]),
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
            schema: || object(json!({ "pid": listen_pid() }), &["pid"]),
            call: |args| post(listen_path(args, "/speakers/match")?, json!({})),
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
