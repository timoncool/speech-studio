use super::{adapter, markup, normalize_ru::{cardinal, ordinal, Case, Gender}};
use chrono::{Datelike, NaiveDate};
use num_bigint::BigInt;
use num2words2_core::get_lang_by_key;
use regex::Regex;
use std::sync::LazyLock;

struct Locale {
    base: String,
    region: String,
    decimal: char,
    month_first: bool,
}

impl Locale {
    fn resolve(text: &str, language: &str, ui: &str) -> Option<Self> {
        static HAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Han}").unwrap());
        let ui = ui.trim().to_ascii_lowercase().replace('-', "_");
        let explicit = language.trim().to_ascii_lowercase().replace('-', "_");
        let selected = match explicit.as_str() {
            "" | "auto" => {
                let speech = text.replace("°С", "");
                if speech.contains(['ё', 'Ё']) || speech.chars().any(|c| ('А'..='я').contains(&c)) {
                    "ru"
                } else if HAN.is_match(&speech) {
                    "zh"
                } else {
                    &ui
                }
            }
            lang => lang,
        };
        let mut parts = selected.split('_');
        let base = parts.next()?;
        if !matches!(base, "ru" | "en" | "es" | "fr" | "pt" | "zh") {
            return None;
        }
        let locale = if selected == base && ui.split('_').next() == Some(base) { &ui } else { selected };
        let mut subtags = locale.split('_').skip(1);
        let region = match subtags.next() {
            Some(script) if script.len() == 4 => subtags.next().or(match (base, script) {
                ("zh", "hant") => Some("tw"),
                _ => None,
            }),
            region => region,
        };
        let region = region.unwrap_or_default();
        let (decimal, month_first) = match (base, region) {
            ("en", "za") => (',', false),
            ("en", "" | "us" | "ph" | "pr") | ("es", "pr" | "us") => ('.', true),
            ("en" | "zh", _) => ('.', false),
            ("es", "419" | "do" | "gt" | "hn" | "mx" | "ni" | "pa" | "pe" | "sv") => ('.', false),
            _ => (',', false),
        };
        Some(Self { base: base.into(), region: region.into(), decimal, month_first })
    }

    fn key(&self) -> &str {
        match (self.base.as_str(), self.region.as_str()) {
            ("pt", "br") => "pt_BR",
            ("zh", "tw") => "zh_TW",
            ("zh", "hk") => "zh_HK",
            ("fr", "be") => "fr_BE",
            ("fr", "ch") => "fr_CH",
            ("en", "in") => "en_IN",
            (base, _) => base,
        }
    }

    fn count(&self, digits: &str) -> Option<String> {
        let n = digits.parse::<BigInt>().ok()?;
        if self.base == "ru" {
            Some(cardinal(&n, Case::Nom, Gender::Masc, false))
        } else {
            get_lang_by_key(self.key())?.to_cardinal(&n).ok()
        }
    }

    fn date(&self, raw: &str) -> Option<String> {
        let chinese = raw.ends_with(['日', '号', '號']);
        let parts: Vec<_> = raw.trim_end_matches(['日', '号', '號']).split(['-', '/', '.', '年', '月']).map(str::trim).collect();
        let [first, second, third] = parts.as_slice() else { return None };
        let (year, month, day) = if chinese || first.len() == 4 {
            (first, second, third)
        } else if self.month_first {
            (third, first, second)
        } else {
            (third, second, first)
        };
        if year.len() != 4 || *year == "0000" || month.len() > 2 || day.len() > 2 || chinese && self.base != "zh" {
            return None;
        }
        let date = NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)?;
        let month = date.month0() as usize;
        let day_number = BigInt::from(date.day());
        let year_number = BigInt::from(date.year());
        let months = match self.base.as_str() {
            "ru" => "января февраля марта апреля мая июня июля августа сентября октября ноября декабря",
            "en" => "January February March April May June July August September October November December",
            "es" => "enero febrero marzo abril mayo junio julio agosto septiembre octubre noviembre diciembre",
            "fr" => "janvier février mars avril mai juin juillet août septembre octobre novembre décembre",
            "pt" => "janeiro fevereiro março abril maio junho julho agosto setembro outubro novembro dezembro",
            "zh" => {
                let year = self.digits(year)?;
                let month = self.count(&date.month().to_string())?;
                let day = self.count(day)?;
                if chinese {
                    let mut gaps = raw.split(|c: char| c.is_ascii_digit()).filter(|s| !s.is_empty());
                    return Some(format!("{year}{}{month}{}{day}{}", gaps.next()?, gaps.next()?, gaps.next()?));
                }
                return Some(format!("{year}年{month}月{day}日"));
            }
            _ => return None,
        };
        let month = months.split_whitespace().nth(month)?;
        if self.base == "ru" {
            let day = ordinal(&day_number, Case::Nom, Gender::Neut, false);
            let year = ordinal(&year_number, Case::Gen, Gender::Masc, false);
            return Some(format!("{day} {month} {year} года"));
        }
        let lang = get_lang_by_key(self.key())?;
        if self.base == "en" {
            let day = lang.to_ordinal(&day_number).ok()?;
            let year = lang.to_year(&year_number).ok()?;
            return Some(if self.month_first {
                format!("{month} {day}, {year}")
            } else {
                format!("the {day} of {month} {year}")
            });
        }
        let day = match (self.base.as_str(), date.day()) {
            ("fr", 1) => "premier".to_string(),
            ("pt", 1) => "primeiro".to_string(),
            _ => self.count(day)?,
        };
        let year = self.count(year)?;
        Some(if self.base == "fr" {
            format!("{day} {month} {year}")
        } else {
            format!("{day} de {month} de {year}")
        })
    }

    fn digits(&self, digits: &str) -> Option<String> {
        let words = digits.chars().map(|d| self.count(&d.to_string())).collect::<Option<Vec<_>>>()?;
        Some(words.join(if self.base == "zh" { "" } else { " " }))
    }

    fn number(&self, raw: &str, unit: &str) -> Option<(String, String)> {
        let base = self.base.as_str();
        let negative = raw.starts_with(['-', '−']);
        let raw = raw.trim_start_matches(['-', '−']);
        let decimal = self.decimal;
        let (integer, fraction) = raw.split_once(decimal).unwrap_or((raw, ""));
        if integer.starts_with(['.', ',']) {
            return None;
        }
        let integer = if integer.is_empty() { "0" } else { integer };
        if !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let groups: Vec<_> = integer.split([' ', '\u{a0}', '\u{202f}', '.', ',']).collect();
        if groups.len() > 1 {
            let indian = self.key() == "en_IN" && groups.len() > 2;
            let width = if indian { 2 } else { 3 };
            if groups[0].len() > width || groups.last()?.len() != 3
                || groups[1..groups.len() - 1].iter().any(|g| g.len() != width)
            {
                return None;
            }
        }
        let integer = groups.concat();
        if integer.len() > 1 && integer.starts_with('0') {
            return None;
        }
        let (minus, point, singular, plural, celsius, fahrenheit) = match base {
            "ru" => ("минус ", " запятая ", "градус", "градусов", " по Цельсию", " по Фаренгейту"),
            "en" => ("minus ", " point ", "degree", "degrees", " Celsius", " Fahrenheit"),
            "es" => ("menos ", if decimal == '.' { " punto " } else { " coma " }, "grado", "grados", " Celsius", " Fahrenheit"),
            "fr" => ("moins ", " virgule ", "degré", "degrés", " Celsius", " Fahrenheit"),
            "pt" => ("menos ", " vírgula ", "grau", "graus", " Celsius", " Fahrenheit"),
            "zh" if matches!(self.region.as_str(), "tw" | "hk") => ("負", "點", "度", "度", "攝氏", "華氏"),
            "zh" => ("负", "点", "度", "度", "摄氏", "华氏"),
            _ => return None,
        };
        let mut words = self.count(&integer)?;
        if !fraction.is_empty() {
            words.push_str(point);
            words.push_str(&self.digits(fraction)?);
        }
        let scale = match unit {
            "°C" | "°С" | "℃" => celsius,
            "°F" | "℉" => fahrenheit,
            _ => "",
        };
        if base == "zh" && !scale.is_empty() && negative {
            words.insert_str(0, "零下");
        } else if negative {
            words.insert_str(0, minus);
        }
        if !unit.is_empty() {
            if base == "zh" {
                return Some((words, format!("{scale}度")));
            }
            if base == "es" && fraction.is_empty() {
                if let Some(prefix) = words.strip_suffix("veintiuno") {
                    words = format!("{prefix}veintiún");
                } else if words.ends_with("uno") {
                    words.pop();
                }
            }
            let degree = if base == "ru" {
                let last = integer[integer.len().saturating_sub(2)..].parse::<u8>().ok()?;
                match last % 10 {
                    _ if !fraction.is_empty() => "градуса",
                    _ if (11..=14).contains(&last) => plural,
                    1 => singular,
                    2..=4 => "градуса",
                    _ => plural,
                }
            } else if (integer == "1" && fraction.is_empty()) || (base == "fr" && matches!(integer.as_str(), "0" | "1")) {
                singular
            } else {
                plural
            };
            return Some((words, format!("{degree}{scale}")));
        }
        Some((words, String::new()))
    }
}

// Only non-speech is hidden from script detection. A slash can also join words (км/ч).
static OPAQUE: LazyLock<Regex> = LazyLock::new(|| {
    let spans = concat!(
        r#"(?i:<say-as\b(?:[^<>"']|"[^"]*"|'[^']*')*>(?s:.*?)</say-as\s*>)|"#,
        r#"(?P<inline>(?i:</?(?:emphasis|strong|em|b|i|whisper|slow|prosody|span)(?:\s(?:[^<>"']|"[^"]*"|'[^']*')*)?>))|"#,
        r#"<(?:/?[A-Za-z_:][\w.:-]*|\||\[|!|\?)(?:[^<>"']|"[^"]*"|'[^']*')*>|"#,
        r"\[\[[^\[\]]+\]\]|\{\\[^{}]*\}|",
        r"&#(?:[0-9]+|[xX][0-9a-fA-F]+);|",
        r#"(?:[a-zA-Z]:[\\/]|\\{1,2}|\.\.?[\\/]|(?-u:\B)/[\p{L}_][\w.-]*/)[^\s<>:"'|?*\[\]，。！？；、]+|"#,
        r"[0-9]+(?:[._-][0-9]+)*\.[a-zA-Z][a-zA-Z0-9]{0,15}(?-u:\b)|",
        r"(?i:(?:(?:[a-z]+://)?\[(?P<bracket>[0-9a-f.]*:[0-9a-f:.]*:[0-9a-f:.]*)(?:%[\w.-]+)?\](?::[0-9]+)?|",
        r"(?:(?:[a-z0-9-]+\.)+[a-z]{2,}|localhost):[0-9]+)(?:[/?#]{tail})?|",
        r"(?:[a-z]+://|www\.|(?:[a-z0-9-]+\.)+[a-z]{2,}[/?#]){tail})|",
        r"[\w.+-]+@[\w.-]+|",
        r"(?P<ipv6>(?:[0-9A-Fa-f]{0,4}:){2,8}[0-9A-Fa-f]{0,4}(?:\.[0-9]{1,3}){0,3})",
        r"(?:%[\w.-]+)?(?:/[0-9]{1,3})?"
    );
    let tail = r"(?:[^\s<>\[\]【】{}，。！？；：、]|(?:\[[\w.-]*\])+=)*";
    let spans = spans.replace("{tail}", tail);
    Regex::new(&format!("(?:{})|{spans}", markup::PAUSE.as_str())).expect("markup and links")
});

static STRUCTURED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"[.,…]{2,}|",
        r"(?:(?:\+?[0-9]{1,3}[ \x{a0}\x{202f}.-]?)?\([0-9]{2,5}\)[ \x{a0}\x{202f}.-]?|",
        r"\+[0-9]{1,3}[ \x{a0}\x{202f}.-][0-9]{2,4}[ \x{a0}\x{202f}.-])",
        r"(?:[0-9]{6,8}|[0-9]{3,4}[ \x{a0}\x{202f}.-](?:[0-9]{4}|[0-9]{2}[ \x{a0}\x{202f}.-][0-9]{2}))(?-u:\b)|",
        r"\+[1-9][0-9]{7,14}(?-u:\b)|",
        r"(?P<international>\+[1-9][0-9]{0,2}[ \x{a0}\x{202f}.-][0-9]{1,5}",
        r"(?:[ \x{a0}\x{202f}.-][0-9]{2,5}){1,6})(?-u:\b)|",
        r"(?-u:\b)[0-9]{3}[ \x{a0}\x{202f}-][0-9]{3}[ \x{a0}\x{202f}-][0-9]{4}(?-u:\b)|",
        r"[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt][0-9]{2}:[0-9]{2}(?::[0-9]{2})?",
        r"(?:[.,][0-9]+)?(?:[Zz]|[+-][0-9]{2}:?[0-9]{2})?|",
        r"[vV][0-9]+(?:\.[0-9]+)+(?:[-+][0-9A-Za-z.-]+)*|",
        r"[0-9]+(?:\.[0-9]+)+/[0-9a-zA-Z_][0-9a-zA-Z_./-]*|",
        r"[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+)+|",
        r"[a-zA-Z_\p{Cyrillic}][a-zA-Z_0-9\p{Cyrillic}-]*/[a-zA-Z_0-9\p{Cyrillic}/-]+|",
        r"[0-9]+(?:[/−-][0-9]+)*[/−-][0-9]*[a-zA-Z_\p{Cyrillic}][\w/-]*|",
        r"(?P<time>[0-9]+:[0-9]+(?::[0-9]+)?)|",
        r"[0-9]+(?:\.[0-9]+){3}(?::[0-9]+(?:/[0-9]+)?|/[0-9]+)|",
        r"(?P<dotted>[0-9]+(?:\.[0-9]+){2,})|",
        r"(?P<date>[0-9]+\s*年\s*[0-9]+\s*月\s*[0-9]+\s*[日号號]|",
        r"[0-9]+(?:-[0-9]+){2,}|[0-9]+(?:/[0-9]+){2,})|",
        r"[0-9]+/[0-9]+"
    )).expect("structured numeric candidates")
});

fn number_pattern(magnitude: &str) -> Regex {
    Regex::new(&format!(
        // Consume an attached numeric suffix before space grouping can reach the next word.
        r"[_\p{{L}}--\p{{Han}}][-−]?[0-9]+(?:[-−.][0-9]+)*|(?P<number>[-−]?(?:{magnitude}))(?:[ \x{{a0}}\x{{202f}}]*(?P<unit>°[CСF]?|℃|℉))?"
    )).expect("number and optional degree unit")
}

static COMMA_DECIMAL: LazyLock<Regex> = LazyLock::new(|| {
    number_pattern(r"(?:[0-9]+(?:[ \x{a0}\x{202f}][0-9]{3}(?-u:\b))*|[.,][0-9]+)(?:[.,][0-9]+)*")
});
static DOT_DECIMAL: LazyLock<Regex> = LazyLock::new(|| {
    number_pattern(r"(?:[0-9]{1,3}(?:[, \x{a0}\x{202f}][0-9]{3}(?-u:\b))+|[0-9]+)(?:\.[0-9]+)?|\.[0-9]+")
});
static INDIAN_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    number_pattern(r"(?:[0-9]{1,2}(?:[, \x{a0}\x{202f}][0-9]{2})*[, \x{a0}\x{202f}][0-9]{3}(?-u:\b)|[0-9]{3}[, \x{a0}\x{202f}][0-9]{3}(?-u:\b)|[0-9]+)(?:\.[0-9]+)?|\.[0-9]+")
});

fn drama_remarks(text: &str, language: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut from = 0;
    for pause in markup::PAUSE.find_iter(text).map(|m| m.range()).chain(std::iter::once(text.len()..text.len())) {
        let piece = &text[from..pause.start];
        let offset = from;
        from = pause.end;
        if !piece.contains(['(', '（']) {
            continue;
        }
        let mut remarks = adapter::for_drama(piece, language).1.remarks.into_iter().peekable();
        if remarks.peek().is_none() {
            continue;
        }
        // Drama strips these layers before classifying remarks. None removes parentheses,
        // so the paired delimiters retain their order even when emphasis crosses a boundary.
        let plain = markup::ACCENT.replace_all(piece, "$1");
        let plain = markup::ACCENT_MARK.replace_all(&plain, "");
        let plain = markup::PHONEMES.replace_all(&plain, "$1");
        let plain = markup::STRESS.replace_all(&plain, "$1");
        let delimiters = ['(', '（', ')', '）'];
        let mut start = 0;
        let mut plain_start = 0;
        let mut depth = 0;
        for ((at, ch), (plain_at, _)) in piece.match_indices(delimiters).zip(plain.match_indices(delimiters)) {
            if matches!(ch, "(" | "（") {
                if depth == 0 {
                    start = offset + at;
                    plain_start = plain_at;
                }
                depth += 1;
                continue;
            }
            if depth == 0 {
                continue;
            }
            depth -= 1;
            if depth == 0 {
                let span = &plain[plain_start..plain_at + ch.len()];
                if remarks.next_if(|remark| remark == span).is_some() {
                    ranges.push(start..offset + at + ch.len());
                }
            }
        }
    }
    ranges
}

pub(crate) fn spell(source: &str, language: &str, user_locale: &str, drama: bool) -> Option<String> {
    static ENDPOINT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?-u:\b)(?:[0-9]{4}[./-][0-9]{1,2}[./-][0-9]{1,2}|",
            r"[0-9]{1,2}[./-][0-9]{1,2}[./-][0-9]{4}|",
            r"[0-9]{4}\s*年\s*[0-9]{1,2}\s*月\s*[0-9]{1,2}\s*[日号號])"
        )).expect("date range endpoint")
    });
    let mut formatting = Vec::new();
    // Non-word, non-space padding keeps source byte offsets without joining adjacent numeric groups.
    let mut speech = OPAQUE.replace_all(source, |caps: &regex::Captures| {
        if let Some(tag) = caps.name("inline") {
            formatting.push(tag.range());
        }
        // Times and other colon-separated text are not necessarily network addresses.
        if caps.name("ipv6").or_else(|| caps.name("bracket"))
            .is_some_and(|ip| ip.as_str().parse::<std::net::Ipv6Addr>().is_err())
        {
            return caps[0].to_owned();
        }
        "!".repeat(caps[0].len())
    });
    if drama {
        // Match the adapter's point events, not authored bracketed text containing numbers.
        static EVENT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\[\p{L}[\p{L} '-]{0,38}\]").expect("Drama point event")
        });
        for span in drama_remarks(source, language) {
            let blank = "!".repeat(span.len());
            speech.to_mut().replace_range(span, &blank);
        }
        if EVENT.is_match(&speech) {
            speech = std::borrow::Cow::Owned(EVENT.replace_all(&speech, |caps: &regex::Captures| {
                "!".repeat(caps[0].len())
            }).into_owned());
        }
    }
    // Transparent formatting joins token fragments, unlike a pause or an ignored direction.
    for accent in markup::ACCENT.captures_iter(&speech) {
        let whole = accent.get(0).unwrap();
        let inner = accent.get(1).unwrap();
        formatting.extend([whole.start()..inner.start(), inner.end()..whole.end()]);
    }
    let mut offsets = Vec::new();
    if !formatting.is_empty() {
        formatting.sort_unstable_by_key(|r| r.start);
        let mut visible = String::with_capacity(speech.len());
        let mut from = 0;
        for tag in formatting.into_iter().chain(std::iter::once(source.len()..source.len())) {
            visible.push_str(&speech[from..tag.start]);
            offsets.extend(from..tag.start);
            from = tag.end;
        }
        speech = std::borrow::Cow::Owned(visible);
    }
    let original = |byte: usize| if offsets.is_empty() { byte } else { offsets[byte] };
    // Separate complete endpoints before the identifier scanner can merge an ISO range.
    let mut previous = None;
    let mut separators = Vec::new();
    for endpoint in ENDPOINT.find_iter(&speech) {
        if let Some(end) = previous {
            if matches!(&speech[end..endpoint.start()], "-" | "−") {
                separators.push(end..endpoint.start());
            }
        }
        previous = Some(endpoint.end());
    }
    for gap in separators {
        let blank = "!".repeat(gap.len());
        speech.to_mut().replace_range(gap, &blank);
    }
    let speech = speech.as_ref();
    let text = speech;
    let locale = Locale::resolve(speech, language, user_locale)?;
    let numbers = match (locale.key(), locale.decimal) {
        ("en_IN", _) => &*INDIAN_NUMBER,
        (_, ',') => &*COMMA_DECIMAL,
        _ => &*DOT_DECIMAL,
    };
    let mut output = String::with_capacity(text.len());
    let mut last = 0;
    let mut number_end = None;
    // Bound number matching to gaps so a leading decimal cannot take the start of a date or time.
    let mut cursor = 0;
    let mut spans = STRUCTURED.captures_iter(speech).peekable();
    let spans = std::iter::from_fn(|| {
        let caps = spans.next()?;
        let mut span = caps.get(0).unwrap().range();
        // A fractional timestamp cannot consume the first field of a neighboring time or date.
        if caps.name("time").is_some() {
            let limit = spans.peek().map_or(speech.len(), |next| next.get(0).unwrap().start());
            if let Some(tail) = speech[span.end..limit].strip_prefix([',', '.']) {
                let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
                if digits > 0 {
                    let measurement = numbers.captures(tail).is_some_and(|reading| {
                        reading.get(0).unwrap().start() == 0 && reading.name("unit").is_some()
                    });
                    span.end += if measurement { 1 } else { 1 + digits };
                }
            }
        }
        Some((span, caps))
    }).filter_map(|(span, caps)| {
        if let Some(phone) = caps.name("international") {
            let mut span = span;
            let groups: Vec<_> = phone.as_str().split([' ', '\u{a0}', '\u{202f}', '.', '-']).collect();
            // A change of width after a run of pairs starts a neighboring quantity.
            let pairs = groups.iter().skip(2).take_while(|g| g.len() == 2).count();
            if pairs >= 3 && groups.len() > pairs + 2 {
                span.end = span.start + phone.as_str().match_indices([' ', '\u{a0}', '\u{202f}', '.', '-'])
                    .nth(pairs + 1).unwrap().0;
            }
            let digits = speech[span.clone()].bytes().filter(u8::is_ascii_digit).count();
            return (8..=15).contains(&digits).then_some((span, false));
        }
        if let Some(dotted) = caps.name("dotted") {
            let raw = dotted.as_str();
            let fraction = speech[span.end..].strip_prefix(',')
                .is_some_and(|tail| tail.starts_with(|c: char| c.is_ascii_digit()));
            // Return the entire magnitude (including sign, fraction and unit) to the number parser.
            // An unambiguous address without a decimal suffix stays opaque even in comma locales.
            if locale.decimal == ',' && raw.split('.').skip(1).all(|group| group.len() == 3)
                && (fraction || raw.parse::<std::net::Ipv4Addr>().is_err())
            {
                return None;
            }
            return Some((span, raw.split('.').count() == 3));
        }
        Some((span, caps.name("date").is_some()))
    }).chain(std::iter::once((text.len()..text.len(), false)));
    let candidates = spans.flat_map(|(span, date)| {
        let offset = cursor;
        cursor = span.end;
        numbers.captures_iter(&speech[offset..span.start]).filter_map(move |caps| {
            let token = caps.get(0).unwrap();
            let unit = caps.name("unit").map_or("", |m| m.as_str());
            let number_end = offset + caps.name("number")?.end();
            Some((offset + token.start()..offset + token.end(), Some((number_end, unit))))
        }).chain(date.then_some((span, None)))
    });
    for (token, number) in candidates {
        let mut start = token.start;
        let follows_number = number_end.take() == Some(start);
        // A separator after a completed expression belongs to the source, not the fraction.
        let prefix = &text[..start];
        if text[token.clone()].starts_with(['.', ','])
            && (follows_number || prefix.ends_with(['°', '℃', '℉', '%', ')', '】', '）', '»', '”'])
                || prefix.strip_suffix(['C', 'С', 'F']).is_some_and(|p| p.ends_with('°'))
                || text[start..].starts_with(',') && prefix.ends_with(char::is_alphanumeric))
        {
            start += 1;
        }
        let left = &text[..start];
        let right = &text[token.end..];
        let attached = |c: char| c == '_' || c.is_alphanumeric() && !(locale.base == "zh" && ('一'..='鿿').contains(&c));
        let range = text[token.clone()].strip_prefix(['-', '−']).filter(|_| follows_number);
        let chinese_date = number.is_none() && text[token.clone()].ends_with(['日', '号', '號']);
        let chinese_measure = locale.base == "zh" && number.is_some_and(|(_, unit)| !unit.is_empty());
        let next_component = (chinese_date || chinese_measure) && right.starts_with(|c: char| c.is_ascii_digit());
        let embedded_date = number.is_none() && (
            left.strip_suffix(['-', '−', '/']).is_some_and(|prefix| prefix.ends_with(attached))
            || right.strip_prefix(['-', '−', '/']).is_some_and(|suffix| {
                suffix.starts_with(|c: char| attached(c) && !(chinese_date && c.is_ascii_digit()))
            })
        );
        let joined_measure = locale.base == "zh" && follows_number;
        if embedded_date || range.is_none() && !joined_measure && left.ends_with(attached)
            || !next_component && right.starts_with(attached)
        {
            continue;
        }
        let words = if let Some((end, unit)) = number {
            if let Some(endpoint) = range {
                start = token.end - endpoint.len();
            }
            locale.number(&text[start..end], unit)
        } else {
            locale.date(&text[token.clone()]).map(|words| (words, String::new()))
        };
        if let Some((words, degree)) = words.filter(|(w, _)| !w.is_empty() && !w.contains(|c: char| c.is_ascii_digit())) {
            let first = original(start);
            let after = original(token.end - 1) + 1;
            let (end, unit) = number.unwrap_or((token.end, ""));
            let magnitude_end = original(end - 1) + 1;
            let unit_start = after - unit.len();
            // A formatting boundary between the magnitude and unit belongs to neither replacement.
            if magnitude_end - first != end - start || !unit.is_empty() && original(token.end - unit.len()) != unit_start {
                continue;
            }
            output.push_str(&source[last..first]);
            output.push_str(&words);
            if !degree.is_empty() {
                let gap = &source[magnitude_end..unit_start];
                let formatted = gap.len() > token.end - unit.len() - end;
                if formatted {
                    output.push_str(gap);
                }
                if locale.base != "zh" && (!formatted || end == token.end - unit.len()) {
                    output.push(' ');
                }
                output.push_str(&degree);
            }
            last = after;
            number_end = number.map(|_| token.end);
        }
    }
    output.push_str(&source[last..]);
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punctuation_identifiers_and_units_keep_their_context() {
        for (lang, drama, raw, expected) in [
            ("en", false, "2...5; 2..5; .5°C", "two...five; two..five; zero point five degrees Celsius"),
            ("es", false, "2...5; -,05", "dos...cinco; menos cero coma cero cinco"),
            ("en-US", false, "INV-2026-12-11 INV-123/456 2026-12-11 2-5",
                "INV-2026-12-11 INV-123/456 December eleventh, twenty twenty-six two-five"),
            ("en", false, "INV-11.12.2026 2026-02-30 2026-12-11T09:15 2",
                "INV-11.12.2026 2026-02-30 2026-12-11T09:15 two"),
            ("auto", false, "5 км/ч", "пять км/ч"),
            ("auto", true, "(тихо)共3人", "(тихо)共三人"),
            ("auto", false, "https://example.org/км/ч 5", "https://example.org/км/ч five"),
        ] {
            let result = spell(raw, lang, "en-US", drama).unwrap();
            assert_eq!(result, expected, "{raw}");
            assert_eq!(spell(&result, lang, "en-US", drama).unwrap(), result);
        }
    }

    #[test]
    fn dotted_magnitudes_and_network_addresses() {
        let billion = get_lang_by_key("pt_BR").unwrap().to_cardinal(&BigInt::from(1_000_000_000)).unwrap();
        let addresses = "192.168.1.1 127.0.0.1:8797 10.0.0.1/24 123.123.123.123";
        let raw = format!("{addresses} 1.000.000.000,50");
        let expected = format!("{addresses} {billion} vírgula cinco zero");
        assert_eq!(spell(&raw, "pt-BR", "en", false).unwrap(), expected);
        assert_eq!(spell(&expected, "pt-BR", "en", false).unwrap(), expected);
    }

    #[test]
    fn words_and_dates() {
        let mut failures = Vec::new();
        for (lang, raw, expected) in [
            ("ru", "21°, −5 °C, 2026-12-11", "двадцать один градус, минус пять градусов по Цельсию, одиннадцатое декабря две тысячи двадцать шестого года"),
            ("en-US", "1,234.5; 90°; 03/04/2026", "one thousand, two hundred and thirty-four point five; ninety degrees; March fourth, twenty twenty-six"),
            ("en_GB", "03/04/2026", "the third of April twenty twenty-six"),
            ("es", "1,5 °C; 11/12/2026", "uno coma cinco grados Celsius; once de diciembre de dos mil veintiséis"),
            ("fr", "1 234,5 °C; 01/12/2026", "mille deux cent trente-quatre virgule cinq degrés Celsius; premier décembre deux mille vingt-six"),
            ("pt-BR", "1 °C", "um grau Celsius"),
            ("auto", "气温-5°C，角度90°，日期2026年12月11日。", "气温零下五摄氏度，角度九十度，日期二零二六年十二月十一日。"),
            ("en", "2-5, -1.005 ℉", "two-five, minus one point zero zero five degrees Fahrenheit"),
            ("fr", "29/02/2024; 31/02/2026; 2025-02-29; 2", "vingt-neuf février deux mille vingt-quatre; 31/02/2026; 2025-02-29; deux"),
        ] {
            let result = spell(raw, lang, "en-US", false).unwrap();
            if result != expected {
                failures.push((lang, result.clone(), expected));
            }
            assert_eq!(spell(&result, lang, "en-US", false).unwrap(), result);
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[test]
    fn language_and_region() {
        for lang in ["en", "EN_us", "auto", ""] {
            assert_eq!(spell("03/04/2026", lang, "en-US", false), spell("03/04/2026", "en-US", "fr", false));
        }
        assert_eq!(spell("03/04/2026", "en", "EN_gb", false), spell("03/04/2026", "en-GB", "en-US", false));
        for raw in ["1 234", "1\u{a0}234", "1\u{202f}234", "1.234"] {
            assert_eq!(spell(raw, "pt", "pt-BR", false).unwrap(), "mil, duzentos e trinta e quatro");
        }
        for raw in ["1 °С", "1℃", "1°C"] {
            assert_eq!(spell(raw, "ru", "fr", false).unwrap(), "один градус по Цельсию");
        }
        assert_eq!(spell("12.34.56 / 99:99", "ru", "en", false).unwrap(), "12.34.56 / 99:99");
    }

    #[test]
    fn protects_markup_and_identifiers() {
        let fixed = " \t[pause 500] [rate:0.75] sil<[100]> [[a 3]] <break time=\"2s\"/> <say-as interpret-as=\"digits\">012</say-as>\r\n09:15 v1.2.3 https://example.org/42 A12 42B 007";
        assert_eq!(spell(&format!("{fixed} **5**"), "en", "ru", false).unwrap(), format!("{fixed} **five**"));
        assert_eq!(spell("5", "de", "en", false), None);
        assert_eq!(spell("", "en", "ru", false).unwrap(), "");
        assert_eq!(spell("Цена 2", "auto", "en", false).unwrap(), "Цена два");
    }

    #[test]
    fn grouped_numbers_and_dates_keep_their_full_magnitude() {
        let pt = get_lang_by_key("pt_BR").unwrap().to_cardinal(&BigInt::from(1234567)).unwrap();
        let expected = format!("{pt}; {pt} vírgula oito nove; 31.02.2026");
        assert_eq!(spell("1.234.567; 1.234.567,89; 31.02.2026", "pt-BR", "en", false).unwrap(), expected);
        assert_eq!(spell("共1 234人", "zh", "en", false).unwrap(), "共一千二百三十四人");
        assert_eq!(spell("11.12.2026", "pt-BR", "en", false), spell("2026-12-11", "pt-BR", "en", false));
    }

    #[test]
    fn region_controls_decimal_and_calendar_order() {
        for (lang, expected) in [
            ("fr-CH", "un virgule cinq degré Celsius; un virgule cinq zéro zéro degré Celsius"),
            ("en-ZA", "one point five degrees Celsius; one point five zero zero degrees Celsius"),
        ] {
            assert_eq!(spell("1,5 °C; 1,500 °C", lang, "en-US", false).unwrap(), expected);
        }
        for (lang, march) in [
            ("es-PR", "cuatro de marzo de dos mil veintiséis"),
            ("en-PH", "March fourth, twenty twenty-six"),
        ] {
            assert_eq!(spell("03/04/2026", lang, "en-GB", false).unwrap(), march);
            let december = spell("12/31/2026", lang, "en-GB", false).unwrap();
            assert!(!december.contains(|c: char| c.is_ascii_digit()));
            assert_eq!(december, spell("2026-12-31", lang, "en-GB", false).unwrap());
        }
    }

    #[test]
    fn protected_spans_take_priority_over_adjacent_decimals() {
        let fixed = "31/02/2026 09:15,10:30 123-456-ABC example.org/42?item=5 docs.example.org/a#42";
        let text = format!("29/02/2024,{fixed}. 2 and .5");
        let leap = spell("2024-02-29", "en-GB", "en", false).unwrap();
        let expected = format!("{leap},{fixed}. two and zero point five");
        assert_eq!(spell(&text, "en-GB", "en", false).unwrap(), expected);
        assert_eq!(spell(&expected, "en-GB", "en", false).unwrap(), expected);
        assert_eq!(spell("example.org/42，气温5°C。", "auto", "en", false).unwrap(),
            "example.org/42，气温五摄氏度。");
    }

    #[test]
    fn filenames_and_paths_leave_following_speech_visible() {
        for name in [r"C:\takes\42.wav", r"C:\takes\42\007", r"\\studio\42\take", "/takes/42/audio",
            "42.wav", "2026-12-11.mp3", "./42/track.flac"] {
            let raw = format!("{name} 2");
            let result = spell(&raw, "en", "en", false).unwrap();
            assert_eq!(result, format!("{name} two"));
            assert_eq!(spell(&result, "en", "en", false).unwrap(), result);
        }
    }

    #[test]
    fn measurements_keep_formatting_and_timestamp_separators() {
        for (lang, raw, expected) in [
            ("en", "**90**°", "**ninety** degrees"),
            ("en", "<emphasis>5</emphasis> °C", "<emphasis>five</emphasis> degrees Celsius"),
            ("es", "**21**°", "**veintiún** grados"),
            ("zh", "**30**°15分", "**三十**度十五分"),
            ("en", "09:15,20°C", "09:15,twenty degrees Celsius"),
            ("en", "09:15:30.500,20.5 °F", "09:15:30.500,twenty point five degrees Fahrenheit"),
            ("ru", "09:15,20,5 °С", "09:15,двадцать запятая пять градуса по Цельсию"),
        ] {
            let result = spell(raw, lang, "en", false).unwrap();
            assert_eq!(result, expected, "{raw}");
            assert_eq!(spell(&result, lang, "en", false).unwrap(), result);
        }
    }

    #[test]
    fn bracketed_times_and_chinese_measurements_do_not_hide_speech() {
        for (raw, expected) in [
            ("[09:15]气温-5°C", "[09:15]气温零下五摄氏度"),
            ("[09:15:30]气温-5°C", "[09:15:30]气温零下五摄氏度"),
            ("[::1]:8080角度30°15分", "[::1]:8080角度三十度十五分"),
            ("角度30°15分20秒", "角度三十度十五分二十秒"),
        ] {
            let result = spell(raw, "auto", "en", false).unwrap();
            assert_eq!(result, expected, "{raw}");
            assert_eq!(spell(&result, "auto", "en", false).unwrap(), result);
        }
    }

    #[test]
    fn grouped_decimals_are_not_phone_suffixes() {
        let integer = get_lang_by_key("en").unwrap().to_cardinal(&BigInt::from(1234567)).unwrap();
        for gap in [" ", "\u{a0}", "\u{202f}"] {
            let raw = format!("1{gap}234{gap}567.8900");
            let result = spell(&raw, "en-US", "en", false).unwrap();
            assert_eq!(result, format!("{integer} point eight nine zero zero"));
            assert_eq!(spell(&result, "en-US", "en", false).unwrap(), result);
        }
    }

    #[test]
    fn formatting_does_not_split_structured_tokens() {
        for fixed in [
            r#"31/<emphasis level="strong">02</emphasis>/2026"#,
            "31/<prosody rate='90%'>02</prosody>/2026",
            "DOI: 10.1234/5678", "10.1234/56.78/90", "example.org:8080", "localhost:8797",
            "**31**/02/2026", "31/<emphasis>02</emphasis>/2026", "v**1**.2.3+42",
            "INV-**123**/456", "**BA**123", "123-**456**-ABC", "INV-**2026-12-11**",
        ] {
            let raw = format!("{fixed} **5**");
            let result = spell(&raw, "en-GB", "en", false).unwrap();
            assert_eq!(result, format!("{fixed} **five**"));
            assert_eq!(spell(&result, "en-GB", "en", false).unwrap(), result);
        }
    }

    #[test]
    fn complete_date_endpoints_are_not_identifier_fragments() {
        let third = "the third of April twenty twenty-six";
        let fourth = "the fourth of April twenty twenty-six";
        for (raw, expected) in [
            ("03/04/2026-04/04/2026", format!("{third}-{fourth}")),
            ("2026-04-03-2026-04-04", format!("{third}-{fourth}")),
            ("**03.04.2026**-04.04.2026", format!("**{third}**-{fourth}")),
            ("31/02/2026-04/04/2026", format!("31/02/2026-{fourth}")),
            ("2026-04-03-2026-02-29", format!("{third}-2026-02-29")),
        ] {
            let result = spell(raw, "en-GB", "en", false).unwrap();
            assert_eq!(result, expected, "{raw}");
            assert_eq!(spell(&result, "en-GB", "en", false).unwrap(), result);
        }
    }

    #[test]
    fn international_grouping_leaves_following_quantities_alone() {
        for gap in [" ", "\u{a0}", "\u{202f}"] {
            let phone = "+33 6 12 34 56 78".replace(' ', gap);
            let raw = format!("{phone} 500 miles; 1 000");
            let result = spell(&raw, "en", "en", false).unwrap();
            assert_eq!(result, format!("{phone} five hundred miles; one thousand"));
            assert_eq!(spell(&result, "en", "en", false).unwrap(), result);
        }
    }

    #[test]
    fn subtitle_times_and_phone_numbers_preserve_all_components() {
        for fixed in [
            "09:15:30,500 --> 09:15:34,001",
            "09:15:30.500,10:00:00,002",
            "09:15,10:30,31/02/2026",
            "+1 (415) 555-0123",
            "+14155550123",
            "(415) 555-0123",
            "415 555-0123",
            "415 555 0123",
            "+44 20 7946 0958",
            "+33 6 12 34 56 78",
            "+7 (999) 123-45-67",
        ] {
            let raw = format!("{fixed}; 2");
            let result = spell(&raw, "en", "en", false).unwrap();
            assert_eq!(result, format!("{fixed}; two"));
            assert_eq!(spell(&result, "en", "en", false).unwrap(), result);
        }
    }

    #[test]
    fn grouping_stops_at_identifiers_and_list_boundaries() {
        for (lang, raw, expected) in [
            ("en", "BA123 500 miles", "BA123 five hundred miles"),
            ("en", "BA-123\u{a0}500 miles", "BA-123\u{a0}five hundred miles"),
            ("fr", "BA123\u{202f}500", "BA123\u{202f}cinq cents"),
            ("en", "Count: 1,2,3!", "Count: one,two,three!"),
            ("en", "1.5,2.5,3.5", "one point five,two point five,three point five"),
            ("en", "1,000,2", "one thousand,two"),
            ("es", "1,2", "uno coma dos"),
        ] {
            let result = spell(raw, lang, "en", false).unwrap();
            assert_eq!(result, expected, "{raw}");
            assert_eq!(spell(&result, lang, "en", false).unwrap(), result);
        }
    }

    #[test]
    fn measurement_lists_keep_separators_and_fractional_endpoints() {
        for (lang, raw, expected) in [
            ("ru", "90°,45°", "девяносто градусов,сорок пять градусов"),
            ("en", "90°,45°", "ninety degrees,forty-five degrees"),
            ("en", "**90°**,45° [pause 500].5°", "**ninety degrees**,forty-five degrees [pause 500]zero point five degrees"),
            ("en", "1°C,2.5℉", "one degree Celsius,two point five degrees Fahrenheit"),
            ("es", "1°,2,5°; ,5°", "un grado,dos coma cinco grados; cero coma cinco grados"),
        ] {
            let result = spell(raw, lang, "en", false).unwrap();
            assert_eq!(result, expected, "{raw}");
            assert_eq!(spell(&result, lang, "en", false).unwrap(), result);
        }
    }

    #[test]
    fn bare_ipv6_addresses_are_not_speech() {
        for address in ["2001:db8::42", "::1", "2001:db8::/32", "fe80::1%eth0",
            "2001:0db8:0000:0000:0000:0000:0000:0042", "::ffff:192.0.2.1"] {
            let raw = format!("{address}. 09:15:30 2");
            let result = spell(&raw, "en", "en", false).unwrap();
            assert_eq!(result, format!("{address}. 09:15:30 two"));
            assert_eq!(spell(&result, "en", "en", false).unwrap(), result);
        }
    }

    #[test]
    fn chinese_dates_and_hours_convert_in_one_pass() {
        for (raw, expected) in [
            ("2026年12月11日-2026年12月12日", "二零二六年十二月十一日-二零二六年十二月十二日"),
            ("2025年2月29号", "2025年2月29号"),
            ("2024年2月29号9时", "二零二四年二月二十九号九时"),
            ("2024年2月29號-2025年2月29號", "二零二四年二月二十九號-2025年2月29號"),
            ("2026年12月11日9时", "二零二六年十二月十一日九时"),
            ("2026年12月11日9:15", "二零二六年十二月十一日9:15"),
            ("2025年2月29日9时", "2025年2月29日九时"),
        ] {
            assert_eq!(spell(raw, "auto", "en", false).unwrap(), expected);
            assert_eq!(spell(expected, "auto", "en", false).unwrap(), expected);
        }
    }

    #[test]
    fn drama_language_uses_speech_and_keeps_remarks_verbatim() {
        for cue in ["(тихо)", "（шёпотом）", "(тихо)[pause 500]", "(**тихо**)[rate:1]", "[вздыхает]", "[тихо вздыхает]"] {
            let raw = format!("{cue}共3人");
            assert_eq!(spell(&raw, "auto", "en", true).unwrap(), format!("{cue}共三人"));
            assert_eq!(spell(&raw, "auto", "en", false).unwrap(), raw);
        }
        assert_eq!(spell("(笑) 3", "auto", "en", true).unwrap(), "(笑) three");
        assert_eq!(spell("(тихо в лесу) 3", "auto", "en", true).unwrap(), "(тихо в лесу) три");
    }

    #[test]
    fn ipv6_links_and_slash_identifiers_leave_neighbors_speakable() {
        let fixed = "INV-123/456 ABC/42/99 123/456-ABC https://[::1]:8080/42 http://[2001:db8::1]/2?q=3#4[pause 500]";
        let expected = format!("{fixed} two");
        assert_eq!(spell(&format!("{fixed} 2"), "en", "en", false).unwrap(), expected);
        assert_eq!(spell(&expected, "en", "en", false).unwrap(), expected);
    }

    #[test]
    fn indian_groups_and_authored_brackets() {
        let words = get_lang_by_key("en_IN").unwrap().to_cardinal(&BigInt::from(1234567)).unwrap();
        for space in [" ", "\u{a0}", "\u{202f}"] {
            let raw = format!("12{space}34{space}567.05");
            assert_eq!(spell(&raw, "en", "en-IN", false).unwrap(), format!("{words} point zero five"));
        }
        for drama in [false, true] {
            let raw = "[We sold 12 tickets] [pause 500] [rate:0.75] [[a 3]]";
            assert_eq!(spell(raw, "en", "en", drama).unwrap(), raw.replace("12", "twelve"));
            assert_eq!(spell("【共3人】", "auto", "en", drama).unwrap(), "【共三人】");
        }
    }

    #[test]
    fn addresses_timestamps_and_adjacent_markup_stay_whole() {
        let fixed = "192.168.1.1 127.0.0.1:8797 10.0.0.1/24 2026-12-11T09:15 2026-12-11T09:15:30.125+03:00";
        for link in [
            "https://example.org/42", "example.org/42?item=5", "www.example.org/42",
            "https://example.org/items?ids[]=42", "example.org/items?ids[0]=42&ids[1]=43",
            "https://[::1]:8080/42?filter[id][]=42",
        ] {
            let prefix = format!("{fixed} {link}[pause 500][rate:0.75]");
            let expected = format!("{prefix} two");
            assert_eq!(spell(&format!("{prefix} 2"), "en", "ru", false).unwrap(), expected);
            assert_eq!(spell(&expected, "en", "ru", false).unwrap(), expected);
        }
    }

    #[test]
    fn drama_classifies_emphasis_crossing_remark_boundaries_in_context() {
        let text = "\u{1f600} **(say 12** softly) 3 [pause 500] （say **12 softly）** (in (say 12 softly))";
        let expected = "\u{1f600} **(say 12** softly) three [pause 500] （say **12 softly）** (in (say twelve softly))";
        assert_eq!(spell(text, "en", "ru", true).unwrap(), expected);
        assert_eq!(spell(expected, "en", "ru", true).unwrap(), expected);
        assert_eq!(spell(text, "en", "ru", false).unwrap(), expected.replace("12", "twelve"));
    }

    #[test]
    fn drama_resets_parenthesis_depth_at_each_speech_piece() {
        for tag in ["[pause 500]", "[rate:0.75]", "sil<[300]>"] {
            let text = format!("\u{1f600} Intro (unfinished {tag} (say 12 softly) 3 （say 12 softly） (in (say 12 softly))");
            let expected = format!("\u{1f600} Intro (unfinished {tag} (say 12 softly) three （say 12 softly） (in (say twelve softly))");
            assert_eq!(spell(&text, "en", "en", true).unwrap(), expected);
            assert_eq!(spell(&expected, "en", "en", true).unwrap(), expected);
        }
    }

    #[test]
    fn protected_ranges_and_identifiers_do_not_hide_speech() {
        let fixed = "09:15-10:30 123-ABC 1234-001-002 001/02/2026 12/003/2026";
        let input = format!("{fixed} 1 < 2 and 3 > 0");
        let expected = format!("{fixed} one < two and three > zero");
        assert_eq!(spell(&input, "en", "ru", false).unwrap(), expected);
        assert_eq!(spell(&expected, "en", "ru", false).unwrap(), expected);
        assert_eq!(spell("https://example.org/42，气温5°C。", "auto", "en", false).unwrap(),
            "https://example.org/42，气温五摄氏度。");
        for locale in ["es-MX", "es-US"] {
            assert_eq!(spell("1.5", "es", locale, false).unwrap(), "uno punto cinco");
        }
    }

    #[test]
    fn xml_references_and_version_suffixes_are_opaque() {
        let raw = "<speak>A&#160;B &#x20; v1.2.3+42 v1.2.3-rc.1 1.2.3-rc.2+15 2</speak>";
        let expected = raw.replace(" 2</", " two</");
        assert_eq!(spell(raw, "en", "en", false).unwrap(), expected);
        assert_eq!(spell(&expected, "en", "en", false).unwrap(), expected);
    }

    #[test]
    fn fractional_magnitudes_and_regional_subtags() {
        for (lang, raw, expected) in [
            ("en", ".5°C", "zero point five degrees Celsius"),
            ("es", "-,05", "menos cero coma cero cinco"),
            ("zh-Hant-TW", "-.5°C", "零下零點五攝氏度"),
            ("zh_Hant_HK", "1.5°F", "一點五華氏度"),
        ] {
            assert_eq!(spell(raw, lang, "en", false).unwrap(), expected);
        }
        for locale in ["es-PR", "es-DO", "es-PE", "es-PA"] {
            assert_eq!(spell("1,234", "es", locale, false).unwrap(), "mil doscientos treinta y cuatro");
            assert_eq!(spell("1,234.5", locale, "es-ES", false).unwrap(), "mil doscientos treinta y cuatro punto cinco");
        }
        assert_eq!(spell("1.5°C", "zh", "zh-Hant-TW", false).unwrap(), "一點五攝氏度");
    }

    #[test]
    fn chinese_dates_are_validated_whole_before_replacement() {
        let raw = "2025 年 2 月 29 日，2026年2月300日，2024 年 2 月 29 日，共3人";
        let expected = "2025 年 2 月 29 日，2026年2月300日，二零二四 年 二 月 二十九 日，共三人";
        assert_eq!(spell(raw, "auto", "en", false).unwrap(), expected);
        assert_eq!(spell(expected, "auto", "en", false).unwrap(), expected);
    }

    #[test]
    fn range_separators_survive_formatting_and_repeated_processing() {
        for (lang, raw, expected) in [
            ("en", "**2**-5", "**two**-five"),
            ("en", "<emphasis>2</emphasis>-5", "<emphasis>two</emphasis>-five"),
            ("zh", "3−2", "三−二"),
            ("zh", "−3−2", "负三−二"),
        ] {
            assert_eq!(spell(raw, lang, "en", false).unwrap(), expected);
            assert_eq!(spell(expected, lang, "en", false).unwrap(), expected);
        }
    }

    #[test]
    fn identifiers_and_degree_ranges() {
        let raw = "A12-34 12-34B 2-5 2°-5° 2°C-5°C";
        let expected = "A12-34 12-34B two-five two degrees-five degrees two degrees Celsius-five degrees Celsius";
        assert_eq!(spell(raw, "en", "ru", false).unwrap(), expected);
        assert_eq!(spell(expected, "en", "ru", false).unwrap(), expected);
    }

    #[test]
    fn unit_words_follow_the_locale() {
        assert_eq!(spell("1 °C; 21°; 31°; 1; 1,5°", "es", "en", false).unwrap(),
            "un grado Celsius; veintiún grados; treinta y un grados; uno; uno coma cinco grados");
        for region in ["zh-TW", "zh-HK"] {
            assert_eq!(spell("-1.5°C; -5; 2°F", "zh", region, false).unwrap(), "零下一點五攝氏度; 負五; 二華氏度");
        }
        assert_eq!(spell("气温-5°С", "auto", "en", false).unwrap(), "气温零下五摄氏度");
    }

    #[test]
    fn quoted_attributes_and_formatted_directions() {
        let raw = r#"<sub alias="тест > 12">5</sub> <say-as detail='x > 7'>12</say-as>"#;
        assert_eq!(spell(raw, "auto", "en", false).unwrap(), raw.replace(">5<", ">five<"));
        let cue = "(say **12** softly) （say **12** softly）";
        assert_eq!(spell(cue, "en", "ru", true).unwrap(), cue);
        assert_eq!(spell(cue, "en", "ru", false).unwrap(), cue.replace("12", "twelve"));
        let nested = "(said (say **12** softly))";
        assert_eq!(spell(nested, "en", "ru", true).unwrap(), nested.replace("12", "twelve"));
    }

    #[test]
    fn only_outer_drama_directions_are_protected() {
        let raw = "\u{1f600} 1 (say 12 softly) （say 12 softly） (say 12 softly please) (2020) (90°)\n2 (in (say 12 softly)) (say 12 softly) ) (say 12 softly";
        let expected = "\u{1f600} one (say 12 softly) （say 12 softly） (say twelve softly please) (two thousand and twenty) (ninety degrees)\ntwo (in (say twelve softly)) (say 12 softly) ) (say twelve softly";
        assert_eq!(spell(raw, "en", "ru", true).unwrap(), expected);
        assert_eq!(spell(expected, "en", "ru", true).unwrap(), expected);
        assert_eq!(spell(raw, "en", "ru", false).unwrap(), expected.replace("12", "twelve"));
    }
}
