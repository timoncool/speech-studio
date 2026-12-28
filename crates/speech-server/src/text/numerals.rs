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

    fn date(&self, raw: &str, mut decorate: impl FnMut(&str, String) -> String) -> Option<String> {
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
        let (year_field, month_field, day_field) = (*year, *month, *day);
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
                let year = decorate(year_field, self.digits(year)?);
                let month = decorate(month_field, self.count(&date.month().to_string())?);
                let day = decorate(day_field, self.count(day)?);
                if chinese {
                    let mut gaps = raw.split(|c: char| c.is_ascii_digit()).filter(|s| !s.is_empty());
                    return Some(format!("{year}{}{month}{}{day}{}", gaps.next()?, gaps.next()?, gaps.next()?));
                }
                return Some(format!("{year}年{month}月{day}日"));
            }
            _ => return None,
        };
        let month = decorate(month_field, months.split_whitespace().nth(month)?.to_owned());
        if self.base == "ru" {
            let day = decorate(day_field, ordinal(&day_number, Case::Nom, Gender::Neut, false));
            let year = decorate(year_field, ordinal(&year_number, Case::Gen, Gender::Masc, false));
            return Some(format!("{day} {month} {year} года"));
        }
        let lang = get_lang_by_key(self.key())?;
        if self.base == "en" {
            let day = decorate(day_field, lang.to_ordinal(&day_number).ok()?);
            let year = decorate(year_field, lang.to_year(&year_number).ok()?);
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
        let day = decorate(day_field, day);
        let year = decorate(year_field, self.count(year)?);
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

    fn number(&self, raw: &str, unit: &str) -> Option<(&'static str, String, String)> {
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
        let sign = if !negative { "" } else if base == "zh" && !scale.is_empty() { "零下" } else { minus };
        if !unit.is_empty() {
            if base == "zh" {
                return Some((sign, words, format!("{scale}度")));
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
            let link = if matches!(base, "es" | "fr" | "pt") && fraction.is_empty() && integer.ends_with("000000") {
                "de "
            } else {
                ""
            };
            return Some((sign, words, format!("{link}{degree}{scale}")));
        }
        Some((sign, words, String::new()))
    }
}

// Only non-speech is hidden from script detection. A slash can also join words (км/ч).
static OPAQUE: LazyLock<Regex> = LazyLock::new(|| {
    let spans = concat!(
        r#"(?i:<say-as\b(?:[^<>"']|"[^"]*"|'[^']*')*>(?s:.*?)</say-as\s*>)|"#,
        r#"(?P<inline>(?i:</?(?:emphasis|strong|em|b|i|whisper|slow|prosody|span|voice|lang|mark)(?:\s(?:[^<>"']|"[^"]*"|'[^']*')*)?/?>))|"#,
        r#"<(?:/?[A-Za-z_:][\w.:-]*|\||\[|!|\?)(?:[^<>"']|"[^"]*"|'[^']*')*>|"#,
        r"\[\[[^\[\]]+\]\]|\{\\[^{}]*\}|",
        r"&#(?:[0-9]+|[xX][0-9a-fA-F]+);"
    );
    Regex::new(&format!("(?:{})|{spans}", markup::PAUSE.as_str())).expect("speech markup")
});

static IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| {
    let spans = concat!(
        r#"(?:[a-zA-Z]:[\\/]|\\{1,2}|\.\.?[\\/]|(?-u:\B)/[\p{L}_][\w.-]*/)[^\s<>:"'|?*\[\]，。！？；、]+|"#,
        r"(?i:(?:(?:[a-z]+://)?\[(?P<bracket>[0-9a-f.]*:[0-9a-f:.]*:[0-9a-f:.]*)(?:%[\w.-]+)?\](?::[0-9]+)?|",
        r"(?:{domain}|localhost):[0-9]+)(?:[/?#]{tail})?|",
        r"(?:[a-z]+://|www\.|{domain}[/?#]|",
        r"(?:[0-9]{1,3}\.){3}[0-9]{1,3}(?::[0-9]+)?[/?#]){tail})|",
        r"[0-9]+(?:[._-][0-9]+)*\.[a-zA-Z][a-zA-Z0-9]{0,15}(?-u:\b)|",
        r"[\w.+-]+@[\w.-]+|",
        r"(?P<ipv6>(?:[0-9A-Fa-f]{0,4}:){2,8}[0-9A-Fa-f]{0,4}(?:\.[0-9]{1,3}){0,3})",
        r"(?:%[\w.-]+)?(?:/[0-9]{1,3})?"
    );
    let tail = r#"(?:[^\s<>\[\]【】{}，。！？；：、（）()»”"』」]|\((?:[^()\s<>\[\]]|\([^()\s<>\[\]]*\))*\)|(?:\[[\w.-]*\])+=)*"#;
    let domain = r"(?:[\p{L}\p{M}0-9-]+\.)+(?:\p{L}{2,}|xn--[a-z0-9-]+)";
    let spans = spans.replace("{domain}", domain).replace("{tail}", tail);
    Regex::new(&spans).expect("paths, addresses and links")
});

static STRUCTURED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"[\[\]]|[.,…]{2,}|",
        r"(?:[0-9]{1,3}(?:[, .\x{a0}\x{202f}][0-9]{3})+(?:[.,][0-9]+)?|",
        r"[0-9]{1,2}(?:,[0-9]{2})+,[0-9]{3}(?:\.[0-9]+)?|",
        r"[0-9]+(?:[.,][0-9]*)?|[.,][0-9]+)[eE][+−-]?[0-9]+|",
        r"[0-9]{1,3}(?:[, \x{a0}\x{202f}.][0-9]{3})+(?:[.,][0-9]+)?(?:[-−/][0-9]*)?[_\p{L}--\p{Han}][-\w/--\p{Han}]*|",
        r"(?P<year_note>(?:[0-9]+[ \x{a0}\x{202f}]+)?\([0-9]{4}\)[ \x{a0}\x{202f}]+)",
        r"(?:[0-9]{4}[./-][0-9]{1,2}[./-][0-9]{1,2}|[0-9]{1,2}[./-][0-9]{1,2}[./-][0-9]{4})|",
        r"\+[1-9][0-9]{0,2}[ \x{a0}\x{202f}.-]?\(0\)[ \x{a0}\x{202f}.-]?",
        r"(?:[0-9]{7,12}|[0-9]{1,4}(?:[ \x{a0}\x{202f}.-][0-9]{4}){2}|",
        r"[0-9]{1,2}(?:[ \x{a0}\x{202f}.-][0-9]{2}){4}|[0-9]{3,5}[ \x{a0}\x{202f}.-][0-9]{5,8})(?-u:\b)|",
        r"(?:(?:\+?[0-9]{1,3}[ \x{a0}\x{202f}.-]?)?\([0-9]{2,5}\)[ \x{a0}\x{202f}.-]?|",
        r"\+[0-9]{1,3}[ \x{a0}\x{202f}.-][0-9]{2,4}[ \x{a0}\x{202f}.-])",
        r"(?:[0-9]{6,9}|[0-9]{3,5}[ \x{a0}\x{202f}.-](?:[0-9]{4}|[0-9]{2}[ \x{a0}\x{202f}.-][0-9]{2}))(?-u:\b)|",
        r"\+[1-9][0-9]{7,14}(?-u:\b)|",
        // Prefer complete subscriber layouts to a longer match including the next quantity.
        r"\+[1-9][0-9]{0,2}(?:(?:[ \x{a0}\x{202f}.-][0-9]{5}){2}|",
        r"(?:[ \x{a0}\x{202f}.-][0-9]{3}){3}|",
        r"[ \x{a0}\x{202f}.-][0-9](?:[ \x{a0}\x{202f}.-][0-9]{2}){4}|",
        r"[ \x{a0}\x{202f}.-][0-9]{3}(?:[ \x{a0}\x{202f}.-][0-9]{2}){3})(?-u:\b)|",
        r"(?P<international>\+[1-9][0-9]{0,2}[ \x{a0}\x{202f}.-][0-9]{1,5}",
        r"(?:[ \x{a0}\x{202f}.-][0-9]{2,5}){1,6})(?-u:\b)|",
        r"(?-u:\b)[0-9]{3}[ \x{a0}\x{202f}-][0-9]{3}[ \x{a0}\x{202f}-][0-9]{4}(?-u:\b)|",
        r"[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt][0-9]{2}:[0-9]{2}(?::[0-9]{2})?",
        r"(?:[.,][0-9]+)?(?:[Zz]|[+-][0-9]{2}:?[0-9]{2})?|",
        r"[vV][0-9]+(?:\.[0-9]+)+(?:[-+][0-9A-Za-z.-]+)*|",
        r"[0-9]+(?:\.[0-9]+)+/[0-9a-zA-Z_][0-9a-zA-Z_./-]*|",
        r"[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+)+|",
        r"[a-zA-Z_\p{Cyrillic}][a-zA-Z_0-9\p{Cyrillic}-]*/[a-zA-Z_0-9\p{Cyrillic}/-]+|",
        r"[0-9]+(?:[.,][0-9]+)?(?:[/−-][0-9]+)*[/−-][0-9]*[a-zA-Z_\p{Cyrillic}][-\w/--\p{Han}]*|",
        r"(?P<time>[0-9]+:[0-9]+(?::[0-9]+)?)|",
        r"(?:[0-9]{4}(?:-[0-9]+[./]|/[0-9]+[.-]|\.[0-9]+[/-])[0-9]+|",
        r"[0-9]+(?:-[0-9]+[./]|/[0-9]+[.-]|\.[0-9]+[/-])[0-9]{4})|",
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
        r"[_\p{{L}}--\p{{Han}}][-−]?[0-9]+(?:[-−.,][0-9]+)*|(?P<number>[-−]?(?:{magnitude}))(?:[ \x{{a0}}\x{{202f}}]*(?P<unit>°[CСF]?|℃|℉))?"
    )).expect("number and optional degree unit")
}

static COMMA_DECIMAL: LazyLock<Regex> = LazyLock::new(|| {
    number_pattern(r"(?:[0-9]+(?:[ \x{a0}\x{202f}][0-9]{3}(?-u:\b))*|[.,][0-9]+)(?:[.,][0-9]+)*")
});
static DOT_DECIMAL: LazyLock<Regex> = LazyLock::new(|| {
    number_pattern(r"(?:[0-9]{1,3}(?:,[0-9]{3}|[ \x{a0}\x{202f}][0-9]{3}(?-u:\b))+|[0-9]+)(?:\.[0-9]+)?|\.[0-9]+")
});
static INDIAN_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    number_pattern(r"(?:[0-9]{1,2}(?:[, \x{a0}\x{202f}][0-9]{2})*|[0-9]{3})(?:,[0-9]{3}|[ \x{a0}\x{202f}][0-9]{3}(?-u:\b))(?:\.[0-9]+)?|[0-9]*\.[0-9]+|[0-9]+")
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
        "<".repeat(caps[0].len())
    });
    let mut limited_accents: Vec<_> = markup::ACCENT.captures_iter(source).map(|accent| {
        let inner = accent.get(1).unwrap();
        (inner.range(), 80 - inner.as_str().chars().count())
    }).collect();
    if drama {
        let remarks = drama_remarks(source, language);
        for span in remarks {
            let blank = "<".repeat(span.len());
            speech.to_mut().replace_range(span, &blank);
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
        for tag in formatting.iter().cloned().chain(std::iter::once(source.len()..source.len())) {
            visible.push_str(&speech[from..tag.start]);
            offsets.extend(from..tag.start);
            from = tag.end;
        }
        speech = std::borrow::Cow::Owned(visible);
    }
    let original = |byte: usize| if offsets.is_empty() { byte } else { offsets[byte] };
    let projected = speech;
    let mut speech = IDENTIFIER.replace_all(&projected, |caps: &regex::Captures| {
        if caps.name("ipv6").or_else(|| caps.name("bracket"))
            .is_some_and(|ip| ip.as_str().parse::<std::net::Ipv6Addr>().is_err())
        {
            return caps[0].to_owned();
        }
        "!".repeat(caps[0].len())
    });
    let mut event_locale = None;
    if drama {
        static EVENT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\[\+?\p{L}[\p{L}+ '-]*\]").expect("Drama point event candidate")
        });
        if let std::borrow::Cow::Owned(masked) = EVENT.replace_all(&speech, |caps: &regex::Captures| {
            let plain = markup::STRESS.replace_all(&caps[0], "$1");
            if !plain.contains('+') && plain.chars().count() <= 41 {
                if event_locale.is_none() {
                    event_locale = Locale::resolve(&plain, language, "");
                }
                "!".repeat(caps[0].len())
            } else {
                caps[0].to_owned()
            }
        }) {
            speech = std::borrow::Cow::Owned(masked);
        }
    }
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
    // An authored bracket may become a point event after spelling. Detect its language
    // independently so that this change cannot switch the language of surrounding speech.
    let mut brackets = Vec::new();
    let mut evidence = std::borrow::Cow::Borrowed(speech);
    if drama && (language.trim().is_empty() || language.trim().eq_ignore_ascii_case("auto")) {
        static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\[\]]+\]").expect("bracketed speech"));
        for m in BRACKETS.find_iter(speech) {
            if Locale::resolve(m.as_str(), language, "").is_some() {
                let local = Locale::resolve(m.as_str(), language, user_locale)?;
                brackets.push((m.range(), local));
                evidence.to_mut().replace_range(m.range(), &"!".repeat(m.len()));
            }
        }
    }
    let detected = Locale::resolve(&evidence, language, user_locale);
    let spoken_locale = detected.as_ref().or_else(|| brackets.first().map(|(_, local)| local));
    // An event can establish an unchanged preview, never the language of a spoken quantity.
    let locale = spoken_locale.or(event_locale.as_ref())?;
    let locale_at = |at: usize| {
        let index = brackets.partition_point(|(span, _)| span.end <= at);
        brackets.get(index).filter(|(span, _)| span.contains(&at)).map_or(locale, |(_, local)| local)
    };
    let mut output = String::with_capacity(text.len());
    let mut last = 0;
    let mut number_end = None;
    // Bound number matching to gaps so a leading decimal cannot take the start of a date or time.
    let mut cursor = 0;
    static MEASUREMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[0-9]+(?:[.,][0-9]+)?(?:[-−–—][0-9]+(?:[.,][0-9]+)?)?[ \x{a0}\x{202f}]*[°℃℉]").expect("measurement or range")
    });
    static CLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[0-9]+:[0-9]+").expect("time start"));
    static DATE_START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"\A{}", ENDPOINT.as_str())).expect("date start")
    });
    let mut scan = 0;
    let mut spans = std::iter::from_fn(|| {
        let caps = STRUCTURED.captures_at(speech, scan)?;
        let mut span = caps.get(0).unwrap().range();
        if let Some(note) = caps.name("year_note") {
            span.end = note.end();
        }
        if let Some(phone) = caps.name("international") {
            let mut digits = 0;
            let mut pairs = 0;
            let mut from = span.start;
            for group in phone.as_str().split([' ', '\u{a0}', '\u{202f}', '.', '-']) {
                let width = group.trim_start_matches('+').len();
                let next = &speech[from..];
                // A comma after the last group can introduce a separate list item.
                let complete = pairs >= 4 || pairs >= 3 && digits >= 11;
                let comma_after_phone = from + group.len() == phone.end() && next[group.len()..].starts_with(',')
                    && (locale_at(from).decimal != ',' || !complete);
                if digits >= 8 && (CLOCK.is_match(next) || !comma_after_phone && MEASUREMENT.is_match(next)
                    || DATE_START.is_match(next) || complete || pairs >= 3 && width != 2)
                {
                    break;
                }
                digits += width;
                pairs = if width == 2 { pairs + 1 } else { 0 };
                span.end = from + group.len();
                if span.end == phone.end() {
                    break;
                }
                from = span.end + speech[span.end..].chars().next().unwrap().len_utf8();
            }
        }
        // Resume at the accepted boundary, not at the end of a greedy phone candidate.
        scan = span.end;
        Some((span, caps))
    }).peekable();
    let spans = std::iter::from_fn(|| {
        let (mut span, caps) = spans.next()?;
        // A fractional timestamp cannot consume the first field of a neighboring time or date.
        if caps.name("time").is_some() {
            let limit = spans.peek().map_or(speech.len(), |(next, _)| next.start);
            if let Some(tail) = speech[span.end..limit].strip_prefix([',', '.']) {
                let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
                if digits > 0 {
                    let seconds = speech[span.clone()].matches(':').count() == 2;
                    let fraction = seconds && (tail[digits..].starts_with(',') || !MEASUREMENT.is_match(tail));
                    span.end += if fraction { 1 + digits } else { 1 };
                }
            }
        }
        Some((span, caps))
    }).filter_map(|(span, caps)| {
        if caps.name("year_note").is_some() {
            return None;
        }
        if caps.name("international").is_some() {
            let digits = speech[span.clone()].bytes().filter(u8::is_ascii_digit).count();
            return (8..=15).contains(&digits).then_some((span, false));
        }
        if let Some(dotted) = caps.name("dotted") {
            let raw = dotted.as_str();
            let fraction = speech[span.end..].strip_prefix(',')
                .is_some_and(|tail| tail.starts_with(|c: char| c.is_ascii_digit()));
            // Return the entire magnitude (including sign, fraction and unit) to the number parser.
            // An unambiguous address without a decimal suffix stays opaque even in comma locales.
            if locale_at(span.start).decimal == ',' && raw.split('.').skip(1).all(|group| group.len() == 3)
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
        let local = locale_at(offset);
        let numbers = match (local.key(), local.decimal) {
            ("en_IN", _) => &*INDIAN_NUMBER,
            (_, ',') => &*COMMA_DECIMAL,
            _ => &*DOT_DECIMAL,
        };
        numbers.captures_iter(&speech[offset..span.start]).filter_map(move |caps| {
            let token = caps.get(0).unwrap();
            let unit = caps.name("unit").map_or("", |m| m.as_str());
            let number_end = offset + caps.name("number")?.end();
            Some((offset + token.start()..offset + token.end(), Some((number_end, unit))))
        }).chain(date.then_some((span, None)))
    });
    'candidate: for (token, number) in candidates {
        let locale = locale_at(token.start);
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
        let mut first = original(start);
        let mut after = original(token.end - 1) + 1;
        let mut decorated = false;
        let words = if let Some((end, unit)) = number {
            if let Some(endpoint) = range {
                start = token.end - endpoint.len();
                first = original(start);
            }
            locale.number(&text[start..end], unit)
        } else {
            // Keep source coordinates separate from the localized order of year, month and day.
            let mut fields = Vec::new();
            let Some(template) = locale.date(&text[token.clone()], |field, word| {
                let at = field.as_ptr() as usize - text.as_ptr() as usize;
                fields.push((original(at)..original(at + field.len() - 1) + 1, word));
                format!("\u{e000}{}", fields.len() - 1)
            }) else { continue };
            if fields.iter().any(|(_, word)| word.is_empty() || word.contains(|c: char| c.is_ascii_digit())) {
                continue;
            }
            let mut parts = template.split('\u{e000}');
            let lead = parts.next().unwrap();
            let mut ordered = Vec::new();
            for part in parts {
                let index = (part.as_bytes()[0] - b'0') as usize;
                let (field, word) = &fields[index];
                ordered.push((field, word.clone(), &part[1..]));
            }
            // Assign each source tag to one side of a localized field before emitting any markup.
            let internal = formatting.partition_point(|tag| tag.start < after)
                - formatting.partition_point(|tag| tag.end <= first);
            if internal > 0 && !chinese_date {
                let mut begin = formatting.partition_point(|tag| tag.end <= first);
                let mut boundary = first;
                while begin > 0 && formatting[begin - 1].end == boundary {
                    begin -= 1;
                    boundary = formatting[begin].start;
                }
                let mut stop = formatting.partition_point(|tag| tag.start < after);
                boundary = after;
                while stop < formatting.len() && formatting[stop].start == boundary {
                    boundary = formatting[stop].end;
                    stop += 1;
                }
                let tags = &formatting[begin..stop];
                let mut destinations = vec![None; tags.len()];
                let mut stack: Vec<usize> = Vec::new();
                for (index, tag) in tags.iter().enumerate() {
                    let mark = &source[tag.clone()];
                    if mark.ends_with("/>") {
                        // Adjacent tags share the same projected boundary, even inside a scope.
                        let at = offsets.partition_point(|&byte| byte < tag.start);
                        destinations[index] = ordered.iter().enumerate().find_map(|(field, (span, _, _))| {
                            if at < offsets.len() && offsets[at] == span.start {
                                Some((field, true))
                            } else if at > 0 && offsets[at - 1] + 1 == span.end {
                                Some((field, false))
                            } else {
                                None
                            }
                        });
                        continue;
                    }
                    if !mark.starts_with("</") && !(mark == "**" && stack.last().is_some_and(|&i| &source[tags[i].clone()] == "**")) {
                        stack.push(index);
                        continue;
                    }
                    let Some(open_index) = stack.pop() else { continue };
                    let open = &tags[open_index];
                    // An enclosing scope also covers localized articles and year suffixes.
                    if open.end <= original(start) && tag.start > original(token.end - 1) {
                        continue;
                    }
                    let covers = |field: &std::ops::Range<usize>| open.end <= field.start && field.end <= tag.start;
                    let Some(lo) = ordered.iter().position(|(f, _, _)| covers(f)) else { continue };
                    let hi = ordered.iter().rposition(|(f, _, _)| covers(f)).unwrap();
                    if open.start < last || !ordered[lo..=hi].iter().all(|(f, _, _)| covers(f)) {
                        continue;
                    }
                    destinations[open_index] = Some((lo, true));
                    destinations[index] = Some((hi, false));
                    first = first.min(open.start);
                    after = after.max(tag.end);
                }
                let mut prefixes = vec![String::new(); ordered.len()];
                for (tag, destination) in tags.iter().zip(destinations) {
                    if tag.end <= first || tag.start >= after {
                        continue;
                    }
                    let Some((field, before)) = destination else { continue 'candidate };
                    let target = if before { &mut prefixes[field] } else { &mut ordered[field].1 };
                    target.push_str(&source[tag.clone()]);
                }
                for ((_, word, _), prefix) in ordered.iter_mut().zip(prefixes) {
                    word.insert_str(0, &prefix);
                }
                decorated = true;
            }
            let mut rendered = lead.to_owned();
            for (_, word, suffix) in ordered {
                rendered.push_str(&word);
                rendered.push_str(suffix);
            }
            Some(("", rendered, String::new()))
        };
        if let Some((sign, words, degree)) = words.filter(|(_, w, _)| !w.is_empty() && (number.is_none() || !w.contains(|c: char| c.is_ascii_digit()))) {
            spoken_locale?;
            let sign_len = if sign.is_empty() { 0 } else { text[start..].chars().next().unwrap().len_utf8() };
            let magnitude_start = original(start + sign_len);
            let (end, unit) = number.unwrap_or((token.end, ""));
            let magnitude_end = original(end - 1) + 1;
            let unit_start = if unit.is_empty() { after } else { original(token.end - unit.len()) };
            let raw = &text[start + sign_len..end];
            let mut cuts = Vec::new();
            if !decorated && magnitude_end - magnitude_start != raw.len() {
                // Anchor markup to the same calendar markers or decimal components in the reading.
                let mut anchors = vec![(0, 0)];
                let mut fraction_start = None;
                if chinese_date {
                    for (at, marker) in raw.match_indices(['年', '月', '日', '号', '號']) {
                        let spoken = words.find(marker).unwrap();
                        anchors.extend([(at, spoken), (at + marker.len(), spoken + marker.len())]);
                    }
                } else if let Some((integer, fraction)) = raw.split_once(locale.decimal) {
                    let digits = integer.replace([' ', '\u{a0}', '\u{202f}', '.', ','], "");
                    let head = locale.count(if digits.is_empty() { "0" } else { &digits });
                    if let (Some(head), Some(tail)) = (head, locale.digits(fraction)) {
                        if words.starts_with(&head) && words.ends_with(&tail) {
                            let first_digit = integer.len() + 1;
                            fraction_start = Some(first_digit);
                            let tail_start = words.len() - tail.len();
                            if !integer.is_empty() {
                                anchors.push((integer.len(), head.len()));
                            }
                            anchors.push((first_digit, tail_start));
                            for (index, (at, _)) in tail.char_indices()
                                .filter(|&(at, c)| if locale.base == "zh" { at != 0 } else { c == ' ' })
                                .enumerate()
                            {
                                anchors.push((first_digit + index + 1, tail_start + at));
                            }
                        }
                    }
                }
                anchors.push((raw.len(), words.len()));
                for (at, _) in raw.char_indices().skip(1) {
                    let byte = start + sign_len + at;
                    let gap = original(byte - 1) + 1..original(byte);
                    if !gap.is_empty() {
                        let i = anchors.partition_point(|&(pos, _)| pos < at);
                        let (pos, target) = anchors[i];
                        // A digit inside a cardinal need not correspond to a distinct word.
                        if at != pos {
                            continue 'candidate;
                        }
                        // Between fractional digits the separator belongs outside both scopes.
                        if fraction_start.is_some_and(|first| at > first) && words[target..].starts_with(' ') {
                            let begin = formatting.partition_point(|tag| tag.end <= gap.start);
                            let stop = formatting.partition_point(|tag| tag.start < gap.end);
                            let mut position = target;
                            for tag in &formatting[begin..stop] {
                                let mark = &source[tag.clone()];
                                let closes = mark.starts_with("</") || mark == "**"
                                    && limited_accents.binary_search_by_key(&tag.start, |(span, _)| span.end).is_ok();
                                if !closes {
                                    position = target + 1;
                                }
                                cuts.push((position, tag.clone()));
                            }
                        } else {
                            cuts.push((target, gap));
                        }
                    }
                }
            }
            let checkpoint = output.len();
            output.push_str(&source[last..first]);
            output.push_str(sign);
            if !decorated {
                output.push_str(&source[first + sign_len..magnitude_start]);
            }
            let mut written = 0;
            for (at, gap) in cuts {
                output.push_str(&words[written..at]);
                output.push_str(&source[gap]);
                written = at;
            }
            output.push_str(&words[written..]);
            if !degree.is_empty() {
                output.push_str(&source[magnitude_end..unit_start]);
                if locale.base != "zh" && end == token.end - unit.len() {
                    output.push(' ');
                }
                if after - unit_start == unit.len() {
                    output.push_str(&degree);
                } else {
                    let scale_start = original(token.end - unit.len() + '°'.len_utf8());
                    let tags = &source[unit_start + '°'.len_utf8()..scale_start];
                    if let Some((degrees, scale)) = degree.split_once(' ') {
                        output.push_str(degrees);
                        output.push(' ');
                        output.push_str(tags);
                        output.push_str(scale);
                    } else {
                        output.push_str(tags);
                        output.push_str(&degree);
                    }
                }
            }
            // Expanding past ACCENT's limit changes the visible token boundaries on a second pass.
            let index = limited_accents.partition_point(|(span, _)| span.end <= first);
            let stop = limited_accents.partition_point(|(span, _)| span.start < after);
            if index < stop {
                let added = output[checkpoint + first - last..].chars().count().saturating_sub(source[first..after].chars().count());
                if limited_accents[index..stop].iter().any(|(_, remaining)| added > *remaining) {
                    output.truncate(checkpoint);
                    continue;
                }
                for (_, remaining) in &mut limited_accents[index..stop] {
                    *remaining -= added;
                }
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
    fn structural_scopes_separate_speech_and_enclose_generated_date_words() {
        for (language, input, expected) in [
            ("en-GB", "<speak>2026-<emphasis>04</emphasis>-03</speak>",
                "<speak>the third of <emphasis>April</emphasis> twenty twenty-six</speak>"),
            ("ru", "<speak><prosody>2026-**12**-11</prosody></speak>",
                "<speak><prosody>одиннадцатое **декабря** две тысячи двадцать шестого года</prosody></speak>"),
            ("en", "<s>2</s><s>5</s>", "<s>two</s><s>five</s>"),
            ("en", "<p>2</p><p>5</p>", "<p>two</p><p>five</p>"),
            ("en-GB", r#"31/<mark name="middle"/>02/2026 2"#, r#"31/<mark name="middle"/>02/2026 two"#),
            ("en", "**2**1; 1.**3**1", "**2**1; one point **three** one"),
            ("en", "<em>1</em>23°C", "<em>1</em>23°C"),
        ] {
            let result = spell(input, language, "en", false).unwrap();
            assert_eq!(result, expected, "{input}");
            assert_eq!(spell(&result, language, "en", false).unwrap(), result);
        }
    }

    #[test]
    fn complete_identifiers_do_not_capture_the_next_quantity() {
        for (language, input, expected) in [
            ("en", "+351 912 345 678 20 miles", "+351 912 345 678 twenty miles"),
            ("auto", "编号123-ABC有2件", "编号123-ABC有二件"),
            ("zh", "编号1,234-ABC有2件", "编号1,234-ABC有二件"),
            ("ru", "пример.рф/42?page=5 2", "пример.рф/42?page=5 два"),
            ("ru", "пример.рф:8080/42#5 2", "пример.рф:8080/42#5 два"),
            ("en", "1e+10 2.5E-12 .3e4 2", "1e+10 2.5E-12 .3e4 two"),
            ("ru", "1,5E+10 2", "1,5E+10 два"),
        ] {
            let result = spell(input, language, "en", false).unwrap();
            assert_eq!(result, expected, "{input}");
            assert_eq!(spell(&result, language, "en", false).unwrap(), result);
        }
    }

    #[test]
    fn scope_and_fraction_boundaries_survive_preview() {
        for (language, input, expected) in [
            ("en-GB", r#"31/<voice name="Alex">02</voice>/2026 2"#, r#"31/<voice name="Alex">02</voice>/2026 two"#),
            ("en-GB", r#"31/<lang xml:lang="en">02</lang>/2026"#, r#"31/<lang xml:lang="en">02</lang>/2026"#),
            ("en", "1.**3**1", "one point **three** one"),
            ("en", ".3**1**", "zero point three **one**"),
            ("en", "1.<em>3</em><b>1</b>", "one point <em>three</em> <b>one</b>"),
            ("zh", "<emphasis>2026年</emphasis>12月11日", "<emphasis>二零二六年</emphasis>十二月十一日"),
            ("zh", "2026年**12月**11日", "二零二六年**十二月**十一日"),
        ] {
            let result = spell(input, language, "en", false).unwrap();
            assert_eq!(result, expected, "{input}");
            assert_eq!(spell(&result, language, "en", false).unwrap(), result);
        }
    }

    #[test]
    fn structured_tokens_leave_spoken_quantities_outside() {
        for (input, expected) in [
            ("12.5-ABC 12,5-ABC 2", "12.5-ABC 12,5-ABC two"),
            ("192.168.1.1:8080/?page=42 2", "192.168.1.1:8080/?page=42 two"),
            ("192.168.1.1/42#3 2", "192.168.1.1/42#3 two"),
            ("+55 (11) 91234-5678 2", "+55 (11) 91234-5678 two"),
            ("+34 612 34 56 78 20 miles", "+34 612 34 56 78 twenty miles"),
            ("(2020) 2026.12.11", "(two thousand and twenty) the eleventh of December twenty twenty-six"),
            ("At 09:15,2 passengers boarded", "At 09:15,two passengers boarded"),
        ] {
            let result = spell(input, "en-GB", "en", false).unwrap();
            assert_eq!(result, expected, "{input}");
            assert_eq!(spell(&result, "en-GB", "en", false).unwrap(), result);
        }
        for tail in ["09:15", "A12", "12.5-ABC"] {
            let result = spell(&format!("[глава 2] {tail}"), "auto", "de", true).unwrap();
            assert_eq!(result, format!("[глава два] {tail}"));
            assert_eq!(spell(&result, "auto", "de", true).unwrap(), result);
        }
        assert_eq!(spell("[вздыхает] 2", "auto", "de", true), None);
    }

    #[test]
    fn calendar_scopes_follow_their_fields_without_validating_attribute_digits() {
        for (lang, input, expected) in [
            ("en-GB", r#"<emphasis><mark name="x"/>2026</emphasis>-04-03"#,
                r#"the third of April <emphasis><mark name="x"/>twenty twenty-six</emphasis>"#),
            ("en-GB", r#"<speak>03/<mark name="x"/>04/2026</speak>"#,
                r#"<speak>the third of <mark name="x"/>April twenty twenty-six</speak>"#),
            ("en-GB", r#"03/<em>04<mark name="1"/></em><mark name="2"/>/2026"#,
                r#"the third of <em>April<mark name="1"/></em><mark name="2"/> twenty twenty-six"#),
            ("en-GB", r#"03/0<mark name="x"/>4/2026"#, r#"03/0<mark name="x"/>4/2026"#),
            ("en-GB", r#"31/<mark name="x"/>02/2026"#, r#"31/<mark name="x"/>02/2026"#),
            ("en-GB", "**2026**-<emphasis>04-03</emphasis>",
                "the <emphasis>third of April</emphasis> **twenty twenty-six**"),
            ("en-GB", r#"<prosody rate="90%">2026</prosody>-04-03"#,
                r#"the third of April <prosody rate="90%">twenty twenty-six</prosody>"#),
            ("en-GB", "<strong>**2026**</strong>-04-03", "the third of April <strong>**twenty twenty-six**</strong>"),
            ("zh", "**2026**-04-03", "**二零二六**年四月三日"),
            ("zh", "**2025**-02-29", "**2025**-02-29"),
        ] {
            let result = spell(input, lang, "en", false).unwrap();
            assert_eq!(result, expected, "{input}");
            assert_eq!(spell(&result, lang, "en", false).unwrap(), result);
        }
    }

    #[test]
    fn ambiguous_identifiers_and_phones_stop_before_spoken_neighbors() {
        for drama in [false, true] {
            for (input, expected) in [
                ("**123456789 A**12", "**123456789 A**12"),
                ("1,234-ABC 1 234-ABC 2", "1,234-ABC 1 234-ABC two"),
                ("123.com/42 2", "123.com/42 two"),
                ("2 (2020) 2026-12-11", "two (two thousand and twenty) the eleventh of December twenty twenty-six"),
                ("+33 6 12 34 56 78 20 miles", "+33 6 12 34 56 78 twenty miles"),
                ("+44 (0)20 7946 0958 2", "+44 (0)20 7946 0958 two"),
                ("+33 (0)6 12 34 56 78 2", "+33 (0)6 12 34 56 78 two"),
            ] {
                let result = spell(input, "en-GB", "en", drama).unwrap();
                assert_eq!(result, expected, "{input}");
                assert_eq!(spell(&result, "en-GB", "en", drama).unwrap(), result);
            }
            let result = spell("**123456789 (say 12** softly)", "en", "en", drama).unwrap();
            assert_eq!(spell(&result, "en", "en", drama).unwrap(), result);
        }
        let result = spell("[глава 2]", "auto", "de", true).unwrap();
        assert_eq!(result, "[глава два]");
        assert_eq!(spell(&result, "auto", "de", true).unwrap(), result);
    }

    #[test]
    fn complete_boundaries_and_reordered_markup_survive_repeated_preview() {
        for (lang, raw, expected) in [
            ("en", "(https://example.org/a(b)/42) 2", "(https://example.org/a(b)/42) two"),
            ("en", "1 234kg 1\u{a0}234kg 1\u{202f}234kg 2", "1 234kg 1\u{a0}234kg 1\u{202f}234kg two"),
            ("en", "ID-1,234 2", "ID-1,234 two"),
            ("en", "+33 6 12 34 56 78,20°C", "+33 6 12 34 56 78,twenty degrees Celsius"),
            ("en-GB", "(2020) 2026-12-11", "(two thousand and twenty) the eleventh of December twenty twenty-six"),
            ("auto", "Цена [2]", "Цена [два]"),
            ("auto", "[температура 1,5°C]", "[температура один запятая пять градуса по Цельсию]"),
            ("en-GB", "**2026**-04-03", "the third of April **twenty twenty-six**"),
            ("en-GB", "2026-**04**-03", "the third of **April** twenty twenty-six"),
            ("en", "5°**C**", "five degrees **Celsius**"),
            ("en", "5°<emphasis>C</emphasis>", "five degrees <emphasis>Celsius</emphasis>"),
            ("en", "**123456789 (say 12** softly)", "**123456789 (say 12** softly)"),
        ] {
            let result = spell(raw, lang, "en", true).unwrap();
            assert_eq!(result, expected, "{raw}");
            assert_eq!(spell(&result, lang, "en", true).unwrap(), result);
        }
    }

    #[test]
    fn structured_neighbors_and_formatting_are_stable() {
        for (lang, raw, expected) in [
            ("en", "09:15:30.500,20°C", "09:15:30.500,twenty degrees Celsius"),
            ("en", "+33 6 12 34 56 78 20-25°C", "+33 6 12 34 56 78 twenty-twenty-five degrees Celsius"),
            ("en", "1,234th 1,234kg 2", "1,234th 1,234kg two"),
            ("en", "2025-02/29 29/02-2025 2", "2025-02/29 29/02-2025 two"),
            ("auto", "（https://example.org/42）共3人", "（https://example.org/42）共三人"),
            ("auto", "[вздых+ает]共3人", "[вздых+ает]共三人"),
            ("auto", "[глава 2]共3人", "[глава два]共三人"),
            ("en", "**1**.5°C", "**one** point five degrees Celsius"),
            ("zh", "**2026**年12月11日", "**二零二六**年十二月十一日"),
        ] {
            let result = spell(raw, lang, "en", true).unwrap();
            assert_eq!(result, expected, "{raw}");
            assert_eq!(spell(&result, lang, "en", true).unwrap(), result);
        }
    }

    #[test]
    fn exact_millions_link_to_degree_units() {
        for (lang, key, unit) in [("es", "es", "grados"), ("fr", "fr", "degrés"), ("pt-BR", "pt_BR", "graus")] {
            let million = get_lang_by_key(key).unwrap().to_cardinal(&BigInt::from(1_000_000)).unwrap();
            let result = spell("1.000.000°", lang, "en", false).unwrap();
            assert_eq!(result, format!("{million} de {unit}"));
            assert_eq!(spell(&result, lang, "en", false).unwrap(), result);
        }
    }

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
        for name in ["**42**.wav", "https://example.org/<emphasis>42</emphasis>", "https://example.org/**42**"] {
            let raw = format!("{name}[pause 100] 2");
            let result = spell(&raw, "en", "en", false).unwrap();
            assert_eq!(result, format!("{name}[pause 100] two"));
            assert_eq!(spell(&result, "en", "en", false).unwrap(), result);
        }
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
            ("en", "09:15:30,500 200°C", "09:15:30,500 two hundred degrees Celsius"),
            ("en", "09:15:30.500 200°C", "09:15:30.500 two hundred degrees Celsius"),
            ("en", "−**5** °C", "minus **five** degrees Celsius"),
            ("en", "-<emphasis>5</emphasis>°", "minus <emphasis>five</emphasis> degrees"),
            ("en", "5\u{a0}°C; 5   °C", "five\u{a0}degrees Celsius; five   degrees Celsius"),
            ("zh", "−**5** °C; 5°C", "零下**五** 摄氏度; 五摄氏度"),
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
    fn scientific_notation_owns_the_complete_mantissa_and_exponent() {
        for raw in ["1,234.5e+10", "1 234,5E+10", "1.234,5e-10", "1e+10", "1,23,456.7E+5"] {
            let result = spell(&format!("{raw} 2"), "en", "en", false).unwrap();
            assert_eq!(result, format!("{raw} two"));
            assert_eq!(spell(&result, "en", "en", false).unwrap(), result);
        }
        assert_eq!(spell("1,234.5", "en", "en", false).unwrap(), "one thousand, two hundred and thirty-four point five");
    }

    #[test]
    fn international_grouping_leaves_following_quantities_alone() {
        for prefix in ["+33 6 12 34 56 78", "+351 912 345 678", "+91 98765 43210", "+34 612 34 56 78"] {
            for (tail, expected) in [
                ("20 miles", "twenty miles"),
                ("09:15", "09:15"),
                ("20°C", "twenty degrees Celsius"),
                ("20.5 °C", "twenty point five degrees Celsius"),
                ("31/02/2026", "31/02/2026"),
                ("2026-04-03", "the third of April twenty twenty-six"),
            ] {
                let result = spell(&format!("{prefix} {tail}"), "en-GB", "en", false).unwrap();
                assert_eq!(result, format!("{prefix} {expected}"));
                assert_eq!(spell(&result, "en-GB", "en", false).unwrap(), result);
            }
        }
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
        for cue in ["(тихо)", "（шёпотом）", "(тихо)[pause 500]", "(**тихо**)[rate:1]", "[вздыхает]", "[тихо вздыхает]", "[**вздыхает**]"] {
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
