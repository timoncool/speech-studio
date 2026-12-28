//! Книга → главы с текстом: EPUB (оглавление и порядок spine), FB2 (секции), PDF (закладки, иначе страницы
//! целиком), DOCX (стили заголовков), HTML и Markdown (заголовки), TXT в любой кодировке («Глава N», «Chapter N»).
//! Обложка, титул, оглавление и выходные данные помечаются к пропуску; окно показывает структуру до синтеза.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

pub mod removals;
pub use removals::{Removal, RemovalKind, StoredRemoval};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Chapter {
    pub title: String,
    pub text: String,
    /// Почему глава, скорее всего, не для озвучки: `cover`, `front` (титул, выходные данные), `toc`, `empty`.
    pub skip: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Book {
    pub title: String,
    pub author: String,
    pub lang: String,
    pub chapters: Vec<Chapter>,
    #[serde(skip)]
    pub cover: Option<(Vec<u8>, String)>,
    /// What was taken out of the text because a book's reader does not say it: footnote marks and site addresses.
    #[serde(default)]
    pub removed: Removed,
    /// Where each removed mark, note or address belonged in the cleaned chapter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removals: Vec<StoredRemoval>,
    #[serde(skip)]
    pending_removals: Vec<removals::Pending>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Removed {
    pub notes: usize,
    pub links: usize,
}

static CAPITAL_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[А-ЯЁ][а-яё]{2,}\b").expect("capital word"));

/// The names of a book, as far as the text shows them: words with a capital letter where a sentence does not begin,
/// met at least `min` times, the most frequent first, at most `limit`.
pub fn names(chapters: &[Chapter], min: usize, limit: usize) -> Vec<(String, usize)> {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for c in chapters.iter().filter(|c| c.skip.is_none()) {
        for m in CAPITAL_WORD.find_iter(&c.text) {
            let before = c.text[..m.start()].trim_end_matches([' ', '\t', '«', '"', '(', '—', '–', '-']);
            if !(before.is_empty() || before.ends_with(['.', '!', '?', '…', '\n', ':'])) {
                *counts.entry(m.as_str().to_string()).or_default() += 1;
            }
        }
    }
    let mut out: Vec<(String, usize)> = counts.into_iter().filter(|(_, n)| *n >= min).collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.truncate(limit);
    out
}

static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t\u{a0}\u{2009}\u{202f}]+").expect("spaces"));
static BLANKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").expect("blanks"));
static FRONT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(cover|обложка|title ?page|титул|copyright|все права|выходные данные|аннотация к изданию|colophon|imprint|дизайн обложки)").expect("front")
});
static TOC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(оглавление|содержание|table of contents|contents|índice|sommaire|inhalt)\s*$").expect("toc"));
static TXT_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^[ \t]*((?:глава|часть|книга|пролог|эпилог|послесловие|предисловие|chapter|part|prologue|epilogue|capítulo|chapitre|kapitel)\b[^\n]{0,80}|[IVXLC]{1,6}\.?|\d{1,3}\.)[ \t]*$").expect("txt heading")
});

/// Абзацы через пустую строку, пробелы внутри схлопнуты.
pub fn tidy(text: &str) -> String {
    let t = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<String> = t.lines().map(|l| SPACES.replace_all(l.trim(), " ").into_owned()).collect();
    let joined = lines.join("\n");
    BLANKS.replace_all(joined.trim(), "\n\n").into_owned()
}

type Check<'a> = &'a dyn Fn() -> Result<(), String>;

fn mark_skips(chapters: &mut [Chapter], check: Check<'_>) -> Result<(), String> {
    let n = chapters.len();
    for (i, c) in chapters.iter_mut().enumerate() {
        check()?;
        let chars = c.text.chars().filter(|ch| ch.is_alphanumeric()).count();
        c.skip = if chars == 0 {
            Some("empty".into())
        } else if TOC.is_match(&c.title) || TOC.is_match(c.text.lines().next().unwrap_or("")) {
            Some("toc".into())
        } else if FRONT.is_match(&c.title) || (i < 2 && n > 2 && chars < 300 && FRONT.is_match(&c.text)) {
            Some("front".into())
        } else if c.title.to_lowercase().contains("cover") || c.title.to_lowercase().contains("обложк") {
            Some("cover".into())
        } else {
            None
        };
    }
    Ok(())
}

pub fn parse(file_name: &str, bytes: &[u8]) -> Result<Book, String> {
    parse_with_cancel(file_name, bytes, &|| Ok(()))
}

pub(super) fn parse_with_cancel(file_name: &str, bytes: &[u8], check: &dyn Fn() -> Result<(), String>) -> Result<Book, String> {
    check()?;
    let ext = std::path::Path::new(file_name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mut book = match ext.as_str() {
        "epub" => epub(bytes, check),
        "fb2" => fb2(&decode(bytes), check),
        "pdf" => pdf(bytes, check),
        "docx" => docx(bytes, check),
        "html" | "htm" => html(&decode(bytes), check),
        "md" => markdown(&decode(bytes), check),
        "txt" => txt(&decode(bytes), check),
        _ => Err(t!("book-unknown-format", name = file_name.to_string())),
    }?;
    check()?;
    if book.title.trim().is_empty() {
        book.title = std::path::Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("book").to_string();
    }
    let pending = std::mem::take(&mut book.pending_removals);
    let mut pending_by_chapter = vec![Vec::new(); book.chapters.len()];
    for event in pending {
        if let Some(events) = pending_by_chapter.get_mut(event.chapter) {
            events.push(event);
        }
    }
    let mut cleaned = Vec::with_capacity(book.chapters.len());
    for (index, mut chapter) in std::mem::take(&mut book.chapters).into_iter().enumerate() {
        check()?;
        let (text, events) = removals::clean_chapter(&chapter.text, &pending_by_chapter[index]);
        check()?;
        chapter.text = text;
        chapter.title = SPACES.replace_all(chapter.title.trim(), " ").into_owned();
        cleaned.push((chapter, events));
    }
    cleaned.retain(|(chapter, _)| !chapter.text.is_empty() || !chapter.title.is_empty());
    book.removals.clear();
    let mut notes = 0;
    let mut links = 0;
    for (chapter_index, (chapter, events)) in cleaned.into_iter().enumerate() {
        let mut ordinals = [0usize; 2];
        for mut event in events {
            let ordinal = match event.kind {
                RemovalKind::Note => &mut ordinals[0],
                RemovalKind::Link => &mut ordinals[1],
            };
            *ordinal += 1;
            event.id = format!(
                "chapter-{chapter_index}-{}-{ordinal}",
                event.kind.as_str()
            );
            match event.kind {
                RemovalKind::Note => notes += 1,
                RemovalKind::Link => links += 1,
            }
            book.removals.push(StoredRemoval {
                chapter: chapter_index,
                removal: event,
            });
        }
        book.chapters.push(chapter);
    }
    book.removed = Removed { notes, links };
    check()?;
    if book.chapters.is_empty() {
        return Err(t!("book-empty", name = file_name.to_string()));
    }
    mark_skips(&mut book.chapters, check)?;
    check()?;
    Ok(book)
}

/// Байты текста в строку: BOM, иначе угадывание кодировки (старые русские книги — cp1251, KOI8-R).
pub fn decode(bytes: &[u8]) -> String {
    if let Some((enc, bom)) = encoding_rs::Encoding::for_bom(bytes) {
        return enc.decode_without_bom_handling(&bytes[bom..]).0.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let mut det = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    det.feed(bytes, true);
    det.guess(None, chardetng::Utf8Detection::Allow).decode(bytes).0.into_owned()
}

fn superscript_mark(text: &str) -> bool {
    text.trim().chars().all(|ch| {
        ch.is_ascii_digit()
            || "¹²³⁴⁵⁶⁷⁸⁹⁰".contains(ch)
            || matches!(ch, '*' | '[' | ']')
    })
}

fn superscript_digits(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '0' => '⁰',
            '1' => '¹',
            '2' => '²',
            '3' => '³',
            '4' => '⁴',
            '5' => '⁵',
            '6' => '⁶',
            '7' => '⁷',
            '8' => '⁸',
            '9' => '⁹',
            other => other,
        })
        .collect()
}

/// Текст HTML-фрагмента: абзацы и заголовки — с новой строки, скрипты и стили — мимо.
fn html_text(
    doc: &scraper::Html,
    check: Check<'_>,
) -> Result<(String, Vec<(usize, usize, RemovalKind, String)>), String> {
    let mut out = String::new();
    let mut notes = Vec::new();
    let mut bodies = Vec::new();
    let mut next_seq = 0;
    fn walk(
        node: ego_tree::NodeRef<scraper::Node>,
        out: &mut String,
        notes: &mut Vec<EpubNote>,
        bodies: &mut Vec<EpubBody>,
        next_seq: &mut usize,
        in_heading: usize,
        check: Check<'_>,
    ) -> Result<(), String> {
        check()?;
        for child in node.children() {
            match child.value() {
                scraper::Node::Text(t) => out.push_str(t),
                scraper::Node::Element(e) => {
                    let name = e.name();
                    if matches!(name, "script" | "style" | "head" | "title" | "nav") {
                        continue;
                    }
                    let kinds = [e.attr("epub:type"), e.attr("role")]
                        .into_iter()
                        .flatten()
                        .flat_map(str::split_ascii_whitespace);
                    let mut handled = false;
                    for kind in kinds {
                        if matches!(kind, "noteref" | "doc-noteref") {
                            let seq = *next_seq;
                            *next_seq += 1;
                            notes.push(EpubNote {
                                at: out.len(),
                                seq,
                                text: html_plain(child, check)?,
                                target: e.attr("href").and_then(fragment_target),
                            });
                            handled = true;
                            break;
                        }
                        if matches!(
                            kind,
                            "footnote"
                                | "footnotes"
                                | "endnote"
                                | "endnotes"
                                | "rearnote"
                                | "rearnotes"
                                | "doc-footnote"
                                | "doc-endnote"
                                | "doc-endnotes"
                        ) {
                            bodies.push(EpubBody {
                                id: e.attr("id").map(str::to_string),
                                text: html_plain(child, check)?,
                            });
                            handled = true;
                            break;
                        }
                    }
                    if handled {
                        continue;
                    }
                    if name == "sup" {
                        let text = html_plain(child, check)?;
                        if superscript_mark(&text) && !text.is_empty() {
                            let numeric = text
                                .chars()
                                .all(|ch| ch.is_ascii_digit() || "¹²³⁴⁵⁶⁷⁸⁹⁰".contains(ch));
                            if in_heading == 0 && numeric && removals::is_power_before(out) {
                                out.push_str(&superscript_digits(&text));
                                continue;
                            }
                            if in_heading == 0 {
                                let seq = *next_seq;
                                *next_seq += 1;
                                notes.push(EpubNote {
                                    at: out.len(),
                                    seq,
                                    text,
                                    target: None,
                                });
                                continue;
                            }
                        }
                    }
                    let block = matches!(name, "p" | "div" | "br" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "section" | "tr" | "pre");
                    if block {
                        out.push_str("\n\n");
                    }
                    let heading = matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6");
                    walk(
                        child,
                        out,
                        notes,
                        bodies,
                        next_seq,
                        in_heading + usize::from(heading),
                        check,
                    )?;
                    if block {
                        out.push_str("\n\n");
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    walk(
        doc.tree.root(),
        &mut out,
        &mut notes,
        &mut bodies,
        &mut next_seq,
        0,
        check,
    )?;
    Ok((out, resolved_notes(notes, bodies)))
}

fn first_heading(doc: &scraper::Html) -> Option<String> {
    let sel = scraper::Selector::parse("h1, h2, h3").ok()?;
    doc.select(&sel).next().map(|e| e.text().collect::<String>()).map(|s| SPACES.replace_all(s.trim(), " ").into_owned()).filter(|s| !s.is_empty())
}

static EMPTY_RAW_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)<(title|script|style)(?:\s(?:[^>"']|"[^"]*"|'[^']*')*)?/\s*>"#).expect("empty XHTML tag")
});

fn normalize_xml_declaration(source: &str) -> Cow<'_, str> {
    // roxmltree 0.21.3 recognizes the declaration only with a literal space after <?xml.
    let xml = source.strip_prefix('\u{feff}').unwrap_or(source);
    let Some(rest) = xml.strip_prefix("<?xml") else {
        return Cow::Borrowed(source);
    };
    if !rest.starts_with(['\t', '\r', '\n']) {
        return Cow::Borrowed(source);
    }
    // Unlike processing instructions, roxmltree's declaration parser consumes ?> inside quoted values.
    if let Some((declaration, _)) = rest.split_once("?>") {
        let mut quote = None;
        for byte in declaration.bytes() {
            if quote == Some(byte) {
                quote = None;
            } else if quote.is_none() && matches!(byte, b'\'' | b'"') {
                quote = Some(byte);
            }
        }
        if quote.is_some() {
            return Cow::Borrowed(source);
        }
    }
    let separator = source.len() - rest.len();
    let mut normalized = source.to_owned();
    normalized.replace_range(separator..separator + 1, " ");
    Cow::Owned(normalized)
}

struct EpubTarget<'a> {
    fragment: Option<String>,
    label: &'a str,
}

fn xml_plain(node: roxmltree::Node, check: Check<'_>) -> Result<String, String> {
    fn walk(node: roxmltree::Node, out: &mut String, check: Check<'_>) -> Result<(), String> {
        check()?;
        for child in node.children() {
            if child.is_text() {
                out.push_str(child.text().expect("XML text node"));
            } else if child.is_element() {
                let name = child.tag_name().name();
                if matches!(name, "head" | "nav" | "script" | "style" | "title") {
                    continue;
                }
                let block = matches!(name, "p" | "div" | "br" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                    | "blockquote" | "section" | "tr" | "pre" | "article" | "aside" | "header" | "footer");
                if block {
                    out.push_str("\n\n");
                }
                walk(child, out, check)?;
                if block {
                    out.push_str("\n\n");
                }
            }
        }
        Ok(())
    }
    let mut out = String::new();
    walk(node, &mut out, check)?;
    Ok(tidy(&out))
}

fn html_plain(node: ego_tree::NodeRef<scraper::Node>, check: Check<'_>) -> Result<String, String> {
    fn walk(node: ego_tree::NodeRef<scraper::Node>, out: &mut String, check: Check<'_>) -> Result<(), String> {
        check()?;
        for child in node.children() {
            match child.value() {
                scraper::Node::Text(text) => out.push_str(text),
                scraper::Node::Element(element) => {
                    let name = element.name();
                    if matches!(name, "head" | "nav" | "script" | "style" | "title") {
                        continue;
                    }
                    let block = matches!(name, "p" | "div" | "br" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                        | "blockquote" | "section" | "tr" | "pre" | "article" | "aside" | "header" | "footer");
                    if block {
                        out.push_str("\n\n");
                    }
                    walk(child, out, check)?;
                    if block {
                        out.push_str("\n\n");
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    let mut out = String::new();
    walk(node, &mut out, check)?;
    Ok(tidy(&out))
}

fn fragment_target(href: &str) -> Option<String> {
    let (_, fragment) = href.split_once('#')?;
    (!fragment.is_empty()).then(|| {
        percent_encoding::percent_decode_str(fragment)
            .decode_utf8_lossy()
            .into_owned()
    })
}

struct EpubNote {
    at: usize,
    seq: usize,
    text: String,
    target: Option<String>,
}

struct EpubBody {
    id: Option<String>,
    text: String,
}

/// The first reference to a note absorbs its body; later references keep only their own mark.
fn resolved_notes(
    notes: Vec<EpubNote>,
    mut bodies: Vec<EpubBody>,
) -> Vec<(usize, usize, RemovalKind, String)> {
    let mut events = Vec::new();
    for note in notes {
        let mut text = note.text;
        if let Some(target) = note.target.as_deref() {
            if let Some(index) = bodies
                .iter()
                .position(|body| body.id.as_deref() == Some(target))
            {
                let body = bodies.remove(index);
                if !body.text.is_empty() {
                    text = body.text;
                }
            }
        }
        events.push((note.at, note.seq, RemovalKind::Note, text));
    }
    events.sort_by_key(|&(at, seq, _, _)| (at, seq));
    events
}

#[derive(Default)]
struct EpubText {
    text: String,
    content_end: usize,
    anchors: HashMap<String, usize>,
    heading: Option<std::ops::Range<usize>>,
    notes: Vec<EpubNote>,
    bodies: Vec<EpubBody>,
    next_seq: usize,
    in_heading: usize,
}

impl EpubText {
    fn read(source: &str, check: Check<'_>) -> Result<Self, String> {
        let mut out = Self::default();
        let xml = normalize_xml_declaration(source);
        let parsed = roxmltree::Document::parse(&xml);
        check()?;
        match parsed {
            Ok(doc) => out.xml_children(doc.root(), check)?,
            Err(_) => {
                tracing::warn!("EPUB: документ не является строгим XHTML, используется режим HTML");
                // HTML ignores the slash on raw-text elements and consumes everything until a closing tag.
                let source = EMPTY_RAW_TAG.replace_all(source, "<$1></$1>");
                check()?;
                let doc = scraper::Html::parse_document(&source);
                check()?;
                out.html_children(doc.tree.root(), check)?;
            }
        }
        Ok(out)
    }

    fn push_text(&mut self, text: &str, superscript: bool) {
        let mut rendered = Cow::Borrowed(text);
        if superscript && superscript_mark(text) && !text.trim().is_empty() {
            let mark = text.trim();
            let numeric = mark.chars().all(|ch| ch.is_ascii_digit() || "¹²³⁴⁵⁶⁷⁸⁹⁰".contains(ch));
            if numeric && self.in_heading == 0 && removals::is_power_before(&self.text) {
                rendered = Cow::Owned(superscript_digits(text));
            } else if self.in_heading > 0 {
                // A heading number is not a footnote mark.
            } else {
                let seq = self.next_seq;
                self.next_seq += 1;
                self.notes.push(EpubNote {
                    at: self.text.len(),
                    seq,
                    text: mark.to_string(),
                    target: None,
                });
                return;
            }
        }
        let text = rendered.as_ref();
        // Adjacent anchors separated only by block boundaries or indentation share a cut.
        let visible = text.trim_end();
        if !visible.is_empty() {
            self.content_end = self.text.len() + visible.len();
        }
        self.text.push_str(text);
    }

    fn xml_children(&mut self, node: roxmltree::Node, check: Check<'_>) -> Result<(), String> {
        check()?;
        let superscript = node.tag_name().name() == "sup" && node.first_child() == node.last_child();
        for child in node.children() {
            if child.is_text() {
                self.push_text(child.text().expect("XML text node"), superscript);
            } else if child.is_element() {
                let attr = |key: &str| match key {
                    "epub:type" => child.attribute(("http://www.idpf.org/2007/ops", "type")),
                    "xml:id" => child.attribute(("http://www.w3.org/XML/1998/namespace", "id")),
                    _ => child.attribute(key),
                };
                self.element(
                    child.tag_name().name(),
                    attr,
                    || xml_plain(child, check),
                    |out| out.xml_children(child, check),
                )?;
            }
        }
        Ok(())
    }

    fn html_children(&mut self, node: ego_tree::NodeRef<scraper::Node>, check: Check<'_>) -> Result<(), String> {
        check()?;
        let superscript = node.value().as_element().is_some_and(|e| e.name() == "sup") && node.first_child() == node.last_child();
        for child in node.children() {
            match child.value() {
                scraper::Node::Text(text) => self.push_text(text, superscript),
                scraper::Node::Element(e) => self.element(
                    e.name(),
                    |key| e.attr(key),
                    || html_plain(child, check),
                    |out| out.html_children(child, check),
                )?,
                _ => {}
            }
        }
        Ok(())
    }

    fn element<'a>(
        &mut self,
        name: &str,
        attr: impl Fn(&str) -> Option<&'a str>,
        plain: impl Fn() -> Result<String, String>,
        children: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        if matches!(name, "head" | "nav" | "script" | "style" | "title") {
            return Ok(());
        }
        let kinds = [attr("epub:type"), attr("role")].into_iter().flatten().flat_map(str::split_ascii_whitespace);
        for kind in kinds {
            match kind {
                "noteref" | "doc-noteref" => {
                    let seq = self.next_seq;
                    self.next_seq += 1;
                    self.notes.push(EpubNote {
                        at: self.text.len(),
                        seq,
                        text: plain()?,
                        target: attr("href").and_then(fragment_target),
                    });
                    return Ok(());
                }
                "footnote" | "footnotes" | "endnote" | "endnotes" | "rearnote" | "rearnotes"
                | "doc-footnote" | "doc-endnote" | "doc-endnotes" => {
                    self.bodies.push(EpubBody {
                        id: attr("id").or_else(|| attr("xml:id")).map(str::to_string),
                        text: plain()?,
                    });
                    return Ok(());
                }
                _ => {}
            }
        }
        let anchor_name = if name == "a" { attr("name") } else { None };
        for id in [attr("id"), attr("xml:id"), anchor_name].into_iter().flatten() {
            self.anchors.entry(id.to_string()).or_insert(self.content_end);
        }
        let block = matches!(name, "p" | "div" | "br" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            | "blockquote" | "section" | "tr" | "pre" | "article" | "aside" | "header" | "footer");
        if block {
            self.text.push_str("\n\n");
        }
        let start = self.text.len();
        let heading = matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6");
        if heading {
            self.in_heading += 1;
        }
        let result = children(self);
        if heading {
            self.in_heading -= 1;
        }
        result?;
        if matches!(name, "h1" | "h2" | "h3") && self.heading.is_none() && self.content_end > start {
            self.heading = Some(start..self.content_end);
        }
        if block {
            self.text.push_str("\n\n");
        }
        Ok(())
    }

    fn append_chapters(self, targets: Option<&[EpubTarget]>, book: &mut Book, check: Check<'_>) -> Result<(), String> {
        check()?;
        let mut cuts = Vec::new();
        for target in targets.into_iter().flatten() {
            check()?;
            let offset = match &target.fragment {
                None => 0,
                Some(id) => {
                    let Some(&offset) = self.anchors.get(id) else { continue };
                    offset
                }
            };
            if offset == 0 || offset < self.content_end {
                cuts.push((offset, target.label));
            }
        }
        cuts.sort_by_key(|&(offset, _)| offset);
        cuts.dedup_by_key(|cut| cut.0);
        if cuts.first().is_none_or(|cut| cut.0 != 0) {
            let end = cuts.first().map_or(self.text.len(), |cut| cut.0);
            let title = self.heading.filter(|range| range.end <= end).map(|range| &self.text[range]).unwrap_or("");
            cuts.insert(0, (0, title));
        }
        let events = resolved_notes(self.notes, self.bodies);

        let first_chapter = book.chapters.len();
        let mut ranges = Vec::with_capacity(cuts.len());
        for (index, &(start, title)) in cuts.iter().enumerate() {
            check()?;
            let end = cuts.get(index + 1).map_or(self.text.len(), |cut| cut.0);
            book.chapters.push(Chapter { title: title.to_string(), text: self.text[start..end].to_string(), skip: None });
            ranges.push(start..end);
        }
        for (at, seq, kind, text) in events {
            let chapter = ranges
                .iter()
                .position(|range| {
                    (range.start <= at && at < range.end)
                        || (range.end == self.text.len() && at == range.end)
                })
                .or_else(|| {
                    ranges
                        .iter()
                        .rposition(|range| range.start <= at)
                });
            let Some(chapter) = chapter else { continue };
            book.pending_removals.push(removals::Pending {
                chapter: first_chapter + chapter,
                at: at - ranges[chapter].start,
                seq,
                kind,
                text,
            });
        }
        Ok(())
    }
}

fn epub(bytes: &[u8], check: Check<'_>) -> Result<Book, String> {
    use rbook::Epub;
    let parsed = Epub::read(Cursor::new(bytes.to_vec()));
    check()?;
    let book = parsed.map_err(|e| t!("book-damaged", detail = e.to_string()))?;
    let meta = book.metadata();
    let mut out = Book {
        title: meta.title().map(|t| t.value().to_string()).unwrap_or_default(),
        author: meta.creators().map(|c| c.value().to_string()).collect::<Vec<_>>().join(", "),
        lang: meta.language().map(|l| l.value().to_string()).unwrap_or_default(),
        ..Default::default()
    };
    let mut labels: HashMap<&str, Vec<EpubTarget>> = HashMap::new();
    if let Some(root) = book.toc().contents() {
        for e in root.flatten() {
            check()?;
            let label = e.label().trim();
            if label.is_empty() {
                continue;
            }
            if let Some(m) = e.manifest_entry() {
                let fragment = e.href().and_then(|h| h.fragment()).filter(|s| !s.is_empty())
                    .map(|s| percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned());
                labels.entry(m.href().as_str()).or_default().push(EpubTarget { fragment, label });
            }
        }
    }
    check()?;
    out.cover = book.manifest().cover_image().and_then(|c| c.read_bytes().ok().map(|b| (b, c.media_type().to_string())));
    check()?;
    let reader = book.reader_builder().linear_behavior(rbook::epub::reader::LinearBehavior::LinearOnly).create();
    for item in reader {
        check()?;
        let item = item.map_err(|e| t!("book-damaged", detail = e.to_string()))?;
        let href = item.manifest_entry().href();
        let text = EpubText::read(item.content(), check)?;
        text.append_chapters(labels.get(href.as_str()).map(Vec::as_slice), &mut out, check)?;
        check()?;
    }
    Ok(out)
}

fn fb2(source: &str, check: Check<'_>) -> Result<Book, String> {
    check()?;
    let xml = normalize_xml_declaration(source);
    let parsed = roxmltree::Document::parse_with_options(&xml, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() });
    check()?;
    let doc = parsed.map_err(|e| {
        let mut detail = e.to_string();
        // roxmltree counts only LF as a line break. Only the joined line also needs a column adjustment.
        let declaration = source.strip_prefix('\u{feff}').unwrap_or(source);
        if matches!(xml, Cow::Owned(_)) && declaration.starts_with("<?xml\n") {
            let prefix_cols = "<?xml\n".len() as u32 + u32::from(source.starts_with('\u{feff}'));
            let pos = e.pos();
            if pos.row > 1 || pos.col > prefix_cols {
                let col = if pos.row == 1 { pos.col - prefix_cols } else { pos.col };
                let original = roxmltree::TextPos::new(pos.row + 1, col);
                detail = detail.replace(&format!("at {pos}"), &format!("at {original}"));
            }
        }
        t!("book-damaged", detail = detail)
    })?;
    let root = doc.root_element();
    fn find<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
        n.children().find(|c| c.is_element() && c.tag_name().name() == name)
    }
    fn text_of(n: roxmltree::Node) -> String {
        n.descendants().filter(|d| d.is_text()).map(|d| d.text().unwrap_or("")).collect()
    }
    let mut out = Book::default();
    if let Some(info) = find(root, "description").and_then(|d| find(d, "title-info")) {
        out.title = find(info, "book-title").map(text_of).unwrap_or_default();
        out.lang = find(info, "lang").map(text_of).unwrap_or_default();
        out.author = info
            .children()
            .filter(|c| c.tag_name().name() == "author")
            .map(|a| ["first-name", "middle-name", "last-name"].iter().filter_map(|k| find(a, k).map(text_of)).collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join(", ");
        if let Some(href) = find(info, "coverpage").and_then(|c| find(c, "image")).and_then(|i| i.attributes().find(|a| a.name() == "href").map(|a| a.value().trim_start_matches('#').to_string())) {
            if let Some(bin) = root.children().find(|c| c.tag_name().name() == "binary" && c.attribute("id") == Some(href.as_str())) {
                use base64::Engine;
                check()?;
                let data: String = text_of(bin).split_whitespace().collect();
                check()?;
                if let Ok(b) = base64::engine::general_purpose::STANDARD.decode(data) {
                    out.cover = Some((b, bin.attribute("content-type").unwrap_or("image/jpeg").to_string()));
                }
            }
        }
    }
    struct Fb2Event {
        at: usize,
        seq: usize,
        kind: RemovalKind,
        text: String,
    }
    fn section_text(
        node: roxmltree::Node,
        out: &mut String,
        events: &mut Vec<Fb2Event>,
        next_seq: &mut usize,
        note_bodies: &mut HashMap<String, String>,
        check: Check<'_>,
    ) -> Result<(), String> {
        if node.is_text() {
            out.push_str(node.text().expect("XML text node"));
            return Ok(());
        }
        check()?;
        let name = node.tag_name().name();
        if name == "a" && node.attribute("type") == Some("note") {
            let mut ref_text = String::new();
            fb2_plain(node, &mut ref_text, check)?;
            let ref_text = tidy(&ref_text);
            let target = node
                .attributes()
                .find(|attribute| attribute.name() == "href")
                .and_then(|attribute| attribute.value().strip_prefix('#'));
            let text = target
                .and_then(|id| note_bodies.remove(id))
                .filter(|text| !text.is_empty())
                .unwrap_or(ref_text);
            let seq = *next_seq;
            *next_seq += 1;
            events.push(Fb2Event {
                at: out.len(),
                seq,
                kind: RemovalKind::Note,
                text,
            });
            return Ok(());
        }
        let block = matches!(name, "title" | "p" | "v" | "subtitle" | "text-author" | "empty-line");
        if block {
            out.push_str("\n\n");
        }
        for child in node.children() {
            section_text(child, out, events, next_seq, note_bodies, check)?;
        }
        if block {
            out.push_str("\n\n");
        }
        Ok(())
    }
    fn fb2_plain(node: roxmltree::Node, out: &mut String, check: Check<'_>) -> Result<(), String> {
        if node.is_text() {
            out.push_str(node.text().expect("XML text node"));
            return Ok(());
        }
        check()?;
        let name = node.tag_name().name();
        let block = matches!(name, "title" | "p" | "v" | "subtitle" | "text-author" | "empty-line");
        if block {
            out.push_str("\n\n");
        }
        for child in node.children() {
            fb2_plain(child, out, check)?;
        }
        if block {
            out.push_str("\n\n");
        }
        Ok(())
    }
    fn push_chapter(out: &mut Book, chapter: Chapter, events: Vec<Fb2Event>) {
        let chapter_index = out.chapters.len();
        out.chapters.push(chapter);
        for event in events {
            out.pending_removals.push(removals::Pending {
                chapter: chapter_index,
                at: event.at,
                seq: event.seq,
                kind: event.kind,
                text: event.text,
            });
        }
    }
    let mut note_bodies: HashMap<String, String> = HashMap::new();
    for body in root.children().filter(|c| c.tag_name().name() == "body") {
        if !body.attribute("name").is_some_and(|n| n.eq_ignore_ascii_case("notes") || n.eq_ignore_ascii_case("comments")) {
            continue;
        }
        for section in body.descendants().filter(|node| node.is_element() && node.tag_name().name() == "section") {
            let Some(id) = section.attribute("id") else { continue };
            let mut text = String::new();
            fb2_plain(section, &mut text, check)?;
            let text = tidy(&text);
            if !text.is_empty() {
                note_bodies.entry(id.to_string()).or_insert(text);
            }
        }
    }
    for body in root.children().filter(|c| c.tag_name().name() == "body") {
        check()?;
        if body.attribute("name").is_some_and(|n| n.eq_ignore_ascii_case("notes") || n.eq_ignore_ascii_case("comments")) {
            continue;
        }
        let mut outside = Chapter::default();
        let mut outside_events = Vec::new();
        let mut outside_seq = 0;
        for child in body.children() {
            check()?;
            if child.is_text() && child.text().is_some_and(|text| text.trim().is_empty()) {
                continue;
            }
            match child.tag_name().name() {
                "title" => continue,
                "section" => {
                    if !outside.text.trim().is_empty() {
                        push_chapter(
                            &mut out,
                            std::mem::take(&mut outside),
                            std::mem::take(&mut outside_events),
                        );
                        outside_seq = 0;
                    }
                    let mut chapter = Chapter::default();
                    let mut chapter_events = Vec::new();
                    let mut chapter_seq = 0;
                    for part in child.children() {
                        if part.tag_name().name() == "title" {
                            let mut title = String::new();
                            let start = chapter_events.len();
                            section_text(
                                part,
                                &mut title,
                                &mut chapter_events,
                                &mut chapter_seq,
                                &mut note_bodies,
                                check,
                            )?;
                            for event in &mut chapter_events[start..] {
                                event.at = 0;
                            }
                            chapter.title = title.split("\n\n").map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(". ");
                        } else {
                            section_text(
                                part,
                                &mut chapter.text,
                                &mut chapter_events,
                                &mut chapter_seq,
                                &mut note_bodies,
                                check,
                            )?;
                        }
                    }
                    push_chapter(&mut out, chapter, chapter_events);
                }
                _ => section_text(
                    child,
                    &mut outside.text,
                    &mut outside_events,
                    &mut outside_seq,
                    &mut note_bodies,
                    check,
                )?,
            }
        }
        if !outside.text.trim().is_empty() {
            push_chapter(&mut out, outside, outside_events);
        }
    }
    Ok(out)
}

fn pdf(bytes: &[u8], check: Check<'_>) -> Result<Book, String> {
    let pages = pdf_extract::extract_text_from_mem_by_pages(bytes);
    check()?;
    let pages = pages.map_err(|e| t!("book-damaged", detail = e.to_string()))?;
    let pages = strip_running_lines(pages, check)?;
    check()?;
    let mut out = Book::default();
    let doc = lopdf::Document::load_mem(bytes);
    check()?;
    let toc = doc.ok().and_then(|d| d.get_toc().ok()).map(|t| t.toc).unwrap_or_default();
    check()?;
    let top = toc.iter().map(|e| e.level).min().unwrap_or(1);
    let mut marks: Vec<(usize, String)> = toc.iter().filter(|e| e.level == top && e.page >= 1).map(|e| (e.page - 1, e.title.clone())).collect();
    marks.sort_by_key(|m| m.0);
    marks.dedup_by_key(|m| m.0);
    check()?;
    if marks.is_empty() {
        out.chapters.push(Chapter { title: String::new(), text: pages.join("\n\n"), skip: None });
        return Ok(out);
    }
    if marks[0].0 > 0 {
        out.chapters.push(Chapter { title: String::new(), text: pages[..marks[0].0.min(pages.len())].join("\n\n"), skip: None });
    }
    for (k, (page, title)) in marks.iter().enumerate() {
        check()?;
        let end = marks.get(k + 1).map(|m| m.0).unwrap_or(pages.len()).min(pages.len());
        let text = if *page < end { pages[*page..end].join("\n\n") } else { String::new() };
        out.chapters.push(Chapter { title: title.clone(), text, skip: None });
    }
    Ok(out)
}

/// Колонтитулы и номера страниц: строка, которой начинается или кончается больше трети страниц, и голые номера.
fn strip_running_lines(pages: Vec<String>, check: Check<'_>) -> Result<Vec<String>, String> {
    let edge = |p: &String, last: bool| -> Vec<String> {
        let lines: Vec<&str> = p.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let pick: Vec<&str> = if last { lines.iter().rev().take(2).copied().collect() } else { lines.iter().take(2).copied().collect() };
        pick.into_iter().map(|l| l.trim_matches(|c: char| c.is_ascii_digit() || c.is_whitespace()).to_string()).filter(|l| !l.is_empty()).collect()
    };
    let mut freq: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for p in &pages {
        check()?;
        let mut seen = std::collections::HashSet::new();
        for l in edge(p, false).into_iter().chain(edge(p, true)) {
            if seen.insert(l.clone()) {
                *freq.entry(l).or_default() += 1;
            }
        }
    }
    let limit = (pages.len() / 3).max(2);
    let running: std::collections::HashSet<String> = freq.into_iter().filter(|(_, n)| *n > limit).map(|(l, _)| l).collect();
    pages
        .into_iter()
        .map(|p| {
            check()?;
            let text = p.lines()
                .filter(|l| {
                    let t = l.trim();
                    let core = t.trim_matches(|c: char| c.is_ascii_digit() || c.is_whitespace());
                    !(t.chars().all(|c| c.is_ascii_digit()) && !t.is_empty()) && !running.contains(core)
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(text)
        })
        .collect()
}

fn docx(bytes: &[u8], check: Check<'_>) -> Result<Book, String> {
    use docx_rs::{DocumentChild, ParagraphChild, RunChild};
    let parsed = docx_rs::read_docx(bytes);
    check()?;
    let doc = parsed.map_err(|e| t!("book-damaged", detail = e.to_string()))?;
    let heading_ids: std::collections::HashSet<String> = doc
        .styles
        .styles
        .iter()
        .filter(|s| s.name.starts_with("Title") || s.name.starts_with("title") || matches!(s.name.get_heading_number(), Some(1 | 2)))
        .map(|s| s.style_id.clone())
        .collect();
    let mut out = Book::default();
    let mut current = Chapter::default();
    for child in &doc.document.children {
        check()?;
        let DocumentChild::Paragraph(p) = child else { continue };
        let text: String = p
            .children
            .iter()
            .filter_map(|c| match c {
                ParagraphChild::Run(r) => Some(r.children.iter().filter_map(|rc| match rc { RunChild::Text(t) => Some(t.text.clone()), RunChild::Tab(_) => Some(" ".into()), _ => None }).collect::<String>()),
                _ => None,
            })
            .collect();
        let style = p.property.style.as_ref().map(|s| s.val.clone()).unwrap_or_default();
        if heading_ids.contains(&style) && !text.trim().is_empty() {
            if !current.text.trim().is_empty() || !current.title.is_empty() {
                out.chapters.push(std::mem::take(&mut current));
            }
            current.title = text;
        } else {
            current.text.push_str(&text);
            current.text.push_str("\n\n");
        }
    }
    out.chapters.push(current);
    Ok(out)
}

fn html(source: &str, check: Check<'_>) -> Result<Book, String> {
    check()?;
    let doc = scraper::Html::parse_document(source);
    check()?;
    let mut out = Book::default();
    if let Ok(sel) = scraper::Selector::parse("title") {
        out.title = doc.select(&sel).next().map(|e| e.text().collect()).unwrap_or_default();
    }
    let mut parts = Vec::new();
    for part in H_SPLIT.split(source) {
        check()?;
        parts.push(part);
    }
    if parts.len() <= 1 {
        let (text, events) = html_text(&doc, check)?;
        out.chapters.push(Chapter { title: first_heading(&doc).unwrap_or_default(), text, skip: None });
        for (at, seq, kind, text) in events {
            out.pending_removals.push(removals::Pending {
                chapter: out.chapters.len() - 1,
                at,
                seq,
                kind,
                text,
            });
        }
        return Ok(out);
    }
    for part in parts {
        check()?;
        let frag = scraper::Html::parse_fragment(&format!("<h1{part}"));
        check()?;
        let title = first_heading(&frag).unwrap_or_default();
        let (mut text, mut events) = html_text(&frag, check)?;
        if let Some(rest) = text.trim_start().strip_prefix(title.as_str()) {
            let shift = text.len() - rest.len();
            for event in &mut events {
                event.0 = event.0.saturating_sub(shift);
            }
            text = rest.to_string();
        }
        out.chapters.push(Chapter { title, text, skip: None });
        for (at, seq, kind, text) in events {
            out.pending_removals.push(removals::Pending {
                chapter: out.chapters.len() - 1,
                at,
                seq,
                kind,
                text,
            });
        }
    }
    Ok(out)
}

static H_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<h[12]").expect("h split"));

fn markdown(source: &str, check: Check<'_>) -> Result<Book, String> {
    use pulldown_cmark::{Event, HeadingLevel, Parser, Tag, TagEnd};
    check()?;
    let mut out = Book::default();
    let mut current = Chapter::default();
    let mut in_heading: Option<HeadingLevel> = None;
    let mut heading = String::new();
    for ev in Parser::new(source) {
        check()?;
        match ev {
            Event::Start(Tag::Heading { level, .. }) if matches!(level, HeadingLevel::H1 | HeadingLevel::H2) => {
                in_heading = Some(level);
                heading.clear();
            }
            Event::End(TagEnd::Heading(level)) if in_heading == Some(level) => {
                in_heading = None;
                if !current.text.trim().is_empty() || !current.title.is_empty() {
                    out.chapters.push(std::mem::take(&mut current));
                }
                current.title = heading.trim().to_string();
            }
            Event::Text(t) | Event::Code(t) => {
                if in_heading.is_some() {
                    heading.push_str(&t);
                } else {
                    current.text.push_str(&t);
                }
            }
            Event::SoftBreak => current.text.push(' '),
            Event::HardBreak | Event::End(TagEnd::Paragraph) | Event::End(TagEnd::Item) | Event::End(TagEnd::Heading(_)) => current.text.push_str("\n\n"),
            _ => {}
        }
    }
    out.chapters.push(current);
    if out.title.is_empty() {
        out.title = out.chapters.first().map(|c| c.title.clone()).unwrap_or_default();
    }
    Ok(out)
}

fn txt(source: &str, check: Check<'_>) -> Result<Book, String> {
    check()?;
    let mut out = Book::default();
    let mut heads = Vec::new();
    for heading in TXT_HEADING.find_iter(source) {
        check()?;
        heads.push(heading);
    }
    check()?;
    if heads.len() < 2 {
        out.chapters.push(Chapter { title: String::new(), text: source.to_string(), skip: None });
        return Ok(out);
    }
    if heads[0].start() > 0 {
        out.chapters.push(Chapter { title: String::new(), text: source[..heads[0].start()].to_string(), skip: None });
    }
    for (k, h) in heads.iter().enumerate() {
        check()?;
        let end = heads.get(k + 1).map(|n| n.start()).unwrap_or(source.len());
        out.chapters.push(Chapter { title: h.as_str().trim().to_string(), text: source[h.end()..end].to_string(), skip: None });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::book_operations::{BookOperations, Cancel, CANCELLED};
    use std::cell::Cell;
    use uuid::Uuid;

    #[test]
    fn cancellation_interrupts_a_multi_chapter_parse() {
        let chapters = "<section><title>Глава</title><p>Текст.</p></section>".repeat(32);
        let xml = format!("<FictionBook><body>{chapters}</body></FictionBook>");
        let expected = parse("story.fb2", xml.as_bytes()).unwrap();
        assert_eq!(expected.chapters.len(), 32);

        let operations = BookOperations::default();
        let id = Uuid::new_v4();
        let operation = operations.start(Some(id)).unwrap();
        let book = parse_with_cancel("story.fb2", xml.as_bytes(), &|| operation.check()).unwrap();
        assert_eq!(book, expected);

        let calls = Cell::new(0);
        let result = parse_with_cancel("story.fb2", xml.as_bytes(), &|| {
            calls.set(calls.get() + 1);
            if calls.get() == 20 {
                assert_eq!(operations.cancel(id), Cancel::Accepted);
            }
            operation.check()
        });
        assert_eq!(result.unwrap_err(), CANCELLED);
        assert_eq!(calls.get(), 20);
        assert_eq!(operation.commit().unwrap_err(), CANCELLED);
    }

    #[test]
    fn cancellation_takes_precedence_over_damaged_and_empty_books() {
        for (name, bytes) in [("broken.fb2", "<"), ("empty.txt", "")] {
            let calls = Cell::new(0);
            let error = parse_with_cancel(name, bytes.as_bytes(), &|| {
                calls.set(calls.get() + 1);
                if calls.get() >= 3 { Err(CANCELLED.into()) } else { Ok(()) }
            }).unwrap_err();
            assert_eq!(error, CANCELLED);
        }
    }

    #[test]
    fn txt_chapters_and_cp1251_are_read() {
        let text = "Об издании\n\nГлава 1\nЖил-был кот.\n\nГлава 2\nИ пёс.\n";
        let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode(text);
        let b = parse("book.txt", &bytes).unwrap();
        let titles: Vec<&str> = b.chapters.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, vec!["", "Глава 1", "Глава 2"]);
        assert_eq!(b.chapters[2].text, "И пёс.");
    }

    #[test]
    fn markdown_and_html_headings_cut_chapters() {
        let md = parse("a.md", "# Книга\n\n## Первая\n\nТекст *один*.\n\n## Вторая\n\nТекст два.".as_bytes()).unwrap();
        assert_eq!(md.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), vec!["Книга", "Первая", "Вторая"]);
        assert_eq!(md.chapters[1].text, "Текст один.");
        let h = parse("a.html", "<html><head><title>T</title><style>p{}</style></head><body><h1>Оглавление</h1><p>1. Раз</p><h2>Раз</h2><p>Абзац <b>один</b>.</p><p>Два.</p></body></html>".as_bytes()).unwrap();
        assert_eq!(h.title, "T");
        assert_eq!(h.chapters.len(), 2);
        assert_eq!(h.chapters[0].skip.as_deref(), Some("toc"));
        assert_eq!(h.chapters[1].text, "Абзац один.\n\nДва.");
    }

    #[test]
    fn names_are_capital_words_inside_sentences_met_often_enough() {
        let text = "Утром Анна ушла. Потом пришёл Олег, и Анна обрадовалась. Вечером Анна и Олег гуляли.\n\nОлег улыбнулся. Вдруг позвонила Мария.";
        let chapters = vec![Chapter { title: String::new(), text: text.into(), skip: None }];
        assert_eq!(names(&chapters, 2, 10), vec![("Анна".to_string(), 3), ("Олег".to_string(), 2)]);
    }

    #[test]
    fn footnote_marks_and_site_addresses_are_taken_out_and_counted() {
        let xml = r##"<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns:l="http://www.w3.org/1999/xlink"><description><title-info><book-title>К</book-title></title-info></description><body><section><p>Слово<a l:href="#n1" type="note">[1]</a> тут.</p></section></body></FictionBook>"##;
        assert_eq!(parse("n.fb2", xml.as_bytes()).unwrap().chapters[0].text, "Слово тут.");
        let html = r##"<html><body><h1>Глава</h1><p>Он сказал<a epub:type="noteref" href="#n1">1</a> и ушёл<sup>2</sup>.</p><aside epub:type="footnote"><p>Пояснение.</p></aside></body></html>"##;
        assert_eq!(parse("n.html", html.as_bytes()).unwrap().chapters[0].text, "Он сказал и ушёл.");
        let b = parse("n.txt", "Текст[1] со сноской¹ и ссылкой (https://example.com/page). Конец.".as_bytes()).unwrap();
        assert_eq!(b.chapters[0].text, "Текст со сноской и ссылкой. Конец.");
        assert_eq!(b.removed, Removed { notes: 2, links: 1 });
        let units = parse("u.txt", "Дом в 120 м², куб 10³ см³.".as_bytes()).unwrap();
        assert_eq!(units.chapters[0].text, "Дом в 120 м², куб 10³ см³.");
        assert_eq!(units.removed.notes, 0);
    }

    fn restored_chapter(book: &Book, chapter: usize) -> String {
        let chars: Vec<char> = book.chapters[chapter].text.chars().collect();
        let mut out = String::new();
        for at in 0..=chars.len() {
            for stored in book
                .removals
                .iter()
                .filter(|stored| stored.chapter == chapter && stored.removal.offset == at)
            {
                out.push_str(&stored.removal.text);
            }
            if let Some(ch) = chars.get(at) {
                out.push(*ch);
            }
        }
        out
    }

    #[test]
    fn epub_removals_follow_toc_targets_formulas_translation_and_links() {
        let xhtml = r##"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
            <body>
                <p id="one">Старт 😀 x<sup>2</sup> + 10<sup>3</sup> + F1 + H2O + 120 м²<a epub:type="noteref" href="#n1">[1]</a> (https://example.com/a).</p>
                <p id="two">Глава 1. Слово<a epub:type="noteref" href="#n2">2</a>.</p>
                <aside id="n1" epub:type="footnote"><p>[1] Полезный перевод.</p></aside>
                <aside id="n2" epub:type="footnote"><p>[2] Второй перевод.</p></aside>
            </body></html>"##;
        let bytes = epub_fixture(&[("#one", "Первая"), ("#two", "Вторая")], xhtml);
        let book = parse("notes.epub", &bytes).unwrap();
        assert_eq!(chapter_pairs(&book), [
            ("Первая", "Старт 😀 x² + 10³ + F1 + H2O + 120 м²."),
            ("Вторая", "Глава 1. Слово."),
        ]);
        assert_eq!(book.removed, Removed { notes: 2, links: 1 });
        assert_eq!(
            book.removals.iter().map(|stored| stored.chapter).collect::<Vec<_>>(),
            vec![0, 0, 1]
        );

        let first: Vec<&StoredRemoval> =
            book.removals.iter().filter(|stored| stored.chapter == 0).collect();
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].removal.kind, RemovalKind::Note);
        assert_eq!(first[0].removal.text, "[1] Полезный перевод.");
        assert_eq!(first[1].removal.kind, RemovalKind::Link);
        assert_eq!(first[1].removal.text, " (https://example.com/a)");
        assert_eq!(first[0].removal.offset, "Старт 😀 x² + 10³ + F1 + H2O + 120 м²".chars().count());
        assert_eq!(first[1].removal.offset, first[0].removal.offset);
        assert_eq!((first[0].removal.order, first[1].removal.order), (0, 1));
        assert!(first[0].removal.before.ends_with("120 м²"));
        assert!(first[0].removal.after.starts_with('.'));
        assert_eq!(first[0].removal.id, "chapter-0-note-1");
        assert_eq!(first[1].removal.id, "chapter-0-link-1");

        let second = book.removals.iter().find(|stored| stored.chapter == 1).unwrap();
        assert_eq!(second.removal.kind, RemovalKind::Note);
        assert_eq!(second.removal.text, "[2] Второй перевод.");
        assert_eq!(second.removal.offset, "Глава 1. Слово".chars().count());
        assert!(second.removal.before.ends_with("Слово"));
        assert!(second.removal.after.starts_with('.'));
        assert_eq!(second.removal.id, "chapter-1-note-1");

        let restored = restored_chapter(&book, 0);
        assert!(restored.contains("Полезный перевод."));
        assert!(restored.contains("https://example.com/a"));
        let blocks = crate::speech::project::blocks_of(&restored, "n", None);
        assert!(blocks.iter().any(|block| block.text.contains("Полезный перевод.")));
    }

    #[test]
    fn fb2_links_a_note_body_once_and_keeps_formulas_and_numbers() {
        let xml = r##"<FictionBook xmlns:l="http://www.w3.org/1999/xlink"><body><section>
            <title><p>Глава 1</p></title>
            <p>Формула x² + 10³ + F1 + H2O + 120 м²: перевод<a type="note" l:href="#n">7</a>.</p>
            <p>Повтор<a type="note" l:href="#n">8</a>.</p>
        </section></body><body name="notes"><section id="n"><p>7. Полезный перевод.</p></section></body></FictionBook>"##;
        let book = parse("notes.fb2", xml.as_bytes()).unwrap();
        assert_eq!(book.chapters[0].title, "Глава 1");
        assert_eq!(
            book.chapters[0].text,
            "Формула x² + 10³ + F1 + H2O + 120 м²: перевод.\n\nПовтор."
        );
        assert_eq!(book.removed, Removed { notes: 2, links: 0 });
        assert_eq!(book.removals.len(), 2);
        assert_eq!(book.removals[0].removal.text, "7. Полезный перевод.");
        assert_eq!(book.removals[1].removal.text, "8");
        assert_eq!(
            book.removals[0].removal.offset,
            "Формула x² + 10³ + F1 + H2O + 120 м²: перевод".chars().count()
        );
        assert_eq!(
            book.removals[1].removal.offset,
            "Формула x² + 10³ + F1 + H2O + 120 м²: перевод.\n\nПовтор"
                .chars()
                .count()
        );
        let restored = restored_chapter(&book, 0);
        assert_eq!(restored.matches("Полезный перевод.").count(), 1);
    }

    #[test]
    fn plain_text_removals_survive_emoji_tidy_duplicate_lines_and_cp1251() {
        let text = "Глава 1\n😀 До [1] середины. Ссылка (https://example.com/a).\nСтрока [2].\nСтрока [2].\n\nГлава 2\nТекст[3].";
        let book = parse("plain.txt", text.as_bytes()).unwrap();
        assert_eq!(book.chapters.len(), 2);
        assert_eq!(
            book.chapters[0].text,
            "😀 До середины. Ссылка.\nСтрока .\nСтрока ."
        );
        assert_eq!(book.removed, Removed { notes: 4, links: 1 });
        assert_eq!(
            book.removals
                .iter()
                .filter(|stored| stored.chapter == 0)
                .map(|stored| stored.removal.kind)
                .collect::<Vec<_>>(),
            vec![
                RemovalKind::Note,
                RemovalKind::Link,
                RemovalKind::Note,
                RemovalKind::Note,
            ]
        );
        let first = book.removals.iter().find(|stored| stored.chapter == 0).unwrap();
        assert_eq!(first.removal.offset, "😀 До".chars().count());
        assert_eq!(first.removal.text, " [1]");
        let duplicate_lines: Vec<usize> = book
            .removals
            .iter()
            .filter(|stored| stored.chapter == 0 && stored.removal.text == "[2]")
            .map(|stored| stored.removal.offset)
            .collect();
        assert_eq!(duplicate_lines.len(), 2);
        assert_ne!(duplicate_lines[0], duplicate_lines[1]);
        assert_eq!(
            restored_chapter(&book, 0),
            "😀 До [1] середины. Ссылка (https://example.com/a).\nСтрока [2].\nСтрока [2]."
        );

        let cyrillic = "Глава 1\nТекст [4] и конец.\nГлава 2\nКонец.";
        let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode(cyrillic);
        let decoded = parse("legacy.txt", &bytes).unwrap();
        assert_eq!(decoded.chapters[0].text, "Текст и конец.");
        assert_eq!(decoded.removed, Removed { notes: 1, links: 0 });
        assert_eq!(decoded.removals.len(), 1);
        assert_eq!(decoded.removals[0].removal.offset, "Текст".chars().count());
        assert_eq!(decoded.removals[0].removal.text, " [4]");
    }

    #[test]
    fn old_book_json_without_removal_details_still_loads() {
        let old = r#"{"title":"Книга","author":"Автор","lang":"ru","chapters":[{"title":"Глава","text":"Текст"}],"removed":{"notes":0,"links":0}}"#;
        let book: Book = serde_json::from_str(old).unwrap();
        assert!(book.removals.is_empty());
        assert!(book.pending_removals.is_empty());
        assert_eq!(book.chapters[0].text, "Текст");
    }

    #[test]
    fn xml_declaration_changes_only_the_first_separator_byte() {
        let tail = "\tversion='1.0'?>\r\n<p>山  &amp;\tморе</p>";
        for prefix in ["<?xml", "\u{feff}<?xml"] {
            for (separator, expected) in [("\t", " "), ("\n", " "), ("\r", " "), ("\r\n", " \n")] {
                let source = format!("{prefix}{separator}{tail}");
                assert_eq!(normalize_xml_declaration(&source), format!("{prefix}{expected}{tail}"));
            }
        }
        for source in [
            "Текст", "<?xml version='1.0'?>", "\u{feff}<?xml \nversion='1.0'?>",
            "<?xml-stylesheet\thref='style.css'?>", "<p><?xml\nversion='1.0'?></p>",
            " <?xml\tversion='1.0'?>", "<?XML\rversion='1.0'?>", "<?xml\u{a0}version='1.0'?>",
            "<?xml\u{c}version='1.0'?>", "<?xml",
        ] {
            assert!(matches!(normalize_xml_declaration(source), Cow::Borrowed(text) if text == source));
        }
    }

    #[test]
    fn fb2_xml_declaration_whitespace_preserves_chapters() {
        for bom in ["", "\u{feff}"] {
            for separator in [" ", "\t", "\n", "\r", "\r\n"] {
                let xml = format!(r#"{bom}<?xml{separator}version="1.0" encoding="UTF-8"?>
                    <FictionBook><body>
                        <section><title><p>山</p></title><p>Утро &amp; café.</p><p>Путь.</p></section>
                        <section><title><p>海</p></title><p>Вечер.</p></section>
                    </body></FictionBook>"#);
                let book = parse("journey.fb2", xml.as_bytes()).unwrap();
                assert_eq!(chapter_pairs(&book), [("山", "Утро & café.\n\nПуть."), ("海", "Вечер.")]);
            }
        }
        let damaged = "<?xml\nversion='1.0'?><FictionBook><body><section><p>Текст.</p></body></FictionBook>";
        assert!(parse("broken.fb2", damaged.as_bytes()).is_err());
    }

    #[test]
    fn fb2_does_not_normalize_a_terminator_inside_a_declaration_value() {
        for separator in ["\n", "\r", "\r\n", "\t"] {
            for attributes in ["version='1.0?>'", r#"version="1.0?>""#, r#"version='1.0' encoding="UTF?>-8""#] {
                let xml = format!("<?xml{separator}{attributes}?><FictionBook><body><p>Text</p></body></FictionBook>");
                assert!(matches!(normalize_xml_declaration(&xml), Cow::Borrowed(text) if text == xml));
                assert!(parse("broken.fb2", xml.as_bytes()).is_err());
            }
        }
        let xml = "<?xml\nversion='1.0'?><FictionBook><body><p>It's ?> here.</p></body></FictionBook>";
        let book = parse("valid.fb2", xml.as_bytes()).unwrap();
        assert_eq!(chapter_pairs(&book), [("", "It's ?> here.")]);
    }

    #[test]
    fn fb2_reports_original_error_coordinates_after_xml_declaration() {
        for (separator, row) in [(" ", 3), ("\t", 3), ("\r", 3), ("\r\n", 4), ("\n", 4)] {
            let xml = format!("<?xml{separator}version='1.0'?>\n<FictionBook><body>\n  </section></FictionBook>");
            let error = parse("broken.fb2", xml.as_bytes()).unwrap_err();
            assert!(error.contains(&format!("at {row}:3")), "{error}");
        }
        for bom in ["", "\u{feff}"] {
            let xml = format!("{bom}<?xml\nversion='1.0'?><FictionBook>山</body>");
            let error = fb2(&xml, &|| Ok(())).unwrap_err();
            assert!(error.contains("at 2:30"), "{error}");
        }
    }

    #[test]
    fn fb2_sections_author_and_notes() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns:l="http://www.w3.org/1999/xlink"><description><title-info><author><first-name>Лев</first-name><last-name>Толстой</last-name></author><book-title>Повесть</book-title><lang>ru</lang></title-info></description><body><section><title><p>Глава 1</p></title><p>Раз.</p><p>Два.</p></section><section><title><p>Глава 2</p></title><p>Три.</p></section></body><body name="notes"><section><p>Сноска</p></section></body></FictionBook>"#;
        let b = parse("b.fb2", xml.as_bytes()).unwrap();
        assert_eq!((b.title.as_str(), b.author.as_str(), b.lang.as_str()), ("Повесть", "Лев Толстой", "ru"));
        assert_eq!(b.chapters.len(), 2);
        assert_eq!(b.chapters[0].text, "Раз.\n\nДва.");
    }

    #[test]
    fn fb2_keeps_epigraph_and_nested_headings_and_counts_note_once() {
        let xml = r#"<FictionBook><body>
            <title><p>Книга</p></title><epigraph><p>Эпиграф.</p></epigraph>
            <section><title><p>Глава</p></title>
                <p>Слово<a type="note">[1]</a>.</p>
                <section><title><p>В начале</p></title><p>Утром.</p></section>
            </section>
        </body><body name="Notes"><section><p>Сноска.</p></section></body></FictionBook>"#;
        let book = parse("nested.fb2", xml.as_bytes()).unwrap();
        assert_eq!(chapter_pairs(&book), [("", "Эпиграф."), ("Глава", "Слово.\n\nВ начале\n\nУтром.")]);
        assert_eq!(book.removed.notes, 1);
    }

    #[test]
    fn fb2_keeps_interleaved_body_text_in_reading_order() {
        let xml = r#"<FictionBook><body>
            <p>До <emphasis>глав</emphasis>.</p>
            <section><title><p>Часть <strong>I</strong></p><p>День</p></title><p>Све<emphasis>тло</emphasis>.</p></section>
            <epigraph><p>Между.</p><text-author>Автор</text-author></epigraph>
            <section><title><p>Часть II</p></title><p>Темно.</p></section>
            <p>После.</p><p>Конец.</p>
        </body><body name="COMMENTS"><p>Лишнее.</p></body>
        <body><title><p>Не читать</p></title><p>Без секций.</p></body></FictionBook>"#;
        let book = parse("mixed.fb2", xml.as_bytes()).unwrap();
        assert_eq!(chapter_pairs(&book), [
            ("", "До глав."), ("Часть I. День", "Светло."), ("", "Между.\n\nАвтор"),
            ("Часть II", "Темно."), ("", "После.\n\nКонец."), ("", "Без секций."),
        ]);
    }

    fn chapter_pairs(book: &Book) -> Vec<(&str, &str)> {
        book.chapters.iter().map(|c| (c.title.as_str(), c.text.as_str())).collect()
    }

    #[test]
    fn fb2_keeps_text_around_nested_sections_but_not_the_note_body() {
        let xml = r##"<FictionBook xmlns:l="http://www.w3.org/1999/xlink"><body>
            <p>До рассвета.</p>
            <section><title><p>Путь</p></title><p>Вышли.</p>
                <section><title><p>山</p></title>
                    <p>У café<a type="note" l:href="#n">7</a> свернули.</p>
                </section>
                <p>После перевала.</p>
            </section>
            <p>Между главами.</p>
            <section><title><p>海</p></title><p>Пришли.</p></section>
            <p>Конец.</p>
        </body><body name="notes"><section id="n"><p>[7] Пояснение.</p></section></body></FictionBook>"##;
        let book = parse("journey.fb2", xml.as_bytes()).unwrap();
        assert_eq!(chapter_pairs(&book), [
            ("", "До рассвета."),
            ("Путь", "Вышли.\n\n山\n\nУ café свернули.\n\nПосле перевала."),
            ("", "Между главами."),
            ("海", "Пришли."),
            ("", "Конец."),
        ]);
        assert_eq!(book.removed.notes, 1);
    }

    fn epub_fixture(targets: &[(&str, &str)], xhtml: &str) -> Vec<u8> {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let mut points = String::new();
        for (index, (fragment, label)) in targets.iter().enumerate() {
            let order = index + 1;
            points.push_str(&format!(r#"<navPoint id="p{order}" playOrder="{order}">
                <navLabel><text>{label}</text></navLabel><content src="book.xhtml{fragment}"/>
            </navPoint>"#));
        }
        let ncx = format!(r#"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
            <head><meta name="dtb:uid" content="test"/></head><docTitle><text>Книга</text></docTitle>
            <navMap>{points}</navMap></ncx>"#);
        let container = r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
            <rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
        let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
            <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                <dc:identifier id="uid">test</dc:identifier><dc:title>Книга</dc:title><dc:language>ru</dc:language>
            </metadata>
            <manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
                <item id="book" href="book.xhtml" media-type="application/xhtml+xml"/></manifest>
            <spine toc="ncx"><itemref idref="book"/></spine></package>"#;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (path, data) in [
            ("mimetype", "application/epub+zip"), ("META-INF/container.xml", container),
            ("content.opf", opf), ("toc.ncx", &ncx), ("book.xhtml", xhtml),
        ] {
            zip.start_file(path, options).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn epub_xml_declaration_whitespace_preserves_prefixed_xhtml_anchors() {
        for separator in [" ", "\t", "\n", "\r", "\r\n"] {
            let xhtml = format!(r#"<?xml{separator}version="1.0"?>
                <x:html xmlns:x="http://www.w3.org/1999/xhtml"><x:body>
                    <x:p xml:id="a">Рассвет.</x:p><x:p>山.</x:p>
                    <x:p xml:id="b">Закат.</x:p>
                </x:body></x:html>"#);
            let bytes = epub_fixture(&[("#a", "Утро"), ("#b", "Вечер")], &xhtml);
            let book = parse("day.epub", &bytes).unwrap();
            assert_eq!(chapter_pairs(&book), [("Утро", "Рассвет.\n\n山."), ("Вечер", "Закат.")]);
        }
    }

    #[test]
    fn epub_cuts_at_an_encoded_inline_anchor_in_reading_order_and_omits_the_note() {
        let xhtml = r##"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
            <body><p>Пролог.</p><section id="day"><p>Утро.</p>
                <section><p>До café<a epub:type="noteref" href="#n">7</a>.<span id="夜">После 東京.</span></p></section>
                <aside id="n" epub:type="footnote"><p>[7] Пояснение.</p></aside>
                <p>Ночь.</p>
            </section><p>Конец.</p></body></html>"##;
        let bytes = epub_fixture(&[("#%E5%A4%9C", "Вечер"), ("#day", "День")], xhtml);
        let book = parse("day.epub", &bytes).unwrap();
        assert_eq!(chapter_pairs(&book), [
            ("", "Пролог."),
            ("День", "Утро.\n\nДо café."),
            ("Вечер", "После 東京.\n\nНочь.\n\nКонец."),
        ]);
        assert_eq!(book.removed.notes, 1);
    }

    #[test]
    fn epub_xhtml_resolves_encoded_anchors_and_counts_only_the_reference() {
        let xhtml = r##"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
            <head><title/></head><body><span id="a"/>
            <p>Текст <em>главы</em><a epub:type="noteref" href="#n">1</a>.</p>
            <aside id="n" epub:type="footnote"><p>Примечание.</p></aside>
            <p id="б">Текст эпилога.</p></body></html>"##;
        let bytes = epub_fixture(&[("#a", "Глава"), ("#%D0%B1", "Эпилог")], xhtml);
        let book = parse("anchors.epub", &bytes).unwrap();
        assert_eq!(chapter_pairs(&book), [("Глава", "Текст главы."), ("Эпилог", "Текст эпилога.")]);
        assert_eq!(book.removed.notes, 1);
    }

    #[test]
    fn epub_html_uses_document_order_and_keeps_prologue_and_tail() {
        let html = r#"<html><head><title/><script src="local.js"/><style /></head><body>
            <nav><h1>Меню</h1></nav><h1> </h1><h2>До <i>глав</i></h2><p>Пролог.</p>
            <p id="a"><span id="same">Раз</span>&nbsp;и два<a role="doc-noteref">1</a>.</p>
            <aside role="doc-footnote">Сноска.</aside>
            <p id="b">Три.<br>Хвост.</p></body></html>"#;
        let bytes = epub_fixture(&[
            ("", " "), ("#b", "Вторая"), ("#missing", "Нет"), ("#a", "Первая"),
            ("#same", "Повтор"), ("#b", "Ещё раз"),
        ], html);
        let book = parse("loose.epub", &bytes).unwrap();
        assert_eq!(chapter_pairs(&book), [
            ("До глав", "До глав\n\nПролог."), ("Первая", "Раз и два."), ("Вторая", "Три.\n\nХвост."),
        ]);
        assert_eq!(book.removed.notes, 1);
    }

    #[test]
    fn epub_prefixed_xhtml_uses_heading_for_blank_label_and_preserves_whole_document() {
        let xhtml = r#"<x:html xmlns:x="http://www.w3.org/1999/xhtml"><x:head><x:title/></x:head>
            <x:body><x:p>Вступление.</x:p><x:h3>Заголовок</x:h3><x:p>Конец.</x:p></x:body></x:html>"#;
        let bytes = epub_fixture(&[("", " "), ("#unknown", "Чужое")], xhtml);
        let book = parse("heading.epub", &bytes).unwrap();
        assert_eq!(chapter_pairs(&book), [("Заголовок", "Вступление.\n\nЗаголовок\n\nКонец.")]);
    }

    #[test]
    fn epub_chapters_follow_the_toc() {
        use rbook::epub::{Epub, EpubChapter};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.epub");
        Epub::new()
            .edit()
            .title("Сказка")
            .author("Автор")
            .language("ru")
            .chapter(EpubChapter::new("Начало").xhtml_body("<p>Жил-был кот.</p><p>Он спал.</p>"))
            .chapter(EpubChapter::new("Конец").xhtml_body("<p>Кот проснулся.</p>"))
            .write()
            .save(&path)
            .unwrap();
        let b = parse("b.epub", &std::fs::read(&path).unwrap()).unwrap();
        assert_eq!((b.title.as_str(), b.author.as_str(), b.lang.as_str()), ("Сказка", "Автор", "ru"));
        let real: Vec<&Chapter> = b.chapters.iter().filter(|c| c.skip.is_none()).collect();
        assert_eq!(real.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), vec!["Начало", "Конец"]);
        assert!(real[0].text.contains("Жил-был кот.") && real[0].text.contains("Он спал."));
    }

    #[test]
    fn docx_headings_cut_chapters() {
        use docx_rs::{Docx, Paragraph, Run, Style, StyleType};
        let mut buf = std::io::Cursor::new(Vec::new());
        Docx::new()
            .add_style(Style::new("Heading1", StyleType::Paragraph).name("Heading 1"))
            .add_paragraph(Paragraph::new().add_run(Run::new().add_text("Глава первая")).style("Heading1"))
            .add_paragraph(Paragraph::new().add_run(Run::new().add_text("Текст главы.")))
            .add_paragraph(Paragraph::new().add_run(Run::new().add_text("Глава вторая")).style("Heading1"))
            .add_paragraph(Paragraph::new().add_run(Run::new().add_text("Ещё текст.")))
            .build()
            .pack(&mut buf)
            .unwrap();
        let b = parse("d.docx", &buf.into_inner()).unwrap();
        assert_eq!(b.chapters.iter().map(|c| (c.title.as_str(), c.text.as_str())).collect::<Vec<_>>(), vec![("Глава первая", "Текст главы."), ("Глава вторая", "Ещё текст.")]);
    }
}

#[cfg(test)]
mod pdf_checks {
    use super::{parse, Chapter};
    use lopdf::{dictionary, Bookmark, Document, Object, Stream};

    enum Outline {
        Present,
        Missing,
        Broken,
    }

    fn pdf_fixture(outline: Outline) -> Vec<u8> {
        let mut doc = Document::with_version("1.5");
        let pages = doc.new_object_id();
        let font = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let mut kids = Vec::new();
        for line in ["A short preface.", "We set sail.", "The wind rose.", "Land appeared.", "We reached home."] {
            let content = format!("BT /F1 12 Tf 72 720 Td ({line}) Tj ET");
            let stream = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            kids.push(doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages, "Contents" => stream,
            }));
        }
        doc.objects.insert(pages, dictionary! {
            "Type" => "Pages",
            "Kids" => kids.iter().copied().map(Object::Reference).collect::<Vec<_>>(),
            "Count" => kids.len() as i64,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        }.into());
        let mut catalog = dictionary! { "Type" => "Catalog", "Pages" => pages };
        if !matches!(outline, Outline::Missing) {
            let bookmark = |title: &str, page: usize| Bookmark::new(title.into(), [0.0; 3], 0, kids[page - 1]);
            doc.add_bookmark(bookmark("帰港", 4), None);
            let voyage = doc.add_bookmark(bookmark("В пути", 2), None);
            doc.add_bookmark(bookmark("La tempête", 3), Some(voyage));
            doc.add_bookmark(bookmark("Duplicate", 2), None);
            let root = doc.build_outline().unwrap();
            if matches!(outline, Outline::Broken) {
                doc.get_dictionary_mut(root).unwrap().set("First", 42);
            }
            catalog.set("Outlines", root);
        }
        let catalog_id = doc.add_object(catalog);
        doc.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn top_level_bookmarks_keep_the_preface_and_first_title_per_page_in_reading_order() {
        let bytes = pdf_fixture(Outline::Present);
        let book = parse("book.pdf", &bytes).unwrap();
        assert_eq!(book.chapters, [
            Chapter { title: String::new(), text: "A short preface.".into(), skip: None },
            Chapter { title: "В пути".into(), text: "We set sail.\n\nThe wind rose.".into(), skip: None },
            Chapter { title: "帰港".into(), text: "Land appeared.\n\nWe reached home.".into(), skip: None },
        ]);
    }

    fn assert_whole_book(bytes: &[u8]) {
        let book = parse("book.pdf", bytes).unwrap();
        assert_eq!(book.title, "book");
        assert_eq!(book.chapters, [Chapter {
            title: String::new(),
            text: "A short preface.\n\nWe set sail.\n\nThe wind rose.\n\nLand appeared.\n\nWe reached home.".into(),
            skip: None,
        }]);
    }

    #[test]
    fn missing_outline_keeps_all_pages_in_one_chapter() {
        assert_whole_book(&pdf_fixture(Outline::Missing));
    }

    #[test]
    fn invalid_first_outline_reference_keeps_all_pages_in_one_chapter() {
        assert_whole_book(&pdf_fixture(Outline::Broken));
    }

    #[test]
    fn truncated_pdf_is_rejected() {
        let bytes = pdf_fixture(Outline::Present);
        assert!(parse("book.pdf", &bytes[..16]).is_err());
    }
}

#[cfg(test)]
mod live {
    /// Разбор настоящего PDF: `BOOK_PDF` — путь к файлу.
    #[test]
    #[ignore]
    fn a_real_pdf_gives_chapters() {
        let path = std::env::var("BOOK_PDF").expect("BOOK_PDF");
        let b = super::parse(&path, &std::fs::read(&path).unwrap()).unwrap();
        for c in &b.chapters {
            eprintln!("[{}] {:?} chars={} head={:?}", c.skip.as_deref().unwrap_or("-"), c.title, c.text.chars().count(), c.text.chars().take(80).collect::<String>());
        }
        assert!(!b.chapters.is_empty());
    }

    /// A real book cut into blocks as the window imports it, every block without a word to say printed: `BOOK` — the
    /// book's file.
    #[test]
    #[ignore]
    fn a_real_book_s_blocks_without_words() {
        let path = std::env::var("BOOK").expect("BOOK");
        let b = super::parse(&path, &std::fs::read(&path).unwrap()).unwrap();
        let (mut total, mut wordless) = (0, 0);
        for c in &b.chapters {
            for (speaker, text) in crate::speech::project::split_text_lines(&c.text, "n", None) {
                total += 1;
                if crate::audio::qc::normalize(&text).is_empty() {
                    wordless += 1;
                    eprintln!("[{}] {speaker}: {text:?}", c.title);
                }
            }
        }
        eprintln!("blocks {total}, without a word {wordless}");
    }
}
