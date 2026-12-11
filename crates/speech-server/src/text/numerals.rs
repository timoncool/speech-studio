use std::sync::LazyLock;

use chrono::NaiveDate;
use num_bigint::BigInt;
use num2words2_core::get_lang_by_key;
use regex::{Captures, Regex};

use super::{normalize_ru, prep};

static PROTECTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?is:<(?:say-as|phoneme|sub)\b[^>]*>.*?</(?:say-as|phoneme|sub)\s*>)"#,
        r#"|sil<\[[^\]\r\n]*\]>|<[^<>\r\n]*>|\[\[[^\r\n]*?\]\]|\[[^\[\]\r\n]*\]"#,
        r#"|(?i:https?://|www\.)[^\s<>()]+|[\w.%+\-]+@[\w.\-]+\.[a-zA-Z]{2,}"#,
        r#"|\b[0-9]+(?::[0-9]+){1,2}\b|\b(?:v[0-9]+|[A-Za-z_]+[-_][0-9]+)(?:\.[0-9]+)*\b"#,
        r#"|\b[0-9]{1,3}(?:\.[0-9]{1,3}){3}\b"#,
    ))
    .expect("protected text")
});
static PARENTHESIS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(([^()\r\n]+)\)|（([^（）\r\n]+)）").expect("parentheses"));
static NUMERIC_PARENTHESIS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[0-9\s.,/+\-−°℃℉]+(?:[CFСФ])?$").expect("numeric parentheses")
});
static DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?:(?P<a>[0-9]{1,4})(?P<sep>[./-])(?P<b>[0-9]{1,2})(?P<sep2>[./-])(?P<c>[0-9]{1,4})",
        r"|(?P<year>[0-9]{4})年(?P<month>[0-9]{1,2})月(?P<day>[0-9]{1,2})日)",
    ))
    .expect("date")
});
static RU_YEAR_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[ \u{a0}\u{202f}]*(?:года\b|г\.)").expect("year suffix"));
static RU_SIGN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|[\s(])\+[ \t]*([0-9])").expect("positive sign"));
static RU_DEGREES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)([0-9])[ \t\u{a0}\u{202f}]*(?:[℃℉]|°[ \t\u{a0}\u{202f}]*[CFСФ]\b)")
        .expect("degree scale")
});
static QUANTITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?P<sign>[+\-−])?(?P<number>[0-9]+(?:[.,][0-9]+|[ \u{a0}\u{202f}][0-9]{3}\b)*)",
        r"(?P<degree>[ \t\u{a0}\u{202f}]*(?:°(?:[ \t\u{a0}\u{202f}]?[CcFfСсФф])?|[℃℉]))?",
    ))
    .expect("quantity")
});
const MONTHS: [[&str; 12]; 4] = [
    [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    [
        "enero",
        "febrero",
        "marzo",
        "abril",
        "mayo",
        "junio",
        "julio",
        "agosto",
        "septiembre",
        "octubre",
        "noviembre",
        "diciembre",
    ],
    [
        "janvier",
        "février",
        "mars",
        "avril",
        "mai",
        "juin",
        "juillet",
        "août",
        "septembre",
        "octobre",
        "novembre",
        "décembre",
    ],
    [
        "janeiro",
        "fevereiro",
        "março",
        "abril",
        "maio",
        "junho",
        "julho",
        "agosto",
        "setembro",
        "outubro",
        "novembro",
        "dezembro",
    ],
];
static RU_OFF: LazyLock<Vec<String>> = LazyLock::new(|| {
    ["time", "money", "phones", "web", "codes", "roman"]
        .map(str::to_owned)
        .to_vec()
});

// Ask the shared Russian normalizer for the date form in its actual phrase context. The sync
// layout re-exports that normalizer from dub-core, so the fork-only helper lives beside this
// spelling operation instead of extending the dependency's module.
fn spoken_date(day: u32, month: usize, year: i32, before: &str) -> String {
    let context: String = before
        .chars()
        .rev()
        .take(60)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let date = format!("{day:02}.{month:02}.{year:04}");
    let normalized_context = normalize_ru::normalize_with(&context, &RU_OFF).text;
    let normalized = normalize_ru::normalize_with(&format!("{context}{date}"), &RU_OFF).text;
    normalized
        .strip_prefix(&normalized_context)
        .map(str::to_owned)
        .unwrap_or_else(|| normalize_ru::normalize_with(&date, &RU_OFF).text)
}

#[derive(Clone, Copy)]
struct Locale<'a> {
    language: &'a str,
    region: Option<&'a str>,
}

impl<'a> Locale<'a> {
    fn parse(tag: &'a str) -> Self {
        let mut parts = tag.split(['-', '_']);
        let language = parts.next().unwrap_or_default();
        let region = parts.find(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_alphabetic()));
        Self { language, region }
    }

    fn us_date(&self) -> bool {
        self.language == "en" && self.region.is_none_or(|r| matches!(r, "us" | "ph"))
    }

    fn converter(&self) -> &'static (dyn num2words2_core::Lang + Sync) {
        let key = match (self.language, self.region) {
            ("en", Some("in")) => "en_IN",
            ("fr", Some("be")) => "fr_BE",
            ("fr", Some("ch")) => "fr_CH",
            ("pt", Some("br")) => "pt_BR",
            ("zh", Some("hk")) => "zh_HK",
            ("zh", Some("tw")) => "zh_TW",
            _ => self.language,
        };
        get_lang_by_key(key).expect("supported number language")
    }
}

pub(crate) fn spell(text: &str, language: &str, user_locale: &str, drama: bool) -> Option<String> {
    let fallback_tag = user_locale.trim().to_ascii_lowercase();
    let fallback = Locale::parse(&fallback_tag);
    let tag = language.trim().to_ascii_lowercase();
    let mut locale = Locale::parse(&tag);
    if matches!(locale.language, "" | "auto") {
        locale = if text.chars().any(|ch| matches!(ch, '\u{3400}'..='\u{9fff}'))
            && !text
                .chars()
                .any(|ch| matches!(ch, '\u{3040}'..='\u{30ff}' | '\u{ac00}'..='\u{d7af}'))
        {
            Locale {
                language: "zh",
                region: None,
            }
        } else if prep::block_lang(text, "auto") == "ru" && fallback.language != "uk" {
            Locale {
                language: "ru",
                region: None,
            }
        } else {
            fallback
        };
    }
    if !matches!(locale.language, "ru" | "en" | "es" | "fr" | "pt" | "zh") {
        return None;
    }
    if locale.region.is_none() && locale.language == fallback.language {
        locale.region = fallback.region;
    }

    let mut out = String::with_capacity(text.len());
    let mut end = 0;
    for token in PROTECTED.find_iter(text) {
        out.push_str(&rewrite_prose(&text[end..token.start()], &locale, drama));
        out.push_str(token.as_str());
        end = token.end();
    }
    out.push_str(&rewrite_prose(&text[end..], &locale, drama));
    Some(out)
}

fn rewrite_prose(text: &str, locale: &Locale<'_>, drama: bool) -> String {
    if !drama {
        return rewrite_dates(text, locale);
    }
    let mut out = String::with_capacity(text.len());
    let mut prose = String::new();
    let mut end = 0;
    for c in PARENTHESIS.captures_iter(text) {
        let span = c.get(0).unwrap();
        let inner = c.get(1).or_else(|| c.get(2)).unwrap().as_str();
        prose.push_str(&text[end..span.start()]);
        if NUMERIC_PARENTHESIS.is_match(inner) && rewrite_dates(inner, locale) != inner {
            // Keep the context for declension. Drama would remove the spelled-out words inside parentheses.
            if prose.ends_with(char::is_alphanumeric) {
                prose.push(' ');
            }
            prose.push_str(inner);
            if text[span.end()..].starts_with(char::is_alphanumeric) {
                prose.push(' ');
            }
        } else {
            out.push_str(&rewrite_dates(&prose, locale));
            out.push_str(span.as_str());
            prose.clear();
        }
        end = span.end();
    }
    prose.push_str(&text[end..]);
    out.push_str(&rewrite_dates(&prose, locale));
    out
}

fn rewrite_dates(text: &str, locale: &Locale<'_>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut end = 0;
    for c in DATE.captures_iter(text) {
        let span = c.get(0).unwrap();
        let before = &text[..span.start()];
        let after = &text[span.end()..];
        if before.ends_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '_')
            || after.starts_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '_')
            || after
                .strip_prefix('.')
                .is_some_and(|tail| tail.starts_with(|ch: char| ch.is_ascii_digit()))
        {
            continue;
        }
        out.push_str(&rewrite_numbers(&text[end..span.start()], locale));
        end = span.end();
        if let Some(words) =
            read_date(&c, locale).and_then(|(y, m, d)| date_words(y, m, d, before, locale))
        {
            out.push_str(&words);
            if locale.language == "ru" {
                end += RU_YEAR_SUFFIX.find(after).map_or(0, |suffix| suffix.end());
            }
        } else {
            out.push_str(span.as_str());
        }
    }
    out.push_str(&rewrite_numbers(&text[end..], locale));
    out
}

fn read_date(c: &Captures<'_>, locale: &Locale<'_>) -> Option<(i32, u32, u32)> {
    let (year, month, day) = if let Some(year) = c.name("year") {
        (year.as_str(), &c["month"], &c["day"])
    } else {
        let (a, b, tail, sep) = (&c["a"], &c["b"], &c["c"], &c["sep"]);
        if sep != &c["sep2"] {
            return None;
        }
        if a.len() == 4 && sep != "." {
            (a, b, tail)
        } else if a.len() > 2
            || tail.len() != 4 && !(tail.len() == 2 && (sep == "/" || locale.language == "ru"))
        {
            return None;
        } else if sep == "/" && locale.us_date() {
            (tail, a, b)
        } else {
            (tail, b, a)
        }
    };
    let mut y: i32 = year.parse().ok()?;
    if year.len() == 2 {
        y += if y < 50 { 2000 } else { 1900 };
    }
    let (m, d) = (month.parse().ok()?, day.parse().ok()?);
    (y > 0 && NaiveDate::from_ymd_opt(y, m, d).is_some()).then_some((y, m, d))
}

fn date_words(
    year: i32,
    month: u32,
    day: u32,
    before: &str,
    locale: &Locale<'_>,
) -> Option<String> {
    if locale.language == "ru" {
        return Some(spoken_date(day, month as usize, year, before));
    }
    let lang = locale.converter();
    let cardinal = |n| lang.to_cardinal(&BigInt::from(n)).ok();
    let year = lang.to_year(&BigInt::from(year)).ok()?;
    if locale.language == "zh" {
        return Some(format!("{year}{}月{}日", cardinal(month)?, cardinal(day)?));
    }
    let index = match locale.language {
        "en" => 0,
        "es" => 1,
        "fr" => 2,
        _ => 3,
    };
    let month = MONTHS[index][month as usize - 1];
    let ordinal = || lang.to_ordinal(&BigInt::from(day)).ok();
    Some(match locale.language {
        "en" if locale.us_date() => format!("{month} {}, {year}", ordinal()?),
        "en" => {
            let article = if before
                .split_whitespace()
                .last()
                .is_some_and(|w| w.eq_ignore_ascii_case("the"))
            {
                ""
            } else {
                "the "
            };
            format!("{article}{} of {month} {year}", ordinal()?)
        }
        "fr" if day == 1 => format!("premier {month} {year}"),
        "fr" => format!("{} {month} {year}", cardinal(day)?),
        _ => format!("{} de {month} de {year}", cardinal(day)?),
    })
}

fn rewrite_numbers(text: &str, locale: &Locale<'_>) -> String {
    if !text.bytes().any(|b| b.is_ascii_digit()) {
        return text.to_owned();
    }
    if locale.language == "ru" {
        let expanded = RU_SIGN.replace_all(text, "${1}плюс ${2}");
        let expanded = RU_DEGREES.replace_all(&expanded, |c: &Captures<'_>| {
            let scale = if degree_scale(&c[0]) == 1 { 'C' } else { 'F' };
            format!("{} °{scale}", &c[1])
        });
        return normalize_ru::normalize_with(&expanded, &RU_OFF).text;
    }
    QUANTITY
        .replace_all(text, |c: &Captures<'_>| {
            let m = c.get(0).unwrap();
            let in_word = |ch: char| {
                ch.is_ascii_alphanumeric()
                    || ch == '_'
                    || (locale.language != "zh" && ch.is_alphabetic())
            };
            let before = &text[..m.start()];
            let range_separator = c.name("sign").is_some_and(|s| s.as_str() == "-")
                && before.ends_with(|ch: char| ch.is_ascii_digit());
            if (before.ends_with(in_word) && !range_separator)
                || text[m.end()..].starts_with(in_word)
            {
                return m.as_str().to_owned();
            }
            quantity_words(c, locale, range_separator).unwrap_or_else(|| m.as_str().to_owned())
        })
        .into_owned()
}

fn quantity_words(c: &Captures<'_>, locale: &Locale<'_>, range_separator: bool) -> Option<String> {
    let lang = locale.converter();
    let raw = &c["number"];
    let (decimal, group) = match (locale.language, locale.region) {
        ("en" | "zh", _) => ('.', ','),
        ("es", Some("mx" | "us")) => ('.', ','),
        ("fr", _) => (',', ' '),
        _ => (',', '.'),
    };
    let (whole, fraction) = raw
        .split_once(decimal)
        .map_or((raw, None), |(w, f)| (w, Some(f)));
    let groups: Vec<&str> = whole
        .split(|ch| ch == group || matches!(ch, ' ' | '\u{a0}' | '\u{202f}'))
        .collect();
    if groups.len() > 1 && (groups[0].len() > 3 || groups[1..].iter().any(|s| s.len() != 3)) {
        return None;
    }
    let digits = groups.concat();
    if digits.len() > 18 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if fraction.is_some_and(|f| !f.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let n: u64 = digits.parse().ok()?;
    let mut words = lang.to_cardinal(&BigInt::from(n)).ok()?;
    let degree = c.name("degree").map(|d| degree_scale(d.as_str()));
    if degree.is_some() && fraction.is_none() && locale.language == "es" {
        if let Some(prefix) = words.strip_suffix("veintiuno") {
            words = format!("{prefix}veintiún");
        } else if let Some(prefix) = words.strip_suffix("uno") {
            words = format!("{prefix}un");
        }
    }
    let join = if locale.language == "zh" { "" } else { " " };
    if let Some(fraction) = fraction {
        let decimal_words: Vec<_> = fraction
            .bytes()
            .map(|b| lang.to_cardinal(&BigInt::from(b - b'0')).ok())
            .collect::<Option<_>>()?;
        let point = if locale.language == "es" && decimal == ',' {
            "coma"
        } else {
            lang.pointword().trim()
        };
        words = [words, point.to_string(), decimal_words.join(join)].join(join);
    }
    if range_separator {
        words.insert(0, '-');
    } else if c.name("sign").is_some_and(|s| s.as_str() != "+") {
        words = format!("{}{join}{words}", lang.negword().trim());
    } else if c.name("sign").is_some() {
        let plus = match locale.language {
            "es" => "más",
            "pt" => "mais",
            "zh" => "正",
            _ => "plus",
        };
        words = format!("{plus}{join}{words}");
    }
    if let Some(scale) = degree {
        let singular = if locale.language == "fr" {
            n < 2
        } else {
            fraction.is_none() && n == 1
        };
        let unit = match locale.language {
            "zh" if matches!(locale.region, Some("hk" | "tw")) => ["度", "攝氏度", "華氏度"][scale],
            "zh" => ["度", "摄氏度", "华氏度"][scale],
            "es" if singular => ["grado", "grado Celsius", "grado Fahrenheit"][scale],
            "es" => ["grados", "grados Celsius", "grados Fahrenheit"][scale],
            "fr" if singular => ["degré", "degré Celsius", "degré Fahrenheit"][scale],
            "fr" => ["degrés", "degrés Celsius", "degrés Fahrenheit"][scale],
            "pt" if singular => ["grau", "grau Celsius", "grau Fahrenheit"][scale],
            "pt" => ["graus", "graus Celsius", "graus Fahrenheit"][scale],
            _ if singular => ["degree", "degree Celsius", "degree Fahrenheit"][scale],
            _ => ["degrees", "degrees Celsius", "degrees Fahrenheit"][scale],
        };
        words.push_str(join);
        words.push_str(unit);
    }
    Some(words)
}

fn degree_scale(text: &str) -> usize {
    match text.chars().last() {
        Some('C' | 'c' | 'С' | 'с' | '℃') => 1,
        Some('F' | 'f' | 'Ф' | 'ф' | '℉') => 2,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::spell;

    #[test]
    fn russian_uses_the_speech_normalizer_and_accepts_iso_dates() {
        let text = "В комнате 21 градус, на улице −5 °C. Встречаемся 2026-12-11.";
        let result = spell(text, "ru", "en-US", false).unwrap();
        assert_eq!(
            result,
            "В комнате двадцать один градус, на улице минус пять градусов Цельсия. Встречаемся одиннадцатого декабря две тысячи двадцать шестого года."
        );
        assert_eq!(spell(&result, "ru", "ru", false), Some(result));
    }

    #[test]
    fn dates_follow_region_and_invalid_dates_stay_as_written() {
        let text = "03/04/2026. 31/02/2026.";
        let us = spell(text, "en", "en-US", false).unwrap();
        let gb = spell(text, "en-GB", "en-US", false).unwrap();
        assert!(us.starts_with("March fourth"), "{us}");
        assert!(gb.starts_with("the third of April"), "{gb}");
        assert!(us.ends_with(" 31/02/2026."));
        assert!(gb.ends_with(" 31/02/2026."));
    }

    #[test]
    fn localized_numbers_dates_and_degrees_in_all_six_languages() {
        for (text, language, expected) in [
            (
                "1,234.5; 90°",
                "en-US",
                ["one thousand", "point five", "ninety degrees"],
            ),
            (
                "1,5 °C. 11/12/2026",
                "es",
                ["coma cinco", "grados Celsius", "once de diciembre"],
            ),
            (
                "1\u{202f}234,5 °C. 01/12/2026",
                "fr",
                ["mille", "virgule cinq", "premier décembre"],
            ),
            (
                "1 °C. 11/12/2026",
                "pt-BR",
                ["um grau Celsius", "onze de dezembro", "dois mil"],
            ),
            (
                "气温-5°C，角度90°，日期2026年12月11日。",
                "auto",
                ["摄氏度", "九十度", "十二月十一日"],
            ),
        ] {
            let result = spell(text, language, "en-GB", false).unwrap();
            for item in expected {
                assert!(
                    result.contains(item),
                    "{language}: {result:?} did not contain {item:?}"
                );
            }
        }
    }

    #[test]
    fn drama_keeps_numeric_parentheses_spoken_and_preserves_markup() {
        let source = "[pause 500] 2-5 (90°), (say 12 softly) <say-as interpret-as=\"digits\">012</say-as> v1.2.3 09:15 https://test.com/12";
        let expected = "[pause 500] two-five ninety degrees, (say 12 softly) <say-as interpret-as=\"digits\">012</say-as> v1.2.3 09:15 https://test.com/12";
        let written = spell(source, "en", "ru", true).unwrap();
        assert_eq!(written, expected);
        let (spoken, _) = super::super::adapter::for_drama(&written, "en");
        assert!(spoken.contains("ninety degrees"));
        assert!(!spoken.contains("say 12 softly"));
    }
}
