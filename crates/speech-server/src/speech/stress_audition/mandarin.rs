use super::*;
use crate::engines::models::DRAMA_TTS;
use speech_ipa_proposal::{drama3, is_grapheme_boundary};

pub(super) const METHOD: &str = "zh-pinyin/1";

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    pub start: usize,
    pub end: usize,
    pub literal: String,
    pub pinyin: String,
}

pub(super) fn eligible(book: &project::SpeechProject, block: &project::Block) -> bool {
    book.engine_of(block) == DRAMA_TTS && crate::text::prep::block_lang(&block.text, book.lang_of(block)) == "zh"
}

fn han(c: char) -> bool {
    static HAN: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^[\p{Han}&&\p{Lo}]$").expect("Unicode property"));
    HAN.is_match(c.encode_utf8(&mut [0; 4]))
}

fn hint(chars: &[char], i: usize) -> Option<&'static str> {
    if chars[i] != '行' { return None; }
    match (i > 0 && chars[i-1] == '银', chars.get(i+1) == Some(&'走')) {
        (true, false) => Some("hang2"),
        (false, true) => Some("xing2"),
        _ => None,
    }
}

fn whole_occurrence(source: &str, start: usize) -> bool {
    is_grapheme_boundary(source, start) && is_grapheme_boundary(source, start + 1)
        && source.chars().take(start).last() != Some('\u{200d}')
}

pub(super) fn wire(source: &str, prepared: &str, s: &Selection) -> Result<String, &'static str> {
    if prepared != source.trim() { return Err("unmapped_text"); }
    if source.len() > 64 * 1024 || s.start.checked_add(1) != Some(s.end) || s.literal.chars().count() != 1
        || !source.chars().nth(s.start).is_some_and(|c| han(c) && s.literal.starts_with(c))
        || !whole_occurrence(source, s.start)
        || source.contains(['<','>','|','[',']','{','}'])
    {
        return Err("invalid_occurrence");
    }
    let Some((tone, syllable)) = s.pinyin.as_bytes().split_last() else { return Err("invalid_pinyin") };
    if !(b'1'..=b'5').contains(tone) || syllable.is_empty() || !syllable.iter().all(u8::is_ascii_lowercase) {
        return Err("invalid_pinyin");
    }
    // The public offsets belong to the original document; CORE takes two identical strings.
    let leading = source[..source.len() - source.trim_start().len()].chars().count();
    let start = s.start.checked_sub(leading).ok_or("invalid_occurrence")?;
    let tagged = drama3::mandarin_wire(source.trim(), prepared, start, start + 1, &s.literal, &s.pinyin)
        .ok_or("invalid_pinyin")?;
    let before: String = prepared.chars().take(start).collect();
    let after: String = prepared.chars().skip(start + 1).collect();
    if tagged != format!("{before}<|phoneme_start|>{}<|phoneme_end|>{after}", s.pinyin) {
        return Err("invalid_pinyin");
    }
    Ok(tagged)
}

pub(super) fn reference(paths: &jobs::SpeechPaths, take: &project::Take) -> Result<Value, &'static str> {
    let Some(project::TakeOrigin::Rendered {
        voice: project::VoiceOrigin::Library { audio_revision, reference_revision, .. },
        engine, language: Some(language), ..
    }) = &take.origin else { return Err("missing_contract") };
    let voice = crate::voices::VoiceGeneration::read(&paths.voices_dir, &take.voice)
        .map_err(|_| "invalid_source")?.ok_or("missing_source")?;
    if engine != DRAMA_TTS || language != "zh" || voice.revision() != audio_revision
        || take.spoken_lang.as_deref().is_some_and(|lang| lang != "zh")
        || take.spoken_text.as_deref().is_some_and(|text| text.trim() != take.text.trim())
    {
        return Err("stale_take");
    }
    let limit = jobs::ref_limit(&paths.models_root);
    let input = voice.render(&paths.voices_dir, &take.voice, limit, take.n).map_err(|_| "invalid_source")?;
    let (_, text) = input.piece();
    if input.piece_revision() != reference_revision || text.as_deref().is_none_or(|s| s.trim().is_empty()) {
        return Err("stale_take");
    }
    Ok(json!({"generation":voice.signature(),"revision":reference_revision,"text":text,"limit":limit}))
}

#[cfg(not(windows))]
pub(super) fn build(_: &jobs::SpeechPaths) -> Result<Value, String> {
    Err("missing_contract".into())
}

#[cfg(windows)]
pub(super) fn build(paths: &jobs::SpeechPaths) -> Result<Value, String> {
    let component = speech_setup::manifest().into_iter().find(|c| c.id == DRAMA_TTS).ok_or("missing_contract")?;
    let runtime = speech_setup::availability_at(&paths.repo_root, &paths.models_root, &component)
        .drama_runtime.ok_or("missing_contract")?;
    if runtime.state != speech_setup::DramaState::Confirmed || !runtime.zh_pinyin {
        return Err("missing_contract".into());
    }
    let version = runtime.current_version.filter(|v| !v.is_empty()).ok_or("missing_contract")?;
    Ok(json!({"transport":METHOD,"version":version}))
}

pub(super) fn plan(mut snapshot: Value, prepared: &str, s: Selection, rev: u64, build: Value) -> Result<Value, &'static str> {
    let source = snapshot["source"].as_str().ok_or("missing_source")?;
    let tagged = wire(source, prepared, &s)?;
    let lexical = hint(&source.chars().collect::<Vec<_>>(), s.start);
    snapshot["rev"] = json!(rev);
    snapshot["selection"] = json!(s);
    snapshot["lexical_hint"] = json!(lexical);
    snapshot["method"] = json!(METHOD);
    snapshot["engine_text"] = json!(tagged);
    snapshot["build"] = build;
    Ok(snapshot)
}

pub(super) fn reply(
    selection: Option<super::Selection>, source: Result<(String, Value), &'static str>, mut reply: Value,
    plans: Plans, window: String, paths: &jobs::SpeechPaths, book: &project::SpeechProject,
    block: &project::Block, rev: u64,
) -> Result<Value, String> {
    let checked = source.and_then(|(prepared, snapshot)| {
        if book.settings.drama_ipa_mode.is_some() { return Err("missing_contract"); }
        let build = plans.1.build(paths, book, block).map_err(|_| "missing_contract")?;
        if build["transport"] != METHOD || build["version"].as_str().is_none_or(str::is_empty) {
            return Err("missing_contract");
        }
        Ok((prepared, snapshot, build))
    });
    reply["method"] = json!(METHOD);
    if let Some(selection) = selection {
        let super::Selection::Mandarin(s) = selection else { return Err("invalid_occurrence".into()) };
        let (prepared, snapshot, build) = checked?;
        let snapshot = plan(snapshot, &prepared, s, rev, build)?;
        reply["engine_text"] = snapshot["engine_text"].clone();
        reply["lexical_hint"] = snapshot["lexical_hint"].clone();
        reply["preview_token"] = json!(plans.issue(window, snapshot)?.to_string());
    } else {
        let reason = checked.err();
        let chars: Vec<_> = block.text.chars().collect();
        let mut words = Vec::new();
        for (i, &c) in chars.iter().enumerate() {
            if !han(c) { continue; }
            let invalid = !whole_occurrence(&block.text, i);
            words.push(json!({"start":i,"end":i+1,"literal":c,"lexical_hint":hint(&chars,i),
                "reason":if invalid { Some("invalid_grapheme") } else { reason }}));
        }
        reply["reason"] = json!(reason);
        reply["words"] = json!(words);
    }
    Ok(reply)
}

#[test]
fn occurrences_and_tones() {
    let text = "我到银行看他行走。";
    let chars: Vec<_> = text.chars().collect();
    assert_eq!(hint(&chars, 3), Some("hang2"));
    assert_eq!(hint(&chars, 6), Some("xing2"));
    assert_eq!(hint(&['银','行','走'], 1), None);
    let mut s = Selection { start:6, end:7, literal:"行".into(), pinyin:"xing2".into() };
    assert_eq!(wire(text, text, &s).unwrap(), "我到银行看他<|phoneme_start|>xing2<|phoneme_end|>走。");
    let quoted = "  “𠀀银”行走 ";
    assert_eq!(wire(quoted, quoted.trim(), &s).unwrap(), "“𠀀银”<|phoneme_start|>xing2<|phoneme_end|>走");
    let joined = "我到银行看\u{200d}行走。";
    assert_eq!(wire(joined, joined, &s), Err("invalid_occurrence"));
    assert!(wire(quoted, quoted, &s).is_err());
    for tail in ["\u{fe00}", "\u{301}", "\u{200d}", "\u{e0100}"] {
        let split = format!("我到银行看他行{tail}走。");
        assert!(wire(&split, &split, &s).is_err());
    }
    for bad in ["xing0","xíng","XING2","xing2zou3","zz2","xing2 "] {
        s.pinyin = bad.into();
        assert!(wire(text, text, &s).is_err());
    }
}
