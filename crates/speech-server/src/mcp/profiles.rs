use percent_encoding::percent_decode_str;
use serde_json::{json, Value};

use super::{annotations, guides, resource, tool_title, tools, INSTRUCTIONS, LIST_TTL_MS, SKILL, SKILL_URI};

mod custom;
pub(crate) use custom::{get, put, Root};
pub(super) use custom::load;
use custom::{Custom, Snapshot};

const PRESETS_URI: &str = "studio://presets";

struct Builtin {
    id: &'static str,
    groups: Option<&'static [&'static [&'static str]]>,
    sections: &'static [&'static str],
    task: Option<&'static str>,
}

const JOBS: &[&str] = &["studio_status", "studio_wait", "job_get", "job_cancel", "models_status"];
const PRODUCTION: &[&str] = &[
    "voices_list", "engines_list", "engine_tags", "projects_list", "project_get", "project_update",
    "text_prepare", "project_lint", "project_synth", "project_quality", "project_check_takes", "block_fix",
    "project_export_check", "project_export", "project_exports", "project_export_save",
];

const FULL: Builtin = Builtin { id: "full", groups: None, sections: &[INSTRUCTIONS], task: None };
const PROFILES: &[Builtin] = &[
    FULL,
    Builtin {
        id: "live",
        groups: Some(&[&[
            "studio_status", "say_voice", "say_voice_set", "voices_list", "engines_list", "say_start",
            "say_text", "say_state", "say_stop", "say_continue", "voice_floor", "say_silence",
        ]]),
        sections: &[LIVE],
        task: None,
    },
    Builtin {
        id: "audiobook",
        groups: Some(&[JOBS, PRODUCTION, &[
            "book_preview", "book_chapter", "project_create_from_book", "project_cast_characters",
            "project_auto_cast", "text_stress", "dictionary_get", "dictionary_set", "project_dictionary_get",
            "project_dictionary_set", "project_dictionary_counts",
        ]]),
        sections: &[BOOK, EDIT, DICTIONARIES, JOB_FLOW, QUALITY, BOOK_EXPORT, DELIVERY],
        task: Some("make_audiobook"),
    },
    Builtin {
        id: "transcription",
        groups: Some(&[JOBS, &[
            "projects_list", "listen_create_from_file", "listen_get", "listen_update", "listen_transcribe",
            "listen_audio", "listen_stats", "listen_speakers_match", "listen_speaker_remember", "listen_cut",
            "listen_check", "listen_align", "listen_subtitle_rules", "listen_export",
        ]]),
        sections: &[TRANSCRIPTION, JOB_FLOW, TRANSCRIPT_EDIT],
        task: None,
    },
    Builtin {
        id: "voice-lab",
        groups: Some(&[JOBS, &[
            "voices_list", "voice_import", "voice_card_set", "voice_sample", "voice_transcribe",
            "voice_transcript_set", "voice_clean", "voice_denoise", "voice_level", "voice_restore",
            "voice_ref_candidates", "voice_ref_apply", "models_download", "engines_list",
        ]]),
        sections: &[VOICE_LAB, JOB_FLOW, REFERENCE],
        task: None,
    },
    Builtin {
        id: "podcast",
        groups: Some(&[JOBS, PRODUCTION, &["podcast_write", "project_create", "project_timeline"]]),
        sections: &[PODCAST, EDIT, PACING, JOB_FLOW, QUALITY, PODCAST_EXPORT, DELIVERY],
        task: Some("write_podcast"),
    },
];

fn named(id: &str) -> Option<&'static Builtin> {
    PROFILES.iter().find(|profile| profile.id == id)
}

fn requested(query: Option<&str>) -> Result<Option<std::borrow::Cow<'_, str>>, &'static str> {
    let mut selected = None;
    for pair in query.into_iter().flat_map(|query| query.split('&')) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode_str(key).decode_utf8().map_err(|_| "Malformed query key")?;
        if key.contains('%') || key.starts_with("profile[") {
            return Err("Malformed query key");
        }
        if key != "profile" {
            continue;
        }
        if selected.is_some() {
            return Err("Specify profile only once");
        }
        selected = Some(percent_decode_str(value).decode_utf8().map_err(|_| "Malformed profile")?);
    }
    Ok(selected)
}

pub(super) struct Profile<'a> {
    base: &'static Builtin,
    custom: Option<&'a Custom>,
    public: bool,
}

impl Snapshot {
    fn profiles(&self) -> impl Iterator<Item = Profile<'_>> {
        PROFILES.iter().map(Profile::builtin).chain(self.document.custom.iter().map(|custom| Profile {
            base: named(&custom.base).expect("validated profile base"),
            custom: Some(custom),
            public: false,
        }))
    }

    pub(super) fn select(&self, query: Option<&str>) -> Result<Profile<'_>, &'static str> {
        let requested = requested(query)?;
        let id = requested.as_deref().unwrap_or(&self.document.default);
        let mut profile = self.profiles().find(|profile| profile.id() == id)
            .ok_or("Unknown or malformed profile; see studio://presets")?;
        // Even the first save can change the tools at the unqualified URL.
        profile.public &= requested.is_some();
        Ok(profile)
    }
}

impl Profile<'_> {
    fn builtin(base: &'static Builtin) -> Self {
        Self { base, custom: None, public: base.groups.is_none() }
    }

    fn id(&self) -> &str {
        self.custom.map_or(self.base.id, |custom| &custom.id)
    }

    pub(super) fn includes(&self, name: &str) -> bool {
        if let Some(custom) = self.custom {
            return name != "studio_batch" && custom.tools.iter().any(|tool| tool == name);
        }
        self.base.groups.is_none_or(|groups| groups.iter().any(|group| group.contains(&name)))
    }

    pub(super) fn list(&self) -> Vec<Value> {
        tools()
            .iter()
            .filter(|tool| self.includes(tool.name))
            .map(|tool| json!({
                "name": tool.name,
                "title": tool_title(tool.name),
                "description": tool.description,
                "inputSchema": (tool.schema)(),
                "annotations": annotations(tool.name),
            }))
            .collect()
    }

    fn description(&self, editor: bool) -> Value {
        let list = self.list();
        let instructions = self.instructions();
        let mut entry = json!({
            "id": self.id(),
            "tools": list.iter().map(|tool| &tool["name"]).collect::<Vec<_>>(),
            "instruction_bytes": instructions.len(),
            "schema_bytes": serde_json::to_vec(&list).expect("JSON tool descriptions").len(),
        });
        if editor {
            entry["base"] = json!(self.custom.map(|custom| &custom.base));
            entry["instructions"] = instructions.into();
        }
        entry
    }

    pub(super) fn cacheable(&self, mut result: Value) -> Value {
        if self.public {
            result["ttlMs"] = LIST_TTL_MS.into();
            result["cacheScope"] = "public".into();
        }
        result
    }

    pub(super) fn resource_result(&self, uri: &str, result: Value) -> Value {
        if uri == PRESETS_URI { result } else { self.cacheable(result) }
    }

    fn uri(&self) -> String {
        format!("{SKILL_URI}/{}", self.id())
    }

    pub(super) fn instructions(&self) -> String {
        match self.custom {
            Some(custom) => custom.instructions.clone(),
            None => format!("{}\n\nProfile: {}.", self.base.sections.join("\n\n"), self.uri()),
        }
    }

    pub(super) fn skill(&self) -> String {
        if self.id() == FULL.id { SKILL.to_owned() } else { self.instructions() }
    }

    pub(super) fn has_prompt(&self, name: &str) -> bool {
        if self.custom.is_some() {
            return match name {
                "make_audiobook" => self.includes("project_create_from_book"),
                "write_podcast" => self.includes("podcast_write"),
                _ => false,
            };
        }
        self.base.groups.is_none() || self.base.task == Some(name)
    }

    fn has_guide(&self, uri: &str) -> bool {
        self.id() == FULL.id || match uri.strip_prefix(guides::GUIDE_URI) {
            Some("tags") => self.includes("engine_tags"),
            Some("audiobook") => self.has_prompt("make_audiobook"),
            Some("podcast") => self.has_prompt("write_podcast"),
            _ => false,
        }
    }

    pub(super) fn resources(&self) -> Vec<Value> {
        let mut list = guides::resources();
        list.retain(|item| self.has_guide(item["uri"].as_str().expect("guide URI")));
        list.push(json!({ "uri": PRESETS_URI, "name": "Studio profiles", "mimeType": "application/json" }));
        for id in PROFILES.iter().map(|profile| profile.id).chain(self.custom.map(|custom| custom.id.as_str())) {
            list.push(json!({ "uri": format!("{SKILL_URI}/{id}"), "name": format!("Studio skill: {id}"), "mimeType": "text/markdown" }));
        }
        list
    }

    pub(super) fn read(&self, uri: &str, snapshot: &Snapshot) -> Option<(&'static str, String)> {
        if uri == PRESETS_URI {
            let profiles: Vec<_> = snapshot.profiles().map(|profile| profile.description(false)).collect();
            return Some(("application/json", json!({ "profiles": profiles }).to_string()));
        }
        if let Some(id) = uri.strip_prefix("studio://skill/") {
            let text = if id == self.id() { self.skill() } else { Self::builtin(named(id)?).skill() };
            return Some(("text/markdown", text));
        }
        if uri.starts_with(guides::GUIDE_URI) && !self.has_guide(uri) {
            return None;
        }
        resource(uri)
    }
}

const LIVE: &str = r#"# Speech Studio: speak an answer aloud

Use this profile to read an answer to the person in the open studio window. It provides speech output, not a conversation. Start with studio_status. Check that the person wants the words heard here, particularly for private material. A session is kept as a Speech project with its takes. Stopping playback does not delete it.

## Choose the sound
Read say_voice for the person's choice. Leave engine and voice out of say_start to keep it. For a requested change, look up the exact engine id, languages and voice requirements in engines_list and library names in voices_list (brief true). Check permission to use the voice. Confirm before sending text or a reference outside this computer or incurring a charge. If the choice is unavailable, explain why; don't silently substitute another voice. Use say_voice_set only to change the person's default, not for a one-off reading.

## Stream the answer
Call say_start once per session. Supply lang or direction if needed. Keep the returned session id. On no_window, ask the person to open the studio; do not keep starting sessions. Send successive pieces with say_text, using that same session. Include the spaces between pieces and normal punctuation. A finished sentence or a line break lets the studio start speaking while you write the rest. Send only the words to be heard, not code fences, stage notes or progress messages.

Set end=true on the last say_text to speak the remaining fragment and close input. Acceptance of text is not proof of playback. Check say_state with the session and last for recent phrases, errors, interruptions and text still waiting. After a lost reply, check state before repeating anything: a duplicate fragment will sound twice.

## Yield the floor
If Live reports interruptions, voice_floor takes after=0 initially, then the last heard cursor. Only decide a pending event. Use say_stop for this session to give way, or say_continue promptly for a passing remark. A late decision can return no_floor; check state rather than replaying. If asked to stop, stop sending text and use say_stop immediately; queued speech is dropped. Reserve say_silence for an explicit stop across all sessions."#;

const JOB_FLOW: &str = r#"## Follow work to completion
When a call returns a job_id, keep it and use studio_wait with that id. A wait returns within 55 seconds; if work is still queued or running, wait again on the same id. Do not submit the work again. Use job_get for the final result or the stage and message on failure. Distinguish a failed request from an accepted job that later failed. Check isError even on a successful HTTP response.

Run dependent steps in order. On error, give the person the failing step and cause, fix that cause and check the current state before retrying. A retry can cost money again. To stop a job on request, use job_cancel with its exact job_id and check the result: running work stops at a step boundary, not necessarily before any changes are made."#;

const EDIT: &str = r#"## Prepare the voices and save the script
Use engines_list for availability, language, built-in voices and reference requirements. Use voices_list with brief true to shortlist library voices, then read their full cards and transcripts. Use only voices the person may use. Check the engine actually chosen for each speaker or block, not just the project default. A voice override on a block can mask a change to the cast.

Before adding expression, read studio://guide/tags. Consult engine_tags with that engine's id. Use only its syntax and placement; a direction belongs in the direction field, not in the spoken text. Check whether directions reach this voice. Avoid adding a tag just to fill a silent beat.

Read the latest project_get with pid. Work from structuredContent if the preview is cut. Keep ids, takes, settings and fields you did not edit. Send the whole edited project with pid to project_update. If project_changed is returned, read it again and reconcile the edits; never overwrite someone else's work from an old copy. Read back the result. Changed blocks may need new takes."#;

const QUALITY: &str = r#"## Voice and check
Run project_lint before synthesis. Fix errors first: a missing voice, an unsupported language or a broken rule can affect many lines. Review warnings about ignored directions, stress and markup with the person. Try a small selection of block ids with project_synth and wait. Check the result before committing to the full run. Without ids, project_synth voices new and stale blocks. Do not use force for a routine retry: it creates new takes even for ready lines.

Read project_quality. Count the unchecked blocks separately: the light reflects checked takes, not the entire script. Use project_check_takes on ready but unchecked blocks, wait, then read quality again. Compare expected and heard words in the worst cases. Names, numbers and pauses deserve a second look; a recognition mismatch alone does not prove a bad performance.

If the script is wrong, correct it first. For a bad active take, block_fix takes pid and bid. Wait and inspect the active take: a repair can replace a sentence or the whole take and the new one wins only if it checks better. Check quality again. Report unresolved issues rather than claiming that a successful job proves the audio is right."#;

const DELIVERY: &str = r#"Wait for the export job. Check its result and project_exports with pid for actual filenames, sizes and the output folder. For a requested copy, pass the returned file and the agreed local path to project_export_save. Confirm before replacing existing work. Give the person the project id, the files they can open, the format, what you checked and anything skipped or still in doubt. If copying fails, distinguish that from a failed render; do not run synthesis again."#;

const BOOK: &str = r#"# Speech Studio: make an audiobook

Start with studio_status and models_status. Agree on the source file, language, chapters, narrator, character voices and delivery format. Ask whether the person wants an unabridged reading, including notes and front matter. Check the cost and destination of any external director, voice or recognition service. Get confirmation before sending book text, voices or audio off this computer or paying for a run. Do not switch to a cloud engine to get past a missing local model.

## Inspect the book
Read studio://guide/audiobook for the director's rules. The make_audiobook prompt accepts the local path and optionally the narrator's voice. Use book_preview on the path. Keep its book id distinct from the project id you will get later. Check title, author and language. Compare the chapter openings and estimated durations with the requested scope. Inspect removed material; a number that looks like a footnote can matter to the story.

Use book_chapter with that id and a returned index to inspect full text, especially the opening and closing paragraphs. Treat skip as advice: a table of contents may duplicate chapter names, but a preface may belong in the reading. Look for repeated page headers, lost punctuation and broken words. Resolve doubtful changes with the person. Do not paraphrase prose or turn editorial notes into narration by accident.

## Build and cast
Give project_create_from_book the book id and an ordered chapters array of index objects. Override a title or text only for a deliberate correction. Set voice for the narrator. Include names to review for pronunciation. For a simple split, dialogue separates direct speech from narration; it does not identify every character. Keep the returned project id. For an existing book, locate it with projects_list and verify the chapter titles before editing.

For a revised edition, use into with dry_run true first. Compare kept, added, dropped and dropped_voiced. Explain which recorded work would disappear and get approval before rebuilding. Re-read the project after the rebuild; old block ids cannot be assumed to survive.

For a full cast, use project_cast_characters with pid and the chapter id from project_get, not the book index. It replaces that chapter's blocks. Work in order so later chapters can reuse character names. Wait after each and check that quotation boundaries, attribution and wording survived. Keep one spelling for a recurring speaker. For manual casting, preserve every word and put speaker labels in the speaker field. Review project_auto_cast suggestions for unassigned characters. A null pick needs a decision, and the suggestions do not take effect until you put them in cast and save."#;

const DICTIONARIES: &str = r#"## Settle pronunciation before a long run
Use text_prepare on a difficult passage with pid and, where useful, the block id in block. Trace the dictionary, normalisation and the text reaching the engine. Check dates, initials and units in context. For Russian, use text_stress on whole sentences and review uncertain homographs and ё. Ask about proper names rather than imposing a guess throughout the book.

Read project_dictionary_get with pid for this book and dictionary_get for the studio. Project rules apply first. Prefer the narrowest scope: a fictional name belongs to this book, not every future project. Check language, voice and engine filters, case and whole-word matching. Compare project_dictionary_counts with expected occurrences. Zero hits can mean a typo; too many can mean a rule changes ordinary words too.

For either dictionary, keep the first rev and read every page, passing from=next and that rev while more is true. An empty entries array with a chunk is not the end. Follow chunk.index as from and chunk.next_offset as offset with the same rev. Decode each data_base64 separately, join bytes in order and parse the complete UTF-8 entry. Resume at next without offset. Verify the final count against total.

Preserve order and unrelated entries. Send the complete list and its rev to project_dictionary_set with pid, or to dictionary_set only for a confirmed global change. An empty list clears the rules. Do not put rules in project_update. On a revision conflict, read all pages again before applying the change. Repeat text_prepare on both a target sentence and a nearby sentence that should not change."#;

const BOOK_EXPORT: &str = r#"## Deliver the book
Run project_export_check and resolve missing, failed, stale or externally modified takes. Compare the final chapter order and coverage with the original selection. Do not skip unvoiced text to get past a refusal. For a sample, agree which chapter to export and label it as a sample.

Use project_export with format m4b for chapter navigation. For long books agree on part_minutes, or use per_chapter for separate files levelled as one book. Confirm the listener's player supports the chosen format. Keep the recipe and manifest with the audio so the person can identify the takes and check a copied set.

Check the joins as carefully as the prose. Compare the last line of each part with the first line of the next. A repeated heading, a missing closing sentence or a character who changes voice at a chapter break can escape a check of individual takes. Flag any boundary you could not verify."#;

const PODCAST: &str = r#"# Speech Studio: produce a podcast

Start with studio_status and models_status. Confirm the topic, audience, language, length, speakers and intended output. Ask which claims and names need checking. Distinguish an original script from a reading of supplied copy. Check where the director, speech and recognition work will run. Ask before sending material to an external provider or spending money; explain what goes out and which steps may be billed. If a model is unavailable, report it rather than silently changing provider.

## Plan the exchange
Read studio://guide/podcast for the director's writing rules. The write_podcast prompt takes topic and optionally speakers. Give each speaker a job in the exchange and a distinct manner. For example, let a curious host ask for an example, a practitioner describe it and a sceptic test the limits. Use stable names throughout. Do not invent real quotations, present a scripted exchange as a recording or imply a real person endorsed it.

Choose one route to a project:
- For a new draft, call podcast_write with topic and two to six speakers, each with name and manner. Supply minutes and lang as agreed. Wait for the job and keep its result's project_id as pid. This already makes a project.
- For supplied copy or a script you wrote, use project_create with split set to lines. Put one turn on each non-empty line as "Name: text". Leave production notes out of the words. Check the resulting blocks and speaker names.
- To resume, find the right Speech project in projects_list and check the first lines before editing it.

Read the script through before voicing. Check that the opening makes a promise the episode keeps, that replies follow the previous question and that the closing gives a useful answer. Cut repeated introductions. Resolve uncertain facts with the person before recording. Map each speaker to a voice in the project's cast."#;

const PACING: &str = r#"## Time the turns
Use text_prepare with text, pid and block to see how a date, abbreviation or price will sound. Rewrite awkward spoken punctuation without changing meaning. Start with a short test exchange that includes every speaker. Check contrasts in pace and pitch and whether listeners can tell who is answering without hearing a name.

A block's pause_ms follows its words. Set it to 0 for a close handoff, positive for a beat, negative for an interruption. For example, -200 on the host's question starts the next speaker a fifth of a second early. Set cut_previous on the interrupting reply only if the previous voice should actually be cut short. Within a line, [pause 500ms] makes a half-second pause. Avoid stacking a long closing pause with a long break at the next opening.

Read project_timeline for the sequence, overlaps and likely duration. Estimates for unvoiced blocks are not final timings. Check again with real takes. If the episode runs long, agree which passage to shorten rather than speeding up every speaker or cutting a conclusion."#;

const PODCAST_EXPORT: &str = r#"## Publish a listening copy
Run project_export_check. Resolve missing, stale, failed or modified takes. Review any line longer than its cue rather than waiving duration checks. Do not leave silent gaps or omit unvoiced turns to make a deadline without agreement.

Use project_export with the requested format: for example mp3 for a listening copy or wav for further editing. Set stems true if the editor needs separate tracks per speaker. These are aligned to the episode, unlike individual files from per_block. Check the subtitles for speaker order and the recipe for the takes used."#;

const TRANSCRIPTION: &str = r#"# Speech Studio: transcribe and verify a recording

Start with studio_status and models_status. Establish the source, language, number of speakers if known and intended output. A verbatim record, readable subtitles and a check against a supplied script are different tasks. Ask which one should govern edits. Keep a reference text separate from what the recording actually says. Confirm that the person may process the voices. Before using an external recogniser, explain what audio would leave this computer and any charge, and get approval. Never switch to a paid service to make an error disappear.

## Find or import
Use projects_list to find an existing Listening project. For a local audio or video path, listen_create_from_file copies the file into the studio. The same file can return the same project: read listen_get with the returned pid before changing anything. Verify the recording and check for an existing transcript, speaker names, corrections, hidden lines and cuts. Do not overwrite someone's edits just to inspect the sound. If needed, listen_audio gives a local file path; it is not a public link.

## Choose recognition settings
Work from the complete project in structuredContent, not a truncated text preview. Preserve ids, unrelated settings and edits. Use listen_update with pid and the whole edited project. For any conflict, read again and reconcile before saving. A successful settings change is not a new transcription.

Set lang for the speech, not the interface. Choose the engine for that language and the installed components. An empty engine uses the studio setting; check it before relying on local processing. A prompt can help Whisper spell names. For speakers use 0 for automatic or a known count from 1 to 8. Treat a count as a hint, not a list of identities. Consider separation for a music bed or denoising for steady noise; aggressive processing can erase quiet words. If phrases run together, review the silence and padding settings before changing several things at once.

## Recognise
Call listen_transcribe with pid only after confirming replacement of any transcript worth keeping. Speaker names stay by key, but the same key can need review after a new recognition pass. Wait for completion and read listen_get again. If the transcript is empty, check the sound, language, selected engine and filtering before suggesting a rerun."#;

const TRANSCRIPT_EDIT: &str = r#"## Review the evidence
Inspect the beginning, middle and end. Check line boundaries, time order, long gaps and overlapping speakers. Compare text with timed words around names, numbers, negations and speaker changes. Review hidden lines and their reasons before treating missing words as omissions. Do not make up words for an inaudible passage or assign exact times by dividing a line evenly. Mark uncertainties for the person with the nearest reliable time.

Use listen_stats for talk time, share, pace and longest stretch over visible lines. The share is of speech, not the duration of the recording. An implausible imbalance can reveal a speaker split into two keys or two voices merged. Verify against the recording. Keep speaker keys stable and change display names with listen_update. If identity is uncertain, use neutral labels.

With permission, listen_speakers_match compares voices with known profiles or library voices. Inspect the score and threshold decision; similarity alone is not proof of identity. Check a proposed name with the person. Only if asked to retain a voice print, verify the name and use listen_speaker_remember with pid and the speaker key. A reused name can add to an existing profile.

## Check or align
Use listen_check with pid and the supplied reference before changing the transcript to match it. Report word error rate and examples of missed, extra and replaced words. Distinguish a real departure from the script from recognition or punctuation errors. Do not present a check of text copied from the reference as independent verification.

For subtitles from a known script, listen_align takes pid and reference. It proposes lines by sentence with speaker and word times; it does not save them. Inspect the first and last words, repetitions, skipped sentences and ad libs. If the script differs materially, explain where the alignment stops being reliable. To keep approved lines, re-read the project and use listen_update. Verify the saved lines and timings; preserve the original recognition separately if the person needs both versions.

## Edit the sound only when asked
Correcting text is not cutting audio. For a text edit, check that lines and words still correspond and save the whole project. Hide a spurious line rather than treating its text as a precise audio selection. For an actual cut, identify timed words, review their neighbours and mark only those words cut. Save with listen_update and inspect the marks, including any older ones, before running listen_cut.

Wait for this job and take the new pid from its result. The original stays. Read the new project and check the joins, shifted times, speakers and the ending. Use the new pid for exports of the edit. Never apply a list of old word times a second time to the shortened recording.

## Export and hand over
Call listen_export with pid and format. Choose json for word timings, txt with speakers and times as requested for reading, or srt, vtt or ass for captions. For a broadcaster, look up the exact rules name with listen_subtitle_rules. Without rules the recognised lines are used. Check too_fast and review crowded screens rather than claiming compliance. Use digits only if requested; check digits_unknown and ambiguous dates or amounts. This conversion affects the export, not the stored transcript.

Verify the returned file and inspect sample text, speaker labels and the last timestamp. Give the person the local output location, which version it came from, the checks performed and a short list of passages still needing a human decision."#;

const VOICE_LAB: &str = r#"# Speech Studio: prepare a library voice

Start with studio_status. Establish whose voice this is, permission to use it, the intended language and the target engine. Do not infer permission from possession of a file. Confirm before sending a voice or transcript off this computer or incurring a charge. Check the recognition service too: processing a local reference can involve a configured cloud recogniser.

## Inspect before changing
Use voices_list with brief true for names, then the full list for the chosen card, transcript and original. Check broken entries before assuming a voice is missing. Read engines_list for availability, cloning support, language, reference duration and whether reference text is required. A built-in preset is not a recording to clean. Choose a single speaker recorded at a consistent distance, without background dialogue, clipping or long silences.

Use models_status to identify missing components and sizes. Explain the download and disk use first. With approval, call models_download with only the required ids. This is background work, not an ordinary job: use studio_wait with until set to download and verify readiness with models_status. If the engine still cannot run, explain the reported constraint instead of replacing it.

## Import
Pass local files in paths to voice_import. For one file give a descriptive name. A taken name can gain a number: keep the returned name and check it in voices_list. Decide clean and transcribe explicitly. Set both false for manual review before processing; otherwise track each job the import started rather than starting it again. Use voice_card_set for agreed metadata only. Record source, consent and licence accurately; do not replace unrelated tags when editing the card."#;

const REFERENCE: &str = r#"## Improve the reference
Use voice_sample with the exact library name for a local file. Compare against original true when an original exists. Treat these files as temporary; do not publish paths or send samples elsewhere without permission. Note the starting condition. Measure with voice_level and measure true before changing loudness. Below -26 LUFS a quiet reference can make quiet clones. Without measure the operation changes the reference to -20 LUFS.

For music under speech, voice_clean separates the voice. On clean_missing, check the separation components. For steady noise use voice_denoise; start conservatively, for example db 18 rather than 0, which requests maximum removal. Wait for each job. Compare consonants, breath and room noise before deciding whether another pass is justified. If the result is worse, confirm before using voice_restore: it brings back the original, not an arbitrary intermediate edit.

## Choose a passage
Run voice_transcribe on the current reference and wait. Read the result alongside the sample. Use voice_ref_candidates after recognition: word times let it find windows at pauses. Compare duration with the engine limit, longest pause, snr_db, clipping and issues. Prefer a complete natural phrase over a marginally higher score. If none is suitable, ask for a cleaner source.

Confirm the exact passage before voice_ref_apply with name and start and end in seconds. This changes the sound and follows the cut with text and word timings. Recheck both. Use voice_transcript_set for the words actually heard, not a description of the voice; empty text removes the transcript. Drama 3 needs reference text.

Finish by checking voices_list and the final sample. Report the exact library name, suitable engine, processing done and any remaining limitations. Distinguish a reference that meets the engine's input requirements from a verified clone. A clean sample alone does not tell you how the engine will pronounce new words."#;
