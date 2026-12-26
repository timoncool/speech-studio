//! Импорт SRT, VTT и SSA/ASS: непустые реплики в порядке начала, с исходными границами и именами.

/// Одна реплика субтитров: время в секундах + текст (уже без разметки).
#[derive(Debug, Clone)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// Говорящий из ASS Name/Actor или голосовой метки VTT.
    pub speaker: Option<String>,
}

/// Распарсить содержимое файла субтитров. Формат — по расширению (srt | vtt | ass | ssa).
/// Неизвестное расширение пробуем как SRT (самый частый), при неудаче — как ASS.
pub fn parse(content: &str, ext: &str) -> Vec<Cue> {
    let normalized = content.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let content = normalized.as_str();
    let e = ext.to_ascii_lowercase();
    let cues = match e.as_str() {
        "ass" | "ssa" => parse_ass(content),
        _ => parse_srt(content),
    };
    // Fallback: SRT-парсер ничего не дал, но текст похож на ASS.
    if cues.is_empty() && e != "ass" && e != "ssa" && content.contains("[Events]") {
        return finalize(parse_ass(content));
    }
    finalize(cues)
}

/// Отсортировать по времени, отфильтровать пустые/нулевые. Общий хвост для обоих форматов.
fn finalize(mut cues: Vec<Cue>) -> Vec<Cue> {
    cues.retain(|c| c.end > c.start && !c.text.trim().is_empty());
    cues.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    cues
}

// ─── SRT ─────────────────────────────────────────────────────────────────────
// Блок: [индекс] / "HH:MM:SS,mmm --> HH:MM:SS,mmm[ настройки]" / текст(ы).
// BOM и \r терпим; индекс необязателен (некоторые редакторы его опускают).
fn parse_srt(content: &str) -> Vec<Cue> {
    let mut out = Vec::new();
    let lines: Vec<_> = content.lines().collect();
    for lines in lines.split(|line| line.trim().is_empty()) {
        // Строка тайминга — первая, содержащая "-->" (пропускаем ведущий числовой индекс).
        let ti = match lines.iter().position(|l| l.contains("-->")) {
            Some(i) => i,
            None => continue,
        };
        let (start, end) = match parse_time_range(lines[ti], srt_ts) {
            Some(v) => v,
            None => continue,
        };
        let body = lines[ti + 1..].join(" ").trim().to_string();
        if body.is_empty() {
            continue;
        }
        let speaker = VTT_VOICE.captures_iter(&body).find_map(|c| {
            let name = c[1].trim();
            (!name.is_empty()).then(|| name.to_string())
        });
        out.push(Cue { start, end, text: strip_markup(&body), speaker });
    }
    out
}

static VTT_VOICE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"<v(?:\.[^\s.>]+)*\s+([^>]+)>").expect("vtt voice"));

/// "HH:MM:SS,mmm" -> секунды. Терпим '.' вместо ',' (иногда встречается).
fn srt_ts(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let (hms, frac) = match s.split_once('.') {
        Some((a, b)) => (a, b),
        None => (s.as_str(), "0"),
    };
    let parts: Vec<&str> = hms.split(':').collect();
    let (h, m, sec) = match parts.as_slice() {
        [h, m, s] => (h.parse::<f64>().ok()?, m.parse::<f64>().ok()?, s.parse::<f64>().ok()?),
        [m, s] => (0.0, m.parse::<f64>().ok()?, s.parse::<f64>().ok()?),
        _ => return None,
    };
    let ms = format!("0.{frac}").parse::<f64>().unwrap_or(0.0);
    Some(h * 3600.0 + m * 60.0 + sec + ms)
}

// ─── SSA / ASS ───────────────────────────────────────────────────────────────
// Секция [Events]; строка Format: задаёт порядок полей; строки Dialogue: — реплики.
// Текст — ПОСЛЕДНЕЕ поле (может содержать запятые), поэтому режем на N-1 частей.
fn parse_ass(content: &str) -> Vec<Cue> {
    let mut in_events = false;
    let mut fmt: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for line in content.lines() {
        let lt = line.trim();
        if lt.starts_with('[') && lt.ends_with(']') {
            in_events = lt.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(rest) = lt.strip_prefix("Format:") {
            fmt = rest.split(',').map(|s| s.trim().to_ascii_lowercase()).collect();
            continue;
        }
        let rest = match lt.strip_prefix("Dialogue:") {
            Some(r) => r,
            None => continue,
        };
        // Дефолтный порядок ASS, если Format не встретился.
        if fmt.is_empty() {
            fmt = ["layer", "start", "end", "style", "name", "marginl", "marginr", "marginv", "effect", "text"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        }
        let i_start = fmt.iter().position(|f| f == "start");
        let i_end = fmt.iter().position(|f| f == "end");
        let i_text = fmt.iter().position(|f| f == "text").unwrap_or(fmt.len() - 1);
        // splitn на кол-во полей: последнее поле (text) забирает весь хвост с запятыми.
        let cols: Vec<&str> = rest.splitn(fmt.len(), ',').collect();
        let get = |idx: Option<usize>| idx.and_then(|i| cols.get(i)).map(|s| s.trim());
        let (s, e) = match (get(i_start), get(i_end)) {
            (Some(a), Some(b)) => (a, b),
            _ => continue,
        };
        let (start, end) = match (ass_ts(s), ass_ts(e)) {
            (Some(a), Some(b)) => (a, b),
            _ => continue,
        };
        let body = cols.get(i_text).copied().unwrap_or("");
        let speaker = ["name", "actor"].into_iter()
            .find_map(|field| get(fmt.iter().position(|f| f == field)).filter(|s| !s.is_empty()))
            .map(str::to_string);
        out.push(Cue { start, end, text: strip_markup(body), speaker });
    }
    out
}

/// "H:MM:SS.cc" (ASS) -> секунды. Сотые доли (2 знака).
fn ass_ts(s: &str) -> Option<f64> {
    srt_ts(s) // тот же разбор H:M:S.frac; ',' уже не встречается, '.' поддержан
}

/// "HH:MM:SS --> HH:MM:SS" -> (начало, конец). Хвост после времени конца (SRT-настройки) отбрасываем.
fn parse_time_range(line: &str, ts: fn(&str) -> Option<f64>) -> Option<(f64, f64)> {
    let (a, b) = line.split_once("-->")?;
    let b = b.split_whitespace().next().unwrap_or(b.trim());
    Some((ts(a)?, ts(b)?))
}

/// Убрать разметку: ASS override-теги {\...}, переводы строк \N \n \h, HTML-теги <i>/<b>.
/// Схлопнуть пробелы. Порт того, что делает большинство саб-парсеров перед показом текста.
fn strip_markup(s: &str) -> String {
    let mut r = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => {
                // пропустить до закрывающей '}' (ASS override block)
                for n in chars.by_ref() {
                    if n == '}' {
                        break;
                    }
                }
            }
            '\\' => {
                // \N \n -> перевод строки; \h -> пробел; иначе игнор символа
                match chars.peek() {
                    Some('N') | Some('n') => {
                        chars.next();
                        r.push(' ');
                    }
                    Some('h') => {
                        chars.next();
                        r.push(' ');
                    }
                    _ => {}
                }
            }
            '<' => {
                // HTML-тег <i>,<b>,<font ...> — пропустить до '>'
                let mut closed = false;
                for n in chars.by_ref() {
                    if n == '>' {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    r.push('<');
                }
            }
            _ => r.push(c),
        }
    }
    r.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cue_boundaries_survive_bom_and_whitespace_separators() {
        for newline in ["\n", "\r", "\r\n"] {
            let srt = "\u{feff}00:00:00,000 --> 00:00:01,125\nПервая\nстрока\n \u{a0}\t\n2\n00:00:01,000 --> 00:00:03,250\nВторая";
            let cues = parse(&srt.replace('\n', newline), "srt");
            assert_eq!(cues.len(), 2);
            assert_eq!((cues[0].start, cues[0].end, cues[0].text.as_str()), (0.0, 1.125, "Первая строка"));
            assert_eq!((cues[1].start, cues[1].end, cues[1].text.as_str()), (1.0, 3.25, "Вторая"));
        }
    }

    #[test]
    fn vtt_voice_classes_are_not_part_of_the_name_and_turns_share_one_span() {
        let vtt = "\u{feff}WEBVTT\r\r00:00.125 --> 00:02.500 align:start\r<v   ><v.left-side.red  Анна >Раз!</v>\r<v.right Борис>Два!</v>\r\u{a0}\r00:04.000 --> 00:05.000\r<c.red>Три!</c>";
        let cues = parse(vtt, "vtt");
        assert_eq!(cues.len(), 2);
        assert_eq!((cues[0].start, cues[0].end), (0.125, 2.5));
        assert_eq!((cues[0].speaker.as_deref(), cues[0].text.as_str()), (Some("Анна"), "Раз! Два!"));
        assert_eq!((cues[1].speaker.as_deref(), cues[1].text.as_str()), (None, "Три!"));
    }

    #[test]
    fn ass_and_ssa_prefer_name_then_actor_never_style() {
        let source = concat!(
            "\u{feff}[Events]\rFormat: Start, End, Style, Actor, Name, Text\r",
            "Dialogue: 0:00:00.00,0:00:02.25,Default,Иван, Анна ,{\\i1}Да, конечно\r",
            "Dialogue: 0:00:01.00,0:00:03.00,Red, Борис ,   ,Нет, спасибо\r",
            "Format: Start, End, Style, Actor, Text\r",
            "Dialogue: 0:00:02.00,0:00:04.00,Default,Иван,Пока\r",
            "Dialogue: 0:00:03.00,0:00:05.00,Анна,,{\\rБорис}Без имени"
        );
        for ext in ["ass", "ssa"] {
            let cues = parse(source, ext);
            let turns: Vec<_> = cues.iter().map(|c| (c.speaker.as_deref(), c.text.as_str())).collect();
            assert_eq!(turns, [
                (Some("Анна"), "Да, конечно"),
                (Some("Борис"), "Нет, спасибо"),
                (Some("Иван"), "Пока"),
                (None, "Без имени"),
            ]);
        }
    }

    #[test]
    fn vtt_voices_and_ass_names_become_speakers() {
        let vtt = "WEBVTT\n\nNOTE comment\n\n1\n00:01.000 --> 00:03.500 align:start\n<v Анна>Привет!</v>\n\n00:00:04.000 --> 00:00:05.000\nБез имени";
        let c = parse(vtt, "vtt");
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].start, c[0].end, c[0].text.as_str(), c[0].speaker.as_deref()), (1.0, 3.5, "Привет!", Some("Анна")));
        assert_eq!(c[1].speaker, None);
        let ass = "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,Борис,0,0,0,,Да, конечно";
        let c = parse(ass, "ass");
        assert_eq!((c[0].speaker.as_deref(), c[0].text.as_str()), (Some("Борис"), "Да, конечно"));
    }

    #[test]
    fn srt_basic() {
        let s = "1\n00:00:01,000 --> 00:00:04,000\nHello world\n\n2\n00:00:05,500 --> 00:00:07,000\nSecond line";
        let c = parse(s, "srt");
        assert_eq!(c.len(), 2);
        assert!((c[0].start - 1.0).abs() < 1e-6);
        assert!((c[0].end - 4.0).abs() < 1e-6);
        assert_eq!(c[0].text, "Hello world");
        assert!((c[1].start - 5.5).abs() < 1e-6);
    }

    #[test]
    fn srt_multiline_and_tags() {
        let s = "1\n00:00:01,000 --> 00:00:02,000\n<i>Line one</i>\nLine two";
        let c = parse(s, "srt");
        assert_eq!(c[0].text, "Line one Line two");
    }

    #[test]
    fn ass_basic() {
        let s = "[Script Info]\nTitle: x\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:03.50,Default,,0,0,0,,Hello, there {\\i1}world{\\i0}\n";
        let c = parse(s, "ass");
        assert_eq!(c.len(), 1);
        assert!((c[0].start - 1.0).abs() < 1e-6);
        assert!((c[0].end - 3.5).abs() < 1e-6);
        assert_eq!(c[0].text, "Hello, there world"); // запятая в тексте сохранена, теги убраны
    }

    #[test]
    fn ass_newline() {
        let s = "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,A\\NB\n";
        let c = parse(s, "ass");
        assert_eq!(c[0].text, "A B");
    }

    #[test]
    fn skips_empty_and_bad() {
        let s = "1\n00:00:01,000 --> 00:00:01,000\nzero-length\n\n2\ngarbage\n\n3\n00:00:02,000 --> 00:00:04,000\nok";
        let c = parse(s, "srt");
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].text, "ok");
    }
}
