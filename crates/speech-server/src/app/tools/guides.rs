//! Guides an agent reads before writing for the studio: the rules its own director model is prompted with and the tags
//! each engine reads, as resources (`studio://guide/<topic>`), the `studio_guide` tool and the task prompts.

use serde_json::{json, Value};

use super::{composite, object, Tool, SKILL};

pub(crate) const GUIDE_URI: &str = "studio://guide/";

#[cfg(test)]
mod tests {
    use super::{guide, TOPICS};

    #[test]
    fn localized_indexes_link_to_their_own_transfer_guide() {
        for lang in ["en", "ru", "es", "fr", "pt", "zh", "tr"] {
            let index = format!("index-{lang}");
            let transfer = format!("voice-transfer-{lang}");
            for topic in [&index, &transfer] {
                assert!(TOPICS.iter().any(|(name, _)| *name == topic.as_str()));
                assert!(!guide(topic).unwrap().trim().is_empty());
            }
            assert!(guide(&index).unwrap().contains(&format!("studio://guide/{transfer}")));
        }
    }
}

pub(crate) const TOPICS: &[(&str, &str)] = &[
    ("tags", "the expression tags each engine reads, where they go in a sentence, and whether it reads a block's direction"),
    ("podcast", "a podcast script written the way the studio's director model writes one, and how it becomes a project"),
    ("audiobook", "a book split into the narrator and characters the way the studio's director model splits it, from the file to the export"),
    ("higgs", "Higgs Audio: expression and pronunciation"),
    ("stress", "Russian stress and ё"),
    ("ipa", "IPA and pronunciation review"),
    ("troubleshooting", "Diagnose missing models, failed jobs and export issues"),
    ("index-en", "Local action index (en)"),
    ("voice-transfer-en", "Voice transfer in the author window (en)"),
    ("index-ru", "Local action index (ru)"),
    ("voice-transfer-ru", "Voice transfer in the author window (ru)"),
    ("index-es", "Local action index (es)"),
    ("voice-transfer-es", "Voice transfer in the author window (es)"),
    ("index-fr", "Local action index (fr)"),
    ("voice-transfer-fr", "Voice transfer in the author window (fr)"),
    ("index-pt", "Local action index (pt)"),
    ("voice-transfer-pt", "Voice transfer in the author window (pt)"),
    ("index-zh", "Local action index (zh)"),
    ("voice-transfer-zh", "Voice transfer in the author window (zh)"),
    ("index-tr", "Local action index (tr)"),
    ("voice-transfer-tr", "Voice transfer in the author window (tr)"),
    ("russian-voiceover-faq", "Russian voiceover FAQ (RU-only; fallback: RU)"),
];

/// The tags part of the skill, as it stands there.
fn skill_tags() -> String {
    let start = SKILL.find("- **Expression tags differ per engine**").unwrap_or(0);
    let end = SKILL[start..].find("- **Engines**").map_or(SKILL.len(), |at| start + at);
    SKILL[start..end].trim_end().to_string()
}

fn engine_tags() -> String {
    let mut out = String::new();
    for engine in crate::engines::all() {
        out.push_str(&format!("\n\n{} ({})\n{}", engine.name, engine.id, crate::engines::tag_rules(&engine)));
        out.push_str(match (engine.direction, engine.direction_presets_only) {
            (true, true) => "\nA block's direction reaches the engine only with its own voices.",
            (true, false) => "\nA block's direction reaches the engine.",
            (false, _) => "\nA block's direction is not read.",
        });
    }
    out
}

/// A guide by its topic.
pub(crate) fn guide(topic: &str) -> Option<String> {
    Some(match topic {
        "higgs" => "Check `engines_list` for language and voice requirements, then read `engine_tags` for higgs. Put <|emotion:sadness|> at the start of a sentence, not after the words. Attach a sound directly to its spelling: <|sfx:laughter|>Ха-ха! Check the prepared text with `text_prepare` and listen to one short line before applying the same delivery to a chapter.".to_string(),
        "stress" => "Run `text_stress` on a complete sentence rather than an isolated word. Review uncertain readings against the meaning: за́мок is a castle, замо́к a lock. Check ё as well. Compare the original with `text_prepare` for the intended engine. A written accent is not proof of how the voice will read it; listen before changing a recurring dictionary rule.".to_string(),
        "ipa" => "IPA describes sounds, not spelling. Do not paste a phonetic transcription into spoken prose or assume every engine understands it. For an exact occurrence, let the author review the private annotation in the editor. For a repeated pronunciation, inspect `project_dictionary_get` and audition a proposed rule with `dictionary_try` before saving any changes.".to_string(),
        "troubleshooting" => "Check `studio_status` and `models_status` first. If a job is still running, wait with `studio_wait` on the same job ID. Inspect `job_get` on failure rather than submitting a duplicate. For a blocked export, use `project_export_check` to locate missing or stale takes. Correct the cause and retry explicitly. Never switch to a paid engine automatically.".to_string(),
        "index-en" => include_str!("../../../../../docs/tools/INDEX-en.md").to_string(),
        "voice-transfer-en" => include_str!("../../../../../docs/VOICE-TRANSFER.md").to_string(),
        "index-ru" => include_str!("../../../../../docs/tools/INDEX-ru.md").to_string(),
        "voice-transfer-ru" => include_str!("../../../../../docs/VOICE-TRANSFER-RU.md").to_string(),
        "index-es" => include_str!("../../../../../docs/tools/INDEX-es.md").to_string(),
        "voice-transfer-es" => include_str!("../../../../../docs/VOICE-TRANSFER-ES.md").to_string(),
        "index-fr" => include_str!("../../../../../docs/tools/INDEX-fr.md").to_string(),
        "voice-transfer-fr" => include_str!("../../../../../docs/VOICE-TRANSFER-FR.md").to_string(),
        "index-pt" => include_str!("../../../../../docs/tools/INDEX-pt.md").to_string(),
        "voice-transfer-pt" => include_str!("../../../../../docs/VOICE-TRANSFER-PT.md").to_string(),
        "index-zh" => include_str!("../../../../../docs/tools/INDEX-zh.md").to_string(),
        "voice-transfer-zh" => include_str!("../../../../../docs/VOICE-TRANSFER-ZH.md").to_string(),
        "index-tr" => include_str!("../../../../../docs/tools/INDEX-tr.md").to_string(),
        "voice-transfer-tr" => include_str!("../../../../../docs/VOICE-TRANSFER-TR.md").to_string(),
        "russian-voiceover-faq" => include_str!("../../../../../docs/RUSSIAN-VOICEOVER-FAQ.md").to_string(),
        "tags" => format!("{}\n\nEach engine, as the studio has it (engine_tags gives one as data):{}", skill_tags(), engine_tags()),
        "podcast" => format!(
            "The rules the studio's director model writes a podcast by (podcast_write runs it):\n\n{}\n\nAs a project: voices_list for the voices; project_create with the script as lines 'Name: text' and split lines makes a block per line with its speaker; project_get, then project_update puts each line's direction into its block and each speaker's voice into the project's cast; project_synth, studio_wait, project_export. Expression tags: the guide tags.",
            crate::speech::podcast_rules("<the speakers, each as 'name - manner'>", "<language code>", "<about 140 per minute>")
        ),
        "audiobook" => format!(
            "The rules the studio's director model splits a book by (project_cast_characters runs it on one chapter):\n\n{}\n\nFrom the file: book_preview reads the book and lists its chapters (skip names one to leave out: empty, toc, front matter or cover); book_chapter gives one whole; project_create_from_book makes the project of the chapters chosen with the narrator's voice. Then per chapter project_cast_characters, or split it yourself by the rules above and save the blocks (speaker, text, direction) with project_update. Give every character a voice in the project's cast, project_synth, studio_wait, then project_export with format m4b (chapters) and part_minutes for a long book.",
            crate::speech::casting_rules("<the narrator's name>", "<the characters met so far, or none yet>", "<language code>")
        ),
        _ => return None,
    })
}

pub(crate) fn resources() -> Vec<Value> {
    TOPICS.iter().map(|(topic, about)| json!({ "uri": format!("{GUIDE_URI}{topic}"), "name": format!("guide: {topic}"), "title": format!("Guide: {topic}"), "description": about, "mimeType": "text/plain" })).collect()
}

pub(crate) fn prompts() -> Vec<Value> {
    vec![
        json!({ "name": "write_podcast", "title": "Write a podcast", "description": "Write a podcast script for the studio and voice it.", "arguments": [{ "name": "topic", "description": "what the podcast is about", "required": true }, { "name": "speakers", "description": "who speaks and how, e.g. 'Anna - calm host; Oleg - excited guest'", "required": false }] }),
        json!({ "name": "make_audiobook", "title": "Make an audiobook", "description": "Turn a book file into a voiced audiobook with a narrator and characters.", "arguments": [{ "name": "path", "description": "the book file on this computer", "required": true }, { "name": "voice", "description": "the narrator's voice from voices_list", "required": false }] }),
    ]
}

/// A task prompt with its arguments.
pub(crate) fn prompt(name: &str, arguments: &Value) -> Option<String> {
    let given = |key: &str| arguments.get(key).and_then(Value::as_str).map(str::trim).filter(|value| !value.is_empty());
    match name {
        "write_podcast" => {
            let speakers = given("speakers").map(|speakers| format!(" The speakers: {speakers}.")).unwrap_or_default();
            Some(format!("{}\n\n{}\n\nWrite a podcast about: {}.{speakers}", guide("podcast")?, guide("tags")?, given("topic").unwrap_or_default()))
        }
        "make_audiobook" => {
            let voice = given("voice").map(|voice| format!(" The narrator's voice: {voice}.")).unwrap_or_default();
            Some(format!("{}\n\n{}\n\nMake an audiobook of the book {}.{voice}", guide("audiobook")?, guide("tags")?, given("path").unwrap_or_default()))
        }
        _ => None,
    }
}

pub(crate) fn tools() -> Vec<Tool> {
    vec![Tool {
        name: "studio_guide",
        description: "Read local help (studio://guide/<topic>): index- or voice-transfer- with en, ru, es, fr, pt, zh or tr; russian-voiceover-faq (RU-only; fallback: RU); tags, higgs, podcast, audiobook, stress, ipa, troubleshooting. Reading does not run a transfer.",
        schema: || object(json!({ "topic": { "type": "string", "enum": TOPICS.iter().map(|(topic, _)| *topic).collect::<Vec<_>>() } }), &["topic"]),
        call: |_| composite("guide"),
    }]
}
