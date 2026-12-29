use std::sync::LazyLock;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use regex::Regex;
use serde_json::Value;

pub(super) enum Reading {
    Literal,
    Markdown { pending: String, line_start: usize, fence: Option<char> },
    Interrupted,
}

impl Reading {
    pub(super) fn new(value: Option<&Value>) -> Option<Self> {
        match value {
            None => Some(Self::Literal),
            Some(Value::String(mode)) if mode == "literal" => Some(Self::Literal),
            Some(Value::String(mode)) if mode == "markdown" => {
                Some(Self::Markdown { pending: String::new(), line_start: 0, fence: None })
            }
            _ => None,
        }
    }

    pub(super) fn interrupt(&mut self) -> bool {
        if matches!(self, Self::Literal) {
            return false;
        }
        // Input stays open for end, but the next piece may be the middle of a hidden destination.
        *self = Self::Interrupted;
        true
    }

    pub(super) fn push(&mut self, piece: &str, end: bool, speech: &mut String) {
        let Self::Markdown { pending, line_start, fence } = self else {
            if matches!(self, Self::Literal) {
                speech.push_str(piece);
            }
            return;
        };
        for part in piece.split_inclusive('\n') {
            pending.push_str(part);
            if !part.ends_with('\n') {
                continue;
            }
            let line = pending[*line_start..].trim();
            let title = line.trim_start_matches('#');
            let boundary = match *fence {
                Some('`') => line.contains("```"),
                Some('~') => line.contains("~~~"),
                Some(_) => line.contains('>'),
                None => line.is_empty() || line.starts_with("```") || line.starts_with("~~~")
                    || (*line_start == 0 && title.starts_with(char::is_whitespace) && (1..=6).contains(&(line.len() - title.len()))),
            };
            *line_start = pending.len();
            if !boundary {
                continue;
            }
            // A blank line inside fenced code isn't a paragraph boundary. A probe after
            // the boundary distinguishes an actual close from the parser's implicit EOF close.
            pending.push_str("\nx");
            let open = open_block(pending);
            pending.truncate(*line_start);
            if let Some((start, marker)) = open {
                *fence = Some(marker);
                let prefix = pending[..start].rfind('\n').map_or(0, |at| at + 1);
                if prefix > 0 {
                    render(&pending[..prefix], speech);
                    pending.drain(..prefix);
                }
                *line_start = pending.len();
            } else {
                *fence = None;
                render(pending, speech);
                pending.clear();
                *line_start = 0;
            }
        }
        if end {
            render(pending, speech);
            pending.clear();
            *line_start = 0;
        }
    }
}

const OPTIONS: Options = Options::ENABLE_TABLES.union(Options::ENABLE_STRIKETHROUGH);

fn open_block(source: &str) -> Option<(usize, char)> {
    for (event, range) in Parser::new_ext(source, OPTIONS).into_offset_iter() {
        if range.end != source.len() {
            continue;
        }
        match event {
            Event::Start(Tag::CodeBlock(pulldown_cmark::CodeBlockKind::Fenced(_))) => {
                let marker = source[range.clone()].trim_start().chars().next().expect("fenced code has a marker");
                return Some((range.start, marker));
            }
            Event::Start(Tag::HtmlBlock) => return Some((range.start, '<')),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read<'a>(parts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let mut reading = Reading::new(Some(&Value::from("markdown"))).unwrap();
        let mut speech = String::new();
        let mut phrases = Vec::new();
        for part in parts {
            reading.push(part, false, &mut speech);
            phrases.extend(super::super::cut(&mut speech, false));
            assert!(speech.is_empty());
        }
        reading.push("", true, &mut speech);
        phrases.extend(super::super::cut(&mut speech, true));
        phrases
    }

    #[test]
    fn markdown_is_independent_of_every_utf8_split() {
        let source = concat!(
            "## Ответ\r\n\r\nСм. [описание **F1**](https://hidden.invalid/a_(b))\n\n",
            "- C++ и 5 m²\n- 2 < 3 > 1\n\n",
            "https://example.invalid/very/long/path?q=private\n\n![Схема](private.png)\n\n",
            "| a | b |\n|---|---|\n| 1 | 2 |\n\n    код.\n\n",
            "````rust\nкод\n\n```\nскрыто.\n\n````\nТеперь видно.\n\n",
            "~~~\nсекрет.\n\nещё секрет.\n\n"
        );
        let expected = read([source]);
        assert_eq!(expected, ["Ответ", "См.", "описание F1", "C++ и 5 m²", "2 < 3 > 1", "Схема", "Теперь видно."]);
        let mut chars = Vec::new();
        for (i, ch) in source.char_indices() {
            assert_eq!(read([&source[..i], &source[i..]]), expected, "split at {i}");
            chars.push(&source[i..i + ch.len_utf8()]);
        }
        assert_eq!(read(chars), expected);
        assert_eq!(read(["Без точки и `C++`"]), ["Без точки и C++"]);
        let url = format!("https://example.invalid/{}", "private,".repeat(100));
        assert_eq!(read(["До ", url.as_str(), " после.\n\n<", url.as_str(), ">"]), ["До после."]);
        assert_eq!(read(["До\n\n<script>\n\nскрыто.\n\n</script>\n\nПосле"]), ["До", "После"]);
    }
}

fn render(source: &str, speech: &mut String) {
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:\b(?:[a-z][a-z0-9+.\-]*://|www\.|mailto:)|//[\w.-]+\.)\S+").unwrap()
    });
    let mut hidden = None;
    let mut words = String::new();
    for event in Parser::new_ext(source, OPTIONS) {
        if let Some(close) = hidden {
            if event == Event::End(close) {
                hidden = None;
            }
            continue;
        }
        match event {
            Event::Start(tag @ (Tag::CodeBlock(_) | Tag::Table(_) | Tag::HtmlBlock |
                Tag::Link { link_type: pulldown_cmark::LinkType::Autolink | pulldown_cmark::LinkType::Email, .. })) => {
                hidden = Some(tag.to_end());
            }
            Event::Text(text) | Event::Code(text) => words.push_str(&text),
            Event::SoftBreak => words.push(' '),
            Event::HardBreak | Event::Start(Tag::List(_)) |
            Event::End(TagEnd::Heading(_) | TagEnd::Paragraph | TagEnd::Item | TagEnd::List(_)) => words.push('\n'),
            _ => {}
        }
    }
    for line in words.lines() {
        let safe = URL.replace_all(line, "");
        let text = safe.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.chars().any(char::is_alphanumeric) {
            speech.push_str(&text);
            speech.push('\n');
        }
    }
}
