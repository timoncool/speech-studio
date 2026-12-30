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

fn hint(source: &str, chars: &[char], i: usize) -> Option<&'static str> {
    let target = *chars.get(i)?;
    let left = match (chars[..i].last().copied(), target) {
        (Some('银' | '銀'), '行') => Some("hang2"),
        (Some('音'), '乐' | '樂') => Some("yue4"),
        (Some('快'), '乐' | '樂') => Some("le4"),
        (Some('睡'), '觉' | '覺') => Some("jiao4"),
        (Some('为' | '為' | '爲'), '了') => Some("le5"),
        _ => None,
    };
    let right = match (target, chars.get(i + 1).copied()) {
        ('行', Some('走')) => Some("xing2"),
        ('重', Some('庆' | '慶')) => Some("chong2"),
        ('重', Some('要')) => Some("zhong4"),
        ('长' | '長', Some('大')) => Some("zhang3"),
        ('长' | '長', Some('度')) => Some("chang2"),
        ('还', Some('书')) | ('還', Some('書')) => Some("huan2"),
        ('还' | '還', Some('是')) => Some("hai2"),
        ('觉' | '覺', Some('得')) => Some("jue2"),
        ('了', Some('解')) => Some("liao3"),
        _ => None,
    };
    let (reading, neighbor) = match (left, right) {
        (Some(reading), None) => (reading, i - 1),
        (None, Some(reading)) => (reading, i + 1),
        _ => return None,
    };
    if whole_occurrence(source, i) && whole_occurrence(source, neighbor) {
        Some(reading)
    } else {
        None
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
    let version = crate::engines::drama_abi::mandarin_version(&paths.repo_root, &paths.models_root)
        .map_err(|_| "missing_contract")?;
    Ok(json!({"transport":METHOD,"version":version}))
}

pub(super) fn plan(mut snapshot: Value, prepared: &str, s: Selection, rev: u64, build: Value) -> Result<Value, &'static str> {
    let source = snapshot["source"].as_str().ok_or("missing_source")?;
    let tagged = wire(source, prepared, &s)?;
    let lexical = hint(source, &source.chars().collect::<Vec<_>>(), s.start);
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
            words.push(json!({"start":i,"end":i+1,"literal":c,"lexical_hint":hint(&block.text,&chars,i),
                "reason":if invalid { Some("invalid_grapheme") } else { reason }}));
        }
        reply["reason"] = json!(reason);
        reply["words"] = json!(words);
    }
    Ok(reply)
}

#[test]
fn contextual_readings_pass_native_wire_per_occurrence() {
    for (source, first, second) in [
        ("𠀀银行，行走", (2, "hang2"), (4, "xing2")),
        ("𠀀銀行，行走", (2, "hang2"), (4, "xing2")),
        ("𠀀重庆，重要", (1, "chong2"), (4, "zhong4")),
        ("𠀀重慶，重要", (1, "chong2"), (4, "zhong4")),
        ("𠀀音乐，快乐", (2, "yue4"), (5, "le4")),
        ("𠀀音樂，快樂", (2, "yue4"), (5, "le4")),
        ("𠀀长大，长度", (1, "zhang3"), (4, "chang2")),
        ("𠀀長大，長度", (1, "zhang3"), (4, "chang2")),
        ("𠀀还书，还是", (1, "huan2"), (4, "hai2")),
        ("𠀀還書，還是", (1, "huan2"), (4, "hai2")),
        ("𠀀睡觉，觉得", (2, "jiao4"), (4, "jue2")),
        ("𠀀睡覺，覺得", (2, "jiao4"), (4, "jue2")),
        ("𠀀了解，为了", (1, "liao3"), (5, "le5")),
        ("𠀀了解，為了", (1, "liao3"), (5, "le5")),
        ("𠀀了解，爲了", (1, "liao3"), (5, "le5")),
    ] {
        let chars: Vec<_> = source.chars().collect();
        for (start, reading) in [first, second] {
            assert_eq!(hint(source, &chars, start), Some(reading), "{source} at {start}");
            let selection = Selection {
                start, end: start + 1, literal: chars[start].to_string(), pinyin: reading.into(),
            };
            let tagged = wire(source, source, &selection).unwrap();
            let preview = plan(json!({"source":source}), source, selection, 1, Value::Null).unwrap();
            assert_eq!(preview["lexical_hint"], reading);
            assert_eq!(preview["engine_text"], tagged);
        }
    }
}

#[test]
fn context_requires_unambiguous_whole_neighbors() {
    for (source, start) in [
        ("行", 0), ("行走", usize::MAX), ("银行", 2), ("銀，行", 2), ("重 要", 0),
        ("銀行走", 1), ("睡觉得", 1), ("為了解", 1),
        ("银行\u{fe00}", 1), ("\u{200d}行走", 1), ("\u{200d}音乐", 2),
        ("重要\u{301}", 0), ("長度\u{e0100}", 0), ("睡\u{301}觉", 2),
    ] {
        assert_eq!(hint(source, &source.chars().collect::<Vec<_>>(), start), None, "{source}");
    }
}

#[test]
fn preview_keeps_requested_reading_over_hint() {
    let source = " 𠀀行走，銀行 ";
    let mut selection = Selection { start: 6, end: 7, literal: "行".into(), pinyin: "xing6".into() };
    assert_eq!(wire(source, source.trim(), &selection), Err("invalid_pinyin"));
    selection.pinyin = "xing2".into();
    let preview = plan(json!({"source":source}), source.trim(), selection, 1, Value::Null).unwrap();
    assert_eq!(preview["lexical_hint"], "hang2");
    assert_eq!(preview["selection"], json!({"start":6,"end":7,"literal":"行","pinyin":"xing2"}));
    assert_eq!(preview["engine_text"], "𠀀行走，銀<|phoneme_start|>xing2<|phoneme_end|>");
}

#[test]
fn occurrences_and_tones() {
    let text = "我到银行看他行走。";
    let chars: Vec<_> = text.chars().collect();
    assert_eq!(hint(text, &chars, 3), Some("hang2"));
    assert_eq!(hint(text, &chars, 6), Some("xing2"));
    assert_eq!(hint("银行走", &['银','行','走'], 1), None);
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
