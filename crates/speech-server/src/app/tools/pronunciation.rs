use super::*;
use crate::speech::pronunciation::{Command, Intent};
use speech_tools::MAX_SAFE_INTEGER;
use uuid::Uuid;

pub(super) enum Action {
    Words { pid: String, bid: String, revision: u64, take: u32 },
    Request { id: Uuid, command: Command },
    Drama { pid: String, bid: String, revision: u64, mode: String },
}

const NAMES: [&str; 8] = [
    "block_stress_words",
    "block_stress_agent_preview",
    "block_stress_agent_render",
    "block_stress_agent_status",
    "block_ipa_suggest_request",
    "block_ipa_suggest_generate",
    "block_ipa_suggest_status",
    "drama_ipa_preview",
];

pub(super) fn known(name: &str) -> bool {
    NAMES.contains(&name)
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: NAMES[0],
            description: "List bounded Russian word and Han scalar candidates on the active take; preview checks eligibility.",
            schema: || schema(NAMES[0]),
            call: |args| prepare(NAMES[0], args),
        },
        Tool {
            name: NAMES[1],
            description: "Propose one exact stress or pinyin change, or inspect an existing request by request_id. Show only display_code.",
            schema: || schema(NAMES[1]),
            call: |args| prepare(NAMES[1], args),
        },
        Tool {
            name: NAMES[2],
            description: "Spend one author-approved temporary trial. After timeout use status, never retry generation.",
            schema: || schema(NAMES[2]),
            call: |args| prepare(NAMES[2], args),
        },
        Tool {
            name: NAMES[3],
            description: "Recover trial status, without rendering or returning audio.",
            schema: || schema(NAMES[3]),
            call: |args| prepare(NAMES[3], args),
        },
        Tool {
            name: NAMES[4],
            description: "Propose one exact Russian span for IPA suggestions. Show only display_code.",
            schema: || schema(NAMES[4]),
            call: |args| prepare(NAMES[4], args),
        },
        Tool {
            name: NAMES[5],
            description: "Compute author-approved IPA suggestions once. After timeout use status.",
            schema: || schema(NAMES[5]),
            call: |args| prepare(NAMES[5], args),
        },
        Tool {
            name: NAMES[6],
            description: "Read suggestion status and the approved result without generating.",
            schema: || schema(NAMES[6]),
            call: |args| prepare(NAMES[6], args),
        },
        Tool {
            name: NAMES[7],
            description: "Inspect a saved fixed Drama IPA example in its saved mode. No synthesis or quality assessment.",
            schema: || schema(NAMES[7]),
            call: |args| prepare(NAMES[7], args),
        },
    ]
}

fn strict(properties: Value, required: &[&str]) -> Value {
    let mut schema = object(properties, required);
    schema["additionalProperties"] = json!(false);
    schema
}

fn schema(name: &str) -> Value {
    let string = json!({"type":"string","minLength":1});
    let integer = json!({"type":"integer","minimum":0,"maximum":MAX_SAFE_INTEGER});
    let last = if name.starts_with("block_ipa_") { "[13579bdf]" } else { "[02468ace]" };
    let id = json!({"type":"string","format":"uuid",
        "pattern":format!("^[0-9a-f]{{8}}-[0-9a-f]{{4}}-4[0-9a-f]{{3}}-[89ab][0-9a-f]{{3}}-[0-9a-f]{{11}}{last}$")});
    let mut fields = json!({"pid":string,"bid":string,"revision":integer});
    let mut required = vec!["pid","bid","revision"];
    if name == "drama_ipa_preview" {
        fields["mode"] = json!({"enum":["plain","ipa","compat"],"type":"string"});
        required.push("mode");
        return strict(fields, &required);
    }
    if name == "block_ipa_suggest_request" {
        fields["selection"] = strict(json!({"start":integer,"end":integer,"source":string}), &["start","end","source"]);
        required.push("selection");
        return strict(fields, &required);
    }
    if !matches!(name, "block_stress_words" | "block_stress_agent_preview") {
        return strict(json!({"request_id":id}), &["request_id"]);
    }
    fields["take"] = json!({"type":"integer","minimum":1,"maximum":u32::MAX});
    required.push("take");
    if name == "block_stress_words" {
        return strict(fields, &required);
    }
    fields["selection"] = json!({"oneOf":[
        strict(json!({"start":integer,"end":integer,"literal":string,"vowel":integer}), &["start","end","literal","vowel"]),
        strict(json!({"start":integer,"end":integer,"literal":{"type":"string","minLength":1,"maxLength":1},
            "pinyin":{"type":"string","pattern":"^[a-z]+[1-5]$"}}), &["start","end","literal","pinyin"])
    ]});
    required.push("selection");
    fields["request_id"] = id;
    let mut schema = strict(fields, &[]);
    schema["oneOf"] = json!([
        {"required":required,"not":{"required":["request_id"]}},
        {"required":["request_id"],"maxProperties":1}
    ]);
    schema
}

const BAD: &str = "invalid_pronunciation_request";

fn exact(value: &Value, keys: &[&str]) -> Result<(), String> {
    let fields = value.as_object().ok_or(BAD)?;
    if fields.len() != keys.len() || keys.iter().any(|key| !fields.contains_key(*key)) {
        return Err(BAD.into());
    }
    Ok(())
}

fn string(value: &Value) -> Result<String, String> {
    value.as_str().filter(|s| !s.trim().is_empty()).map(str::to_owned).ok_or_else(|| BAD.into())
}

fn number(value: &Value) -> Result<u64, String> {
    value.as_u64().filter(|n| *n <= MAX_SAFE_INTEGER).ok_or_else(|| BAD.into())
}

fn prepare(name: &str, args: &Value) -> Result<Call, String> {
    if !known(name) { return Err(BAD.into()); }
    let ipa = name.starts_with("block_ipa_");
    let action = if args.get("request_id").is_some() {
        exact(args, &["request_id"])?;
        let raw = string(&args["request_id"])?;
        let id = Uuid::parse_str(&raw).map_err(|_| BAD)?;
        if id.to_string() != raw || id.get_version_num() != 4 || id.get_variant() != uuid::Variant::RFC4122
            || id.as_u128() & 1 != u128::from(ipa) {
            return Err(BAD.into());
        }
        let command = match name {
            "block_stress_agent_preview" | "block_stress_agent_status" | "block_ipa_suggest_status" => Command::Status,
            "block_stress_agent_render" | "block_ipa_suggest_generate" => Command::Execute,
            _ => return Err(BAD.into()),
        };
        Action::Request { id, command }
    } else {
        let pid = string(&args["pid"])?;
        let bid = string(&args["bid"])?;
        let revision = number(&args["revision"])?;
        if !crate::platform::workspace::is_pid(&pid) { return Err(BAD.into()); }
        let take = || u32::try_from(number(&args["take"])?).ok().filter(|n| *n > 0).ok_or_else(|| BAD.to_string());
        match name {
            "drama_ipa_preview" => {
                exact(args, &["pid","bid","revision","mode"])?;
                let mode = string(&args["mode"])?;
                if !matches!(mode.as_str(), "plain" | "ipa" | "compat") { return Err(BAD.into()); }
                Action::Drama { pid, bid, revision, mode }
            }
            "block_stress_words" => {
                exact(args, &["pid","bid","revision","take"])?;
                Action::Words { pid, bid, revision, take: take()? }
            }
            "block_ipa_suggest_request" | "block_stress_agent_preview" => {
                let selection = &args["selection"];
                let start = usize::try_from(number(&selection["start"])?).map_err(|_| BAD)?;
                let end = usize::try_from(number(&selection["end"])?).map_err(|_| BAD)?;
                let literal = string(&selection[if ipa { "source" } else { "literal" }])?;
                if end.checked_sub(start) != Some(literal.chars().count()) { return Err(BAD.into()); }
                let intent = if ipa {
                    exact(args, &["pid","bid","revision","selection"])?;
                    exact(selection, &["start","end","source"])?;
                    Intent::Ipa { start, end, literal }
                } else {
                    exact(args, &["pid","bid","revision","take","selection"])?;
                    let take = take()?;
                    if selection.get("pinyin").is_some() {
                        exact(selection, &["start","end","literal","pinyin"])?;
                        if end - start != 1 { return Err(BAD.into()); }
                        let pinyin = string(&selection["pinyin"])?;
                        let (tone, syllable) = pinyin.as_bytes().split_last().ok_or(BAD)?;
                        if !(b'1'..=b'5').contains(tone) || syllable.is_empty() || !syllable.iter().all(u8::is_ascii_lowercase) {
                            return Err(BAD.into());
                        }
                        Intent::Mandarin { take, start, end, literal, pinyin }
                    } else {
                        exact(selection, &["start","end","literal","vowel"])?;
                        let vowel = usize::try_from(number(&selection["vowel"])?).map_err(|_| BAD)?;
                        Intent::Stress { take, start, end, literal, vowel }
                    }
                };
                // The service indexes by the entire UUID. Changing the family bit cannot retarget an existing grant.
                let id = Uuid::from_u128((Uuid::new_v4().as_u128() & !1) | u128::from(ipa));
                Action::Request { id, command: Command::Propose { pid, bid, revision, intent } }
            }
            _ => return Err(BAD.into()),
        }
    };
    Ok(Call { method: Method::POST, path: format!("composite:pronunciation/{name}"), payload: Payload::Pronunciation(action) })
}

pub(super) async fn run(action: Action, caller: Caller) -> Result<Value, String> {
    let (Some(root), Some(_)) = crate::speech::acting_api::CLIENT.try_with(Clone::clone).map_err(|_| "client_required")?
        else { return Err("client_required".into()); };
    if !matches!(caller, Caller::Agent) { return Err("client_required".into()); }
    match action {
        Action::Request { id, command } => {
            let state = crate::mcp::PRONUNCIATION_STATE.try_with(Clone::clone).map_err(|_| "pronunciation_unavailable")?;
            if state.repo_root != root { return Err("client_required".into()); }
            let value = state.pronunciation_agent(id, command).await?;
            let mut reply = json!({"request_id":id.to_string(),"display_code":value["display_code"],"status":value["status"]});
            if value["status"] == "ready" && id.as_u128() & 1 == 1 {
                let result = &value["result"];
                let mut pieces = Vec::new();
                for piece in result["pieces"].as_array().ok_or("invalid_suggestion")? {
                    let mut options = Vec::new();
                    for option in piece["options"].as_array().ok_or("invalid_suggestion")? {
                        if option["origin"] != "author" {
                            options.push(json!({"vowel":option["vowel"],"phonetic":option["ipa"]}));
                        }
                    }
                    pieces.push(json!({"start":piece["start"],"end":piece["end"],"options":options}));
                }
                let selection = &result["selection"];
                reply["result"] = json!({"selection":{"start":selection["start"],"end":selection["end"],
                    "source":selection["source"]},"pieces":pieces});
            }
            Ok(reply)
        }
        Action::Drama { pid, bid, revision, mode } => {
            let paths = read_paths(root).await?;
            tokio::task::spawn_blocking(move || {
                crate::AppState::check_import(&paths.workspace, &pid).map_err(|_| "invalid_project")?;
                let value = crate::speech::drama_ipa::preview(&paths, &pid, &bid, revision)
                    .map_err(|_| "invalid_fixture")?;
                crate::AppState::check_import(&paths.workspace, &pid).map_err(|_| "invalid_project")?;
                if value["mode"] != mode { return Err("fixture_mode_mismatch".into()); }
                Ok(json!({"id":value["id"],"mode":mode,"wire":value["engine_text"],
                    "forecast":value["expected_effective_text"],"available":value["available"]}))
            }).await.map_err(|_| "pronunciation_unavailable")?
        }
        Action::Words { pid, bid, revision, take } => {
            if !crate::mcp::PROJECT_READ.try_with(|read| *read).map_err(|_| "profile_required")? {
                return Err("project_read_required".into());
            }
            let workspace = read_paths(root).await?.workspace;
            tokio::task::spawn_blocking(move || {
                let dir = workspace.join(&pid);
                let check = || {
                    crate::AppState::check_import(&workspace, &pid).map_err(|_| "invalid_project")?;
                    if crate::app::project_revision_at(&dir).map_err(|_| "revision_failed")? != revision {
                        return Err("project_changed");
                    }
                    Ok(())
                };
                check()?;
                let book = crate::speech::load(&workspace, &pid).map_err(|_| "invalid_project")?;
                check()?;
                let mut blocks = book.blocks().filter(|b| b.id == bid);
                let block = blocks.next().ok_or("invalid_block")?;
                if blocks.next().is_some() || block.hidden || block.own_ref.is_some()
                    || book.ipa_annotations.is_some() || book.performance.is_some() {
                    return Err("invalid_block".into());
                }
                let mut takes = block.takes.iter().filter(|t| t.n == take);
                let source = takes.next().ok_or("invalid_take")?;
                if takes.next().is_some() || block.active != Some(take) || source.text_inferred
                    || !matches!(source.source.as_str(), "synth" | "multitake") || source.text != block.text
                    || source.cut.is_some() || source.comparison.is_some() || source.matched_audio.is_some()
                    || source.native_speed != 1.0 {
                    return Err("invalid_take".into());
                }
                let lang = crate::text::prep::block_lang(&block.text, book.lang_of(block));
                match lang.as_str() {
                    "ru" if book.engine_of(block) == crate::engines::supertonic::ENGINE => {}
                    "zh" if book.engine_of(block) == crate::engines::models::DRAMA_TTS && block.direction.is_empty() => {}
                    _ => return Err("unsupported_language".into()),
                }
                candidates(&block.text, &lang)
            }).await.map_err(|_| "pronunciation_unavailable")?
        }
    }
}

async fn read_paths(root: PathBuf) -> Result<crate::speech::SpeechPaths, String> {
    let paths = fetch("/app/paths").await.map_err(|_| "pronunciation_unavailable")?;
    let path = |key: &str| paths[key].as_str().map(PathBuf::from).ok_or("pronunciation_unavailable");
    if path("data_dir")? != root { return Err("client_required".into()); }
    Ok(crate::speech::SpeechPaths {
        workspace: path("projects_dir")?,
        models_root: path("models_dir")?,
        voices_dir: std::env::var_os("SPEECH_STUDIO_VOICES").map(PathBuf::from).unwrap_or_else(|| root.join("voices")),
        repo_root: root,
    })
}

pub(super) fn candidates(text: &str, lang: &str) -> Result<Value, String> {
    static HAN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        regex::Regex::new(r"^[\p{Han}&&\p{Lo}]$").expect("Unicode property"));
    if !matches!(lang, "ru" | "zh") || text.chars().count() > 4096
        || text.contains(['[',']','<','>','{','}','*','+','|']) {
        return Err("unsupported_text".into());
    }
    let mut words = Vec::new();
    let mut literal = String::new();
    let mut vowels = Vec::new();
    let mut start = 0;
    for (index, ch) in text.chars().chain(std::iter::once(' ')).enumerate() {
        if lang == "zh" {
            if HAN.is_match(ch.encode_utf8(&mut [0; 4]))
                && speech_ipa_proposal::is_grapheme_boundary(text, index)
                && speech_ipa_proposal::is_grapheme_boundary(text, index + 1)
                && text.chars().take(index).last() != Some('\u{200d}') {
                words.push(json!({"start":index,"end":index+1,"literal":ch}));
            }
        } else if matches!(ch, 'А'..='я' | 'Ё' | 'ё' | '-') {
            if literal.is_empty() { start = index; }
            literal.push(ch);
            if crate::text::stress::is_vowel(ch) { vowels.push(index); }
        } else {
            if !matches!(ch, ' ' | '\t' | '\r' | '\n' | '.' | ',' | '!' | '?' | ':' | ';' | '…' | '«' | '»' | '—' | '–' | '"')
                || literal.starts_with('-') || literal.ends_with('-') || literal.contains("--") {
                return Err("unsupported_text".into());
            }
            if !vowels.is_empty() {
                words.push(json!({"start":start,"end":index,"literal":literal,"vowels":vowels}));
            }
            literal.clear();
            vowels.clear();
        }
        if words.len() > 128 { return Err("limit".into()); }
    }
    Ok(json!({"words":words}))
}
