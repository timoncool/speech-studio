//! Проект Listening: запись (`source.<ext>` в папке проекта) и её транскрипт — строки со спикером и таймкодами, слова
//! с таймкодами и пометкой «вырезать». Тот же `project.json` и те же ревизии, что у проекта Speech; вид — `listening`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const KIND: &str = "listening";
pub const MAX_SPEAKERS: u8 = 8;
const MEDIA: &[&str] = &["wav", "flac", "mp3", "m4a", "aac", "ogg", "opus", "wma", "mp4", "mkv", "webm", "mov", "avi", "m4v"];

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Word {
    pub text: String,
    pub start: f64,
    pub end: f64,
    /// Отмечено к удалению при монтаже по тексту.
    pub cut: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SpeakerMarkKind {
    Together,
    Uncertain,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpeakerMark {
    pub generation: u64,
    pub line_id: String,
    pub word_index: usize,
    pub start: f64,
    pub end: f64,
    pub kind: SpeakerMarkKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_speaker: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Line {
    pub id: String,
    pub start: f64,
    pub end: f64,
    /// Ключ спикера в `speakers` проекта.
    pub speaker: String,
    pub text: String,
    pub words: Vec<Word>,
    /// Таймкоды слов разложены по длине слов внутри фразы: распознаватель дал только фразу (облако, субтитры).
    pub approx: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timing: Option<super::model_routes::Timing>,
    /// Похоже на галлюцинацию распознавателя: `wordless`, `bracketed`, `credit`, `known_phrase`…
    pub flag: Option<String>,
    /// Чем проверялся голос на интервале: `vocals`, `diarization`, `mix`.
    pub evidence: Option<String>,
    /// Скрыта фильтром или пользователем: не идёт в экспорт и в Speech, возвращается одним щелчком.
    pub hidden: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// `""` — распознаватель из настроек студии; `tinyasr`, `parakeet`, `whisper`, `openrouter`, `fal`.
    pub engine: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profiles: Option<super::model_routes::Profiles>,
    /// Модель OpenRouter; пусто — выбранная в «Облаке».
    pub cloud_model: String,
    pub lang: String,
    /// 0 — сколько услышит диаризация, 1 — без диаризации, 2–8 — ровно столько.
    pub speakers: u8,
    /// Отделить голос от музыки и шума перед распознаванием (Roformer).
    pub separate: bool,
    /// Скрывать галлюцинации распознавателя.
    pub filter: bool,
    /// Подсказка распознавателю: тема и термины записи. Уходит только в CrisperWhisper (текст контекста), вместе с
    /// написаниями из исправлений.
    pub prompt: String,
    /// Убрать шум (DPDFNet) перед распознаванием; `denoise_db` — предел подавления, 0 — без предела.
    pub denoise: bool,
    pub denoise_db: f64,
    /// Разметка речи Silero VAD: по ней длинная запись режется на куски для локального распознавателя.
    pub vad: crate::engines::vad::VadConfig,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { engine: String::new(), profiles: None, cloud_model: String::new(), lang: "auto".into(), speakers: 0, separate: false, filter: true, prompt: String::new(), denoise: false, denoise_db: DENOISE_DB, vad: crate::engines::vad::VadConfig::default() }
    }
}

/// Предел шумоподавления по умолчанию: речь остаётся живой, фон уходит заметно.
pub const DENOISE_DB: f64 = 18.0;

/// Подсказка CrisperWhisper: текст из настроек и, через запятую, верные написания из исправлений (без повторов).
pub fn whisper_prompt(project: &ListenProject) -> Option<String> {
    let mut terms: Vec<&str> = Vec::new();
    for f in &project.fixes {
        let say = f.say.trim();
        if !say.is_empty() && !terms.contains(&say) {
            terms.push(say);
        }
    }
    let text = project.settings.prompt.trim();
    let prompt = match (text.is_empty(), terms.is_empty()) {
        (_, true) => text.to_string(),
        (true, false) => terms.join(", "),
        (false, false) => format!("{text} {}", terms.join(", ")),
    };
    (!prompt.is_empty()).then_some(prompt)
}

/// «Как распознаватель коверкает термин» → термин; применяется к словам после распознавания.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Fix {
    pub heard: String,
    pub say: String,
}

/// Чем получен транскрипт.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Made {
    /// `parakeet`, `whisper:<модель>`, `openrouter:<модель>`, `subs`.
    pub by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_lang: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profiles: Option<super::model_routes::Profiles>,
    pub at: u64,
    pub lang: String,
    pub separated: bool,
    pub hidden: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DialogueTrack {
    pub lane: usize,
    pub file: String,
    pub frames: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DialoguePair {
    pub start: f64,
    pub end: f64,
    pub rate: u32,
    pub speakers: [Option<String>; 2],
    pub tracks: [DialogueTrack; 2],
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ListenProject {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dialogue_pair: Option<DialoguePair>,
    pub kind: String,
    pub version: u32,
    pub name: String,
    pub created: u64,
    /// Файл записи в папке проекта.
    pub source: String,
    /// Откуда запись: имя загруженного файла, ссылка или «микрофон».
    pub origin: String,
    pub duration: f64,
    pub settings: Settings,
    /// Ключ спикера → имя.
    pub speakers: BTreeMap<String, String>,
    pub lines: Vec<Line>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub speaker_marks: Vec<SpeakerMark>,
    /// Граница проекта для всей разметки: номера строк и поколений локальны.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub speaker_marks_pid: String,
    pub fixes: Vec<Fix>,
    /// Эталонный текст для проверки озвучки.
    pub reference: String,
    pub made: Option<Made>,
    #[serde(default)]
    pub recognition_generation: u64,
    /// Ключ инструмента агента «одним вызовом» (файл и его размер и время): повторный вызов находит этот проект.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key: String,
}

impl ListenProject {
    pub fn new(name: &str, source: &str, origin: &str) -> Self {
        ListenProject { kind: KIND.into(), version: 1, name: name.to_string(), created: crate::platform::time::unix_seconds(), source: source.to_string(), origin: origin.to_string(), ..Default::default() }
    }

    pub(super) fn validate_generation(&self) -> Result<(), String> {
        if self.recognition_generation > 9_007_199_254_740_991 {
            return Err("recognition_generation exceeds 9007199254740991".into());
        }
        Ok(())
    }

    pub(super) fn bind_marks(&mut self, pid: &str) -> Result<(), String> {
        if !self.speaker_marks_pid.is_empty() && self.speaker_marks_pid != pid {
            return Err(format!("{}: speaker_marks belong to another project", crate::app::PROJECT_CHANGED));
        }
        if self.speaker_marks.is_empty() {
            self.speaker_marks_pid.clear();
        } else {
            self.speaker_marks_pid = pid.into();
        }
        Ok(())
    }

    fn indexed_lines(&self) -> BTreeMap<&str, Option<&Line>> {
        let mut lines = BTreeMap::new();
        for line in &self.lines {
            lines.entry(line.id.as_str()).and_modify(|slot| *slot = None).or_insert(Some(line));
        }
        lines
    }

    pub(super) fn validate_marks(&self) -> Result<(), String> {
        if self.speaker_marks.is_empty() {
            return Ok(());
        }
        let mut targets = BTreeSet::new();
        let lines = self.indexed_lines();
        for mark in &self.speaker_marks {
            if mark.generation != self.recognition_generation {
                return Err(format!("{}: {}", crate::app::PROJECT_CHANGED, t!("listen-recognition-changed")));
            }
            let Some(Some(line)) = lines.get(mark.line_id.as_str()) else {
                return Err(format!("speaker_marks: missing or ambiguous line {}", mark.line_id));
            };
            if mark.line_id.trim().is_empty() || !targets.insert((&mark.line_id, mark.word_index)) {
                return Err("speaker_marks: empty line id or duplicate word".into());
            }
            let Some(word) = line.words.get(mark.word_index) else {
                return Err(format!("speaker_marks: invalid word index {}", mark.word_index));
            };
            if !mark.start.is_finite() || !mark.end.is_finite() || mark.start < 0.0 || mark.end <= mark.start
                || mark.start != word.start || mark.end != word.end || word.text.trim().is_empty()
                || (self.duration > 0.0 && mark.end > self.duration)
            {
                return Err(format!("speaker_marks: invalid word interval {}..{}", mark.start, mark.end));
            }
            if let Some(other) = &mark.other_speaker {
                if other.trim().is_empty() || other == &line.speaker || !self.speakers.contains_key(other) {
                    return Err("speaker_marks: expected a different registered speaker".into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn check_mark_targets(&self, old: &Self) -> Result<(), String> {
        if old.source != self.source || old.origin != self.origin || old.created != self.created
            || old.duration != self.duration || old.recognition_generation != self.recognition_generation
        {
            return Err(format!("{}: speaker_marks belong to another recording", crate::app::PROJECT_CHANGED));
        }
        let previous = old.indexed_lines();
        let current = self.indexed_lines();
        for mark in &self.speaker_marks {
            let id = mark.line_id.as_str();
            let Some(word) = previous.get(id).copied().flatten().and_then(|line| line.words.get(mark.word_index)) else {
                return Err("speaker_marks: missing or ambiguous saved target".into());
            };
            let Some(edited) = current.get(id).copied().flatten().and_then(|line| line.words.get(mark.word_index)) else {
                return Err("speaker_marks: missing or ambiguous edited target".into());
            };
            if word.text != edited.text || word.start != mark.start || word.end != mark.end {
                return Err("speaker_marks: target word changed".into());
            }
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_generation()?;
        self.validate_marks()?;
        let (s, v) = (&self.settings, &self.settings.vad);
        if let Some(profiles) = &s.profiles {
            profiles.validate()?;
        }
        if !(0.05..=0.95).contains(&v.threshold) || !(0.0..=0.5).contains(&v.hysteresis) {
            return Err(format!("speech threshold {} and hysteresis {} must be within 0.05..0.95 and 0..0.5", v.threshold, v.hysteresis));
        }
        if v.min_speech_ms > 5000 || v.min_silence_ms > 5000 || v.pad_ms > 1000 {
            return Err(format!("speech {} ms, silence {} ms, padding {} ms: at most 5000, 5000, 1000", v.min_speech_ms, v.min_silence_ms, v.pad_ms));
        }
        if !(0.0..=100.0).contains(&s.denoise_db) {
            return Err(format!("noise suppression limit {} dB is outside 0..100", s.denoise_db));
        }
        if self.kind != KIND {
            return Err(format!("kind {} is not {KIND}", self.kind));
        }
        if self.settings.speakers > MAX_SPEAKERS {
            return Err(format!("speakers {} is outside 0..{MAX_SPEAKERS}", self.settings.speakers));
        }
        if !matches!(self.settings.engine.as_str(), "" | "parakeet" | "nemotron" | "gigaam" | "whisper" | "tinyasr" | "openrouter" | "fal") {
            return Err(format!("engine {} is not one of tinyasr, parakeet, nemotron, gigaam, whisper, openrouter, fal", self.settings.engine));
        }
        if self.source.contains(['/', '\\']) || self.source.contains("..") {
            return Err(format!("source {} must be a file name in the project folder", self.source));
        }
        for l in &self.lines {
            if !(l.start.is_finite() && l.end.is_finite() && l.start >= 0.0 && l.end >= l.start) {
                return Err(format!("line {} has bad times {}..{}", l.id, l.start, l.end));
            }
        }
        Ok(())
    }

    /// Имя спикера для показа и экспорта.
    pub fn speaker_name(&self, key: &str) -> String {
        self.speakers.get(key).cloned().unwrap_or_else(|| key.to_string())
    }

    /// Строки, которые идут в экспорт и в Speech.
    pub fn shown(&self) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(|l| !l.hidden && !l.text.trim().is_empty())
    }

    /// Who speaks how much, over the lines that are shown: each speaker's talk time and its share of all talk, lines,
    /// words, pace in words a minute and longest stretch without another speaker, the most talkative first.
    pub fn speaker_stats(&self) -> serde_json::Value {
        #[derive(Default)]
        struct Tally {
            secs: f64,
            lines: usize,
            words: usize,
            longest: f64,
        }
        let mut tally: BTreeMap<String, Tally> = BTreeMap::new();
        let mut run: Option<(String, f64, f64)> = None;
        let close = |run: &Option<(String, f64, f64)>, tally: &mut BTreeMap<String, Tally>| {
            if let Some((who, a, z)) = run {
                let t = tally.entry(who.clone()).or_default();
                t.longest = t.longest.max(z - a);
            }
        };
        for l in self.shown() {
            let t = tally.entry(l.speaker.clone()).or_default();
            t.secs += (l.end - l.start).max(0.0);
            t.lines += 1;
            t.words += l.text.split_whitespace().count();
            match &mut run {
                Some((who, _, z)) if *who == l.speaker => *z = l.end,
                _ => {
                    close(&run, &mut tally);
                    run = Some((l.speaker.clone(), l.start, l.end));
                }
            }
        }
        close(&run, &mut tally);
        let talk: f64 = tally.values().map(|t| t.secs).sum();
        let mut rows: Vec<serde_json::Value> = tally
            .iter()
            .map(|(key, t)| {
                serde_json::json!({
                    "speaker": key, "name": self.speaker_name(key), "seconds": (t.secs * 10.0).round() / 10.0,
                    "share": if talk > 0.0 { (t.secs / talk * 1000.0).round() / 10.0 } else { 0.0 },
                    "lines": t.lines, "words": t.words,
                    "wpm": if t.secs > 0.0 { (t.words as f64 / (t.secs / 60.0)).round() } else { 0.0 },
                    "longest": (t.longest * 10.0).round() / 10.0,
                })
            })
            .collect();
        rows.sort_by(|a, b| b["seconds"].as_f64().partial_cmp(&a["seconds"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
        serde_json::json!({ "talk_seconds": (talk * 10.0).round() / 10.0, "duration": self.duration, "speakers": rows })
    }

    /// Отрезки записи, отмеченные к удалению. Подряд идущие вырезанные слова сливаются вместе с тишиной между ними;
    /// граница отрезка — середина паузы до соседнего оставленного слова: метки слов у распознавателя неточны на
    /// десятки миллисекунд, а рез по середине паузы не оставляет хвостов и не съедает соседей.
    pub fn cut_ranges(&self) -> Vec<(f64, f64)> {
        let mut words: Vec<&Word> = self.lines.iter().filter(|l| !l.hidden).flat_map(|l| l.words.iter()).collect();
        words.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut out: Vec<(f64, f64)> = Vec::new();
        let mut i = 0;
        while i < words.len() {
            if !words[i].cut {
                i += 1;
                continue;
            }
            let first = i;
            while i + 1 < words.len() && words[i + 1].cut {
                i += 1;
            }
            let (a, b) = (words[first].start, words[i].end);
            let a = if first > 0 { (words[first - 1].end.min(a) + a) / 2.0 } else { a };
            let b = if i + 1 < words.len() { (b + words[i + 1].start.max(b)) / 2.0 } else { b };
            out.push((a, b));
            i += 1;
        }
        merge_ranges(out)
    }
}

pub fn merge_ranges(mut ranges: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    ranges.retain(|(a, b)| b > a);
    ranges.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (a, b) in ranges {
        match out.last_mut() {
            Some(last) if a <= last.1 + 0.02 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Что остаётся после вырезания `cuts` из записи длиной `total`.
pub fn keep_ranges(cuts: &[(f64, f64)], total: f64) -> Vec<(f64, f64)> {
    let mut keep = Vec::new();
    let mut at = 0.0;
    for &(a, b) in cuts {
        if a > at {
            keep.push((at, a.min(total)));
        }
        at = at.max(b);
    }
    if total > at {
        keep.push((at, total));
    }
    keep.retain(|(a, b)| b - a > 0.001);
    keep
}

/// Время исходной записи → время смонтированной (без вырезанного); внутри вырезанного — его начало.
pub fn remap(t: f64, cuts: &[(f64, f64)]) -> f64 {
    let mut removed = 0.0;
    for &(a, b) in cuts {
        if t >= b {
            removed += b - a;
        } else if t > a {
            return a - removed;
        } else {
            break;
        }
    }
    t - removed
}

pub fn is_media(name: &str) -> bool {
    Path::new(name).extension().and_then(|e| e.to_str()).is_some_and(|e| MEDIA.contains(&e.to_ascii_lowercase().as_str()))
}

/// Строки из субтитров: спикеры из меток субтитров, иначе один; слова — по длине внутри реплики.
pub fn from_cues(cues: &[crate::text::subimport::Cue], speakers: &mut BTreeMap<String, String>) -> Vec<Line> {
    cues.iter()
        .enumerate()
        .map(|(i, c)| {
            let name = c.speaker.clone().unwrap_or_default();
            let key = match speakers.iter().find(|(_, v)| **v == name && !name.is_empty()) {
                Some((k, _)) => k.clone(),
                None if name.is_empty() && speakers.contains_key("0") => "0".to_string(),
                None => {
                    let k = speakers.len().to_string();
                    speakers.insert(k.clone(), if name.is_empty() { t!("listen-speaker-n", n = (speakers.len() + 1) as i64) } else { name });
                    k
                }
            };
            Line { id: format!("l{i}"), start: c.start, end: c.end, speaker: key, words: spread_words(&c.text, c.start, c.end), text: c.text.clone(), approx: true, ..Default::default() }
        })
        .collect()
}

/// Слова фразы с таймкодами пропорционально числу букв — когда распознаватель дал только фразу.
pub fn spread_words(text: &str, start: f64, end: f64) -> Vec<Word> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let weight = |w: &str| w.chars().filter(|c| c.is_alphanumeric()).count().max(1) as f64;
    let total: f64 = words.iter().map(|w| weight(w)).sum();
    let span = (end - start).max(0.0);
    let mut at = start;
    words
        .iter()
        .map(|w| {
            let len = if total > 0.0 { span * weight(w) / total } else { 0.0 };
            let word = Word { text: (*w).to_string(), start: at, end: at + len, cut: false };
            at += len;
            word
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whisper_prompt_joins_the_hint_and_the_corrected_spellings_once() {
        let mut p = ListenProject::default();
        assert_eq!(whisper_prompt(&p), None);
        p.fixes = vec![Fix { heard: "гит хаб".into(), say: "GitHub".into() }, Fix { heard: "гитхаб".into(), say: "GitHub".into() }, Fix { heard: "ку вен".into(), say: "Qwen".into() }];
        assert_eq!(whisper_prompt(&p).as_deref(), Some("GitHub, Qwen"));
        p.settings.prompt = " Подкаст о нейросетях. ".into();
        assert_eq!(whisper_prompt(&p).as_deref(), Some("Подкаст о нейросетях. GitHub, Qwen"));
    }

    fn w(text: &str, start: f64, end: f64, cut: bool) -> Word {
        Word { text: text.into(), start, end, cut }
    }

    #[test]
    fn speaker_marks_require_one_exact_word_and_a_distinct_known_neighbour() {
        let mut project = ListenProject::new("test", "source.wav", "");
        project.speakers = [("a".into(), "Анна".into()), ("b".into(), "Lee".into())].into();
        project.lines.push(Line { id: "l0".into(), speaker: "a".into(), end: 0.5,
            words: vec![w("да", 0.0, 0.25, false), w("да", 0.25, 0.5, false)], ..Default::default() });
        let mut doc = json!(project);
        assert!(doc.get("speaker_marks").is_none());
        let mark = json!({"line_id":"l0","generation":0,"word_index":1,"start":0.25,"end":0.5,
            "kind":"together","other_speaker":"b"});
        doc["speaker_marks"] = json!([mark]);
        let valid: ListenProject = serde_json::from_value(doc.clone()).unwrap();
        valid.validate().unwrap();
        assert_eq!(json!(valid), doc);
        for (field, value) in [
            ("generation", json!(1)), ("word_index", json!(0)), ("word_index", json!(2)),
            ("line_id", json!("other")), ("line_id", json!("")), ("start", json!(-1)),
            ("end", json!(0.25)), ("end", json!(0.500001)), ("other_speaker", json!("a")),
            ("other_speaker", json!("unknown")), ("other_speaker", json!("")),
        ] {
            let mut bad = doc.clone();
            bad["speaker_marks"][0][field] = value;
            assert!(serde_json::from_value::<ListenProject>(bad).unwrap().validate().is_err(), "{field}");
        }
        for bad in [Value::Null, json!({}), json!([{}]), json!([{"kind":"uncertain"}])] {
            doc["speaker_marks"] = bad;
            assert!(serde_json::from_value::<ListenProject>(doc.clone()).is_err());
        }
        for (field, value) in [("kind", json!("speaker")), ("text", json!("да")), ("word_index", json!(-1))] {
            doc["speaker_marks"] = json!([mark]);
            doc["speaker_marks"][0][field] = value;
            assert!(serde_json::from_value::<ListenProject>(doc.clone()).is_err());
        }
        let mut bad = valid.clone();
        bad.speaker_marks.push(valid.speaker_marks[0].clone());
        assert!(bad.validate().is_err());
        bad = valid.clone();
        bad.lines.push(valid.lines[0].clone());
        assert!(bad.validate().is_err());
        for end in [f64::NAN, f64::INFINITY, 0.25] {
            bad = valid.clone();
            bad.lines[0].words[1].end = end;
            bad.speaker_marks[0].end = end;
            assert!(bad.validate().is_err());
        }
    }

    #[test]
    fn cut_words_merge_into_ranges_and_times_shift_after_them() {
        let mut p = ListenProject::new("t", "source.wav", "");
        p.lines.push(Line { words: vec![w("a", 0.0, 0.5, false), w("b", 0.6, 1.0, true), w("c", 1.1, 1.5, true), w("d", 1.6, 2.0, false)], ..Default::default() });
        p.lines.push(Line { words: vec![w("e", 3.0, 3.5, true)], ..Default::default() });
        let cuts = p.cut_ranges();
        let near = |x: f64, y: f64| (x - y).abs() < 1e-9;
        assert_eq!(cuts.len(), 2);
        assert!(near(cuts[0].0, 0.55) && near(cuts[0].1, 1.55), "cuts go to the middle of the pauses around: {cuts:?}");
        assert!(near(cuts[1].0, 2.5) && near(cuts[1].1, 3.5), "the last word has no pause after it: {cuts:?}");
        let keep = keep_ranges(&cuts, 5.0);
        assert!(keep.len() == 3 && near(keep[1].0, 1.55) && near(keep[2].1, 5.0), "{keep:?}");
        assert!(near(remap(1.6, &cuts), 0.6));
        assert!(near(remap(4.0, &cuts), 2.0));
        assert!(near(remap(1.0, &cuts), 0.55), "inside a cut lands at its start");
    }

    #[test]
    fn spread_words_cover_the_phrase_by_letters() {
        let words = spread_words("ab abcd", 1.0, 4.0);
        assert_eq!(words.len(), 2);
        assert!((words[0].end - 2.0).abs() < 1e-9 && (words[1].end - 4.0).abs() < 1e-9);
    }

    #[test]
    fn speaker_stats_count_talk_share_pace_and_the_longest_stretch() {
        let mut p = ListenProject::default();
        p.speakers.insert("0".into(), "Анна".into());
        let line = |who: &str, a: f64, z: f64, text: &str| Line { speaker: who.into(), start: a, end: z, text: text.into(), ..Default::default() };
        p.lines = vec![line("0", 0.0, 6.0, "раз два три четыре пять шесть"), line("0", 6.0, 12.0, "семь восемь девять десять"), line("1", 12.0, 15.0, "да да да"), line("0", 15.0, 18.0, "ну")];
        p.lines.push(Line { hidden: true, ..line("1", 18.0, 30.0, "скрытая строка не считается") });
        let s = p.speaker_stats();
        assert_eq!(s["talk_seconds"], 18.0);
        let anna = &s["speakers"][0];
        assert_eq!((anna["name"].as_str(), anna["seconds"].as_f64(), anna["lines"].as_u64(), anna["words"].as_u64()), (Some("Анна"), Some(15.0), Some(3), Some(11)));
        assert_eq!(anna["share"], 83.3);
        assert_eq!(anna["wpm"], 44.0);
        assert_eq!(anna["longest"], 12.0);
        assert_eq!(s["speakers"][1]["name"], "1");
    }
}

/// Карточка проекта Listening для списка проектов.
pub fn summary(project: &ListenProject) -> Value {
    json!({
        "name": project.name,
        "created": project.created,
        "duration": project.duration,
        "lines": project.shown().count(),
        "speakers": project.speakers.len(),
        "transcribed": project.made.is_some(),
    })
}
