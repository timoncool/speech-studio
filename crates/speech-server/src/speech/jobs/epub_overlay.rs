//! EPUB 3 Media Overlays built from the exact montage the ordinary export uses.

use super::{
    build_mix, chapter_split_error, decode_export, existing_names, export_sample, file_stem, loudness,
    export_sources::Report, input_digest, move_exclusive, peak_for, plan_with_sources, reserve_name,
    Cue, ExportOpts, ExportRequest, SelectedExport, SpeechPaths, SR,
};
use crate::speech::project::{self as sp, SpeechProject, Take};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MP3_RATE: u32 = 48_000;
const MP3_KBPS: u32 = 192;
const CONTAINER_PATH: &str = "META-INF/container.xml";
const OPF_PATH: &str = "OEBPS/package.opf";
const NAV_PATH: &str = "OEBPS/nav.xhtml";
const MIMETYPE: &[u8] = b"application/epub+zip";

fn xml_clean(text: &str) -> String {
    text.chars().filter(|c| matches!(*c, '\t' | '\n' | '\r') || (*c >= ' ' && *c != '\u{fffe}' && *c != '\u{ffff}')).collect()
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in xml_clean(text).chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

fn book_language(project: &SpeechProject) -> String {
    let lang = project.settings.lang.trim().to_ascii_lowercase();
    if !lang.is_empty() && lang != "auto" && (2..=3).contains(&lang.len()) && lang.chars().all(|c| c.is_ascii_alphabetic()) {
        lang
    } else {
        "und".into()
    }
}

fn book_title(project: &SpeechProject) -> String {
    let title = project.book.as_ref().map(|b| b.title.trim()).filter(|t| !t.is_empty())
        .or_else(|| (!project.name.trim().is_empty()).then_some(project.name.trim()));
    title.unwrap_or("Speech Studio").to_string()
}

fn chapter_title(project: &SpeechProject, index: usize) -> String {
    let title = project.chapters.get(index).map(|c| c.title.trim()).filter(|t| !t.is_empty());
    if let Some(title) = title {
        return title.to_string();
    }
    chapter_number_title(project, index)
}

fn chapter_number_title(project: &SpeechProject, index: usize) -> String {
    let n = index + 1;
    match project.settings.lang.trim().to_ascii_lowercase().as_str() {
        "ru" => format!("Глава {n}"),
        "zh" => format!("第 {n} 章"),
        "es" | "pt" => format!("Capítulo {n}"),
        "fr" => format!("Chapitre {n}"),
        "tr" => format!("Bölüm {n}"),
        _ => format!("Chapter {n}"),
    }
}

fn clock_us(us: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:06}",
        us / 3_600_000_000,
        (us / 60_000_000) % 60,
        (us / 1_000_000) % 60,
        us % 1_000_000,
    )
}

fn frames_us(frames: u64, rate: u32) -> u64 {
    frames.saturating_mul(1_000_000) / u64::from(rate.max(1))
}

fn parse_clock(value: &str) -> Result<f64, String> {
    let value = value.trim();
    let parse = |s: &str| s.parse::<f64>().map_err(|e| format!("{value}: {e}"));
    let seconds = if let Some(ms) = value.strip_suffix("ms") {
        parse(ms)? / 1000.0
    } else if let Some(s) = value.strip_suffix('s') {
        parse(s)?
    } else {
        let parts: Vec<_> = value.split(':').collect();
        match parts.as_slice() {
            [minutes, seconds] => parse(minutes)? * 60.0 + parse(seconds)?,
            [hours, minutes, seconds] => parse(hours)? * 3600.0 + parse(minutes)? * 60.0 + parse(seconds)?,
            _ => parse(value)?,
        }
    };
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(format!("invalid media clock {value:?}"));
    }
    Ok(seconds)
}

fn safe_id(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn zip_safe(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains('\\')
        && !name.contains('\0')
        && name.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

fn resolve_relative(base: &str, href: &str) -> Result<String, String> {
    if href.is_empty() || href.starts_with('/') || href.contains('\\') || href.contains(':') || href.contains('\0') {
        return Err(format!("invalid relative EPUB link {href:?}"));
    }
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for part in href.split('/') {
        match part {
            "" | "." => return Err(format!("invalid relative EPUB link {href:?}")),
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!("EPUB link leaves the archive: {href}"));
                }
            }
            _ => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

fn text_of(node: roxmltree::Node) -> String {
    node.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect()
}

fn child<'a, 'i>(node: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    node.children().find(|n| n.is_element() && n.tag_name().name() == name)
}

pub(crate) fn name_pending(workspace: &Path, pid: &str, name: &str) -> bool {
    let key = publication_key(workspace, pid);
    let name = publication_name(name);
    publication_gate().lock().unwrap_or_else(|p| p.into_inner())
        .get(&key).is_some_and(|names| names.contains(&name))
}

pub(crate) fn with_publication_read<T>(workspace: &Path, pid: &str, read: impl FnOnce(&HashSet<String>) -> T) -> T {
    let key = publication_key(workspace, pid);
    let gate = publication_gate().lock().unwrap_or_else(|p| p.into_inner());
    let empty = HashSet::new();
    read(gate.get(&key).unwrap_or(&empty))
}

fn publication_key(workspace: &Path, pid: &str) -> (PathBuf, String) {
    let path = std::fs::canonicalize(workspace)
        .or_else(|_| std::path::absolute(workspace))
        .unwrap_or_else(|_| workspace.to_path_buf());
    (path, pid.to_string())
}

pub(crate) fn publication_name(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.nfc().collect::<String>().to_uppercase()
}

fn publication_gate() -> &'static Mutex<HashMap<(PathBuf, String), HashSet<String>>> {
    static GATE: OnceLock<Mutex<HashMap<(PathBuf, String), HashSet<String>>>> = OnceLock::new();
    GATE.get_or_init(Default::default)
}

struct PublicationGuard {
    key: (PathBuf, String),
    names: Vec<String>,
    committed: bool,
}

impl PublicationGuard {
    fn finish(&mut self) {
        let mut gate = publication_gate().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(names) = gate.get_mut(&self.key) {
            for name in &self.names {
                names.remove(name);
            }
            if names.is_empty() {
                gate.remove(&self.key);
            }
        }
    }

    fn commit(mut self) {
        self.finish();
        self.committed = true;
    }
}

impl Drop for PublicationGuard {
    fn drop(&mut self) {
        if !self.committed {
            self.finish();
        }
    }
}

fn begin_publication(workspace: &Path, pid: &str, names: [&str; 3]) -> Result<PublicationGuard, String> {
    let key = publication_key(workspace, pid);
    let names: Vec<String> = names.into_iter().map(publication_name).collect();
    if names.iter().collect::<HashSet<_>>().len() != names.len() {
        return Err("EPUB publication requires three different filenames".into());
    }
    let mut gate = publication_gate().lock().unwrap_or_else(|p| p.into_inner());
    let entry = gate.entry(key.clone()).or_default();
    if names.iter().any(|n| entry.contains(n)) {
        return Err(format!("EPUB publication is already active for {pid}"));
    }
    entry.extend(names.iter().cloned());
    Ok(PublicationGuard { key, names, committed: false })
}

pub(crate) fn validate_options(opts: &ExportOpts) -> Result<(), String> {
    if opts.format != "epub" {
        return Ok(());
    }
    if opts.per_block || opts.per_chapter || opts.stems || opts.allow_unvoiced {
        return Err("EPUB does not accept per_block, per_chapter, stems or allow_unvoiced".into());
    }
    if opts.part_minutes.is_some_and(|minutes| minutes > 0) {
        return Err("EPUB cannot be split with part_minutes".into());
    }
    if opts.quality.rate.is_some() || opts.quality.bits.is_some() || opts.quality.kbps.is_some() {
        return Err("EPUB uses its own audio settings and refuses manual sample_rate, bits or kbps".into());
    }
    Ok(())
}

pub(crate) fn validate_project_target(project: &SpeechProject, chapter: Option<&str>) -> Result<(), String> {
    if let Some(id) = chapter {
        if id.trim().is_empty() || project.chapters.iter().filter(|c| c.id == id).count() != 1 {
            return Err("EPUB chapter must be one existing chapter id, not a title or an empty value".into());
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) type PublicationHook = std::sync::Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

#[cfg(test)]
thread_local! {
    static TEST_PUBLICATION_HOOK: std::cell::RefCell<Option<PublicationHook>> = const { std::cell::RefCell::new(None) };
    static TEST_ENCODE_FAILURE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_publication_hook<T>(hook: Option<PublicationHook>, run: impl FnOnce() -> T) -> T {
    let previous = TEST_PUBLICATION_HOOK.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), hook));
    struct Restore(Option<PublicationHook>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_PUBLICATION_HOOK.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(previous);
    run()
}

#[cfg(test)]
pub(crate) fn with_encode_failure<T>(chapter: usize, run: impl FnOnce() -> T) -> T {
    let previous = TEST_ENCODE_FAILURE.with(|slot| slot.replace(Some(chapter)));
    struct Restore(Option<usize>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_ENCODE_FAILURE.with(|slot| slot.set(self.0.take()));
        }
    }
    let _restore = Restore(previous);
    run()
}

fn publication_stage(stage: &str) -> Result<(), String> {
    #[cfg(test)]
    if let Some(hook) = TEST_PUBLICATION_HOOK.with(|slot| slot.borrow().clone()) {
        return hook(stage);
    }
    let _ = stage;
    Ok(())
}

#[derive(Clone, Debug)]
struct AudioExpectation {
    bytes: u64,
    blake3: String,
    decoded_frames: u64,
    rate: u32,
}

struct ExpectedEpub {
    entries: Vec<String>,
    audio: BTreeMap<String, AudioExpectation>,
    overlays: BTreeMap<String, u64>,
    spine: Vec<String>,
    total_us: u64,
}

struct WordRange {
    start_token: usize,
    end_token: usize,
    begin: usize,
    end: usize,
}

struct SmilPar {
    text_id: String,
    begin: usize,
    end: usize,
    order: usize,
}

struct ChapterDoc {
    index: usize,
    title: String,
    xhtml_name: String,
    smil_name: String,
    audio_name: String,
    audio_path: PathBuf,
    audio: AudioExpectation,
    xhtml: String,
    smil: String,
    duration_us: u64,
}

struct Mp3Metrics {
    delay_frames: usize,
}

fn encode_mp3(samples: &[f32], path: &Path, chapter: usize) -> Result<(), String> {
    #[cfg(test)]
    if TEST_ENCODE_FAILURE.with(|slot| slot.get()) == Some(chapter) {
        return Err(format!("synthetic EPUB encoding failure in chapter {chapter}"));
    }
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut sink = BufWriter::new(file);
    audio_post::encode::mp3_dual_mono(samples, MP3_RATE, MP3_RATE, MP3_KBPS, &mut sink)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    sink.flush().map_err(|e| format!("{}: {e}", path.display()))?;
    sink.get_ref().sync_all().map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(())
}

fn measure_mp3_codec(work: &Path) -> Result<Mp3Metrics, String> {
    let n = (SR as f64 * 0.6) as usize;
    let start = (SR as f64 * 0.08) as usize;
    let active = (SR as f64 * 0.24) as usize;
    let mut calibration = vec![0.0f32; n];
    for i in 0..active {
        let t = i as f64 / SR as f64;
        let phase = std::f64::consts::TAU * t * (300.0 + 0.5 * (2_500.0 / 0.24) * t);
        calibration[start + i] = 0.6 * phase.sin() as f32;
    }
    let expected = audio_post::resample::mono(&calibration, SR, MP3_RATE)
        .map_err(|e| format!("EPUB MP3 calibration resample: {e}"))?;
    let path = work.join("mp3-calibration.mp3");
    encode_mp3(&expected, &path, 0)?;
    let (decoded, rate) = decode_export(&path, work, None)?;
    if rate != MP3_RATE {
        return Err(format!("EPUB MP3 calibration decoded at {rate} Hz, expected {MP3_RATE}"));
    }
    let probe_start = start * 2 + MP3_RATE as usize / 200;
    let probe_len = (MP3_RATE as usize / 20).min(expected.len().saturating_sub(probe_start));
    if probe_len == 0 {
        return Err("EPUB MP3 calibration has no probe interval".into());
    }
    let reference = &expected[probe_start..probe_start + probe_len];
    let energy = reference.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>().max(1e-12);
    let max_delay = MP3_RATE as usize / 5;
    let mut best = (0usize, f64::INFINITY);
    for delay in 0..=max_delay {
        let begin = delay + probe_start;
        if begin + probe_len > decoded.len() {
            break;
        }
        let error = decoded[begin..begin + probe_len].iter().zip(reference).map(|(a, b)| {
            let d = f64::from(*a) - f64::from(*b);
            d * d
        }).sum::<f64>();
        if error < best.1 {
            best = (delay, error);
        }
    }
    if !best.1.is_finite() || best.1 >= 0.1 * energy {
        return Err("EPUB MP3 encoder delay could not be measured".into());
    }
    Ok(Mp3Metrics { delay_frames: best.0 })
}

fn word_groups(text: &str, take: &Take, lang: &str, cue: &Cue) -> Result<Option<Vec<WordRange>>, String> {
    let Some(qc) = take.qc.as_ref() else { return Ok(None) };
    if !qc.text_checked || !qc.off.is_empty() || cue.trimmed_words || cue.words.is_empty()
        || qc.timed.len() != cue.words.len() || cue.word_indices.len() != cue.words.len() {
        return Ok(None);
    }
    let positions = super::player_positions(text, take, lang, cue.trimmed_words, &cue.word_indices)?;
    if positions.len() != cue.words.len() {
        return Ok(None);
    }
    let (_, owners) = super::player_terms(text.split_whitespace().enumerate(), lang);
    let mut meaningful = Vec::new();
    for &owner in &owners {
        if meaningful.last() != Some(&owner) {
            meaningful.push(owner);
        }
    }
    if meaningful.is_empty() {
        return Ok(None);
    }
    let mut ranges: Vec<WordRange> = Vec::with_capacity(positions.len());
    let mut covered = Vec::new();
    for (word, positions) in positions.iter().enumerate() {
        if positions.is_empty() || positions.windows(2).any(|pair| pair[1] != pair[0] + 1) {
            return Ok(None);
        }
        let (start_token, end_token) = (positions[0], *positions.last().unwrap());
        if ranges.last().is_some_and(|prev| start_token <= prev.end_token) {
            return Ok(None);
        }
        for &token in positions {
            if covered.last() != Some(&token) {
                covered.push(token);
            }
        }
        let (_, begin_sec, end_sec) = cue.words.get(word).ok_or("EPUB word timing is missing")?;
        let begin = export_sample(*begin_sec);
        let end = export_sample(*end_sec);
        if begin < cue.at || end > cue.end || begin >= end {
            return Ok(None);
        }
        ranges.push(WordRange { start_token, end_token, begin, end });
    }
    if covered != meaningful {
        return Ok(None);
    }
    Ok(Some(ranges))
}

fn token_span<'a>(id: &str, text: &'a str, ranges: &[WordRange]) -> Result<(String, Vec<(String, usize, usize)>), String> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.is_empty() || ranges.is_empty() {
        return Err("empty EPUB word span".into());
    }
    let group_of = |index: usize| ranges.iter().position(|r| index >= r.start_token && index <= r.end_token);
    let mut html = String::new();
    let mut current: Option<usize> = None;
    for (i, token) in tokens.iter().enumerate() {
        let group = group_of(i);
        if group != current {
            if current.is_some() {
                html.push_str("</span>");
            }
            if i > 0 {
                html.push(' ');
            }
            current = group;
            if let Some(group) = current {
                html.push_str(&format!("<span id=\"{id}-w{}\">", group + 1));
            }
        } else if i > 0 {
            html.push(' ');
        }
        html.push_str(&xml_escape(token));
    }
    if current.is_some() {
        html.push_str("</span>");
    }
    Ok((html, (0..ranges.len()).map(|group| (format!("{id}-w{}", group + 1), ranges[group].begin, ranges[group].end)).collect()))
}

fn chapter_body(
    project: &SpeechProject, chapter_index: usize, cues: &[&Cue], blocks: &HashMap<&str, &crate::speech::project::Block>,
) -> Result<(String, Vec<SmilPar>, bool, bool), String> {
    let mut blocks_html = Vec::new();
    let mut pars = Vec::new();
    let mut any_word = false;
    let mut any_phrase = false;
    let mut order = 0usize;
    for (block_index, cue) in cues.iter().enumerate() {
        let block_id = format!("c{:04}-b{:04}", chapter_index + 1, block_index + 1);
        let block = blocks.get(cue.recipe["block"].as_str().unwrap_or_default()).copied()
            .ok_or("EPUB cue has no source block")?;
        let take = block.takes.iter().find(|t| Some(t.n) == block.active)
            .ok_or_else(|| format!("EPUB block {} has no selected take", block.id))?;
        let lang = super::recorded_language(project, block, take);
        let groups = word_groups(&cue.text, take, &lang, cue)?;
        blocks_html.push(if let Some(groups) = &groups {
            any_word = true;
            let (spans, ranges) = token_span(&block_id, &cue.text, groups)?;
            for (text_id, begin, end) in ranges {
                pars.push(SmilPar { text_id, begin, end, order });
                order += 1;
            }
            format!("<p id=\"{block_id}\">{spans}</p>")
        } else {
            any_phrase = true;
            pars.push(SmilPar { text_id: block_id.clone(), begin: cue.at, end: cue.end, order });
            order += 1;
            format!("<p id=\"{block_id}\">{}</p>", xml_escape(&cue.text))
        });
    }
    Ok((blocks_html.join("\n"), pars, any_word, any_phrase))
}

fn zip_entry_names() -> Vec<String> {
    vec!["mimetype".into(), CONTAINER_PATH.into(), OPF_PATH.into(), NAV_PATH.into()]
}

fn build_container() -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">\n\
           <rootfiles><rootfile full-path=\"{OPF_PATH}\" media-type=\"application/oebps-package+xml\"/></rootfiles>\n\
         </container>\n"
    )
}

fn build_nav(title: &str, lang: &str, chapters: &[ChapterDoc]) -> String {
    let entries: String = chapters.iter().map(|chapter| {
        format!(
            "<li><a href=\"{}\">{}</a></li>",
            xml_escape(&chapter.xhtml_name),
            xml_escape(&chapter.title),
        )
    }).collect::<Vec<_>>().join("\n");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"{lang}\" lang=\"{lang}\">\n\
         <head><meta charset=\"utf-8\"/><title>{title}</title></head>\n\
         <body><nav epub:type=\"toc\" id=\"toc\"><h1>{title}</h1><ol>\n{entries}\n</ol></nav></body>\n\
         </html>\n",
        title = xml_escape(title),
        lang = xml_escape(lang),
    )
}

fn build_opf(
    project: &SpeechProject, title: &str, lang: &str, chapters: &[ChapterDoc], total_us: u64,
) -> String {
    let identifier = format!("urn:uuid:{}", uuid::Uuid::new_v4());
    let modified = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let author = project.book.as_ref().map(|b| b.author.trim()).filter(|a| !a.is_empty())
        .map(|a| format!("\n    <dc:creator>{}</dc:creator>", xml_escape(a))).unwrap_or_default();
    let mut manifest = String::new();
    manifest.push_str(&format!(
        "    <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n"
    ));
    for chapter in chapters {
        let n = chapter.index + 1;
        manifest.push_str(&format!(
            "    <item id=\"ch-{n:04}\" href=\"{}\" media-type=\"application/xhtml+xml\" media-overlay=\"smil-{n:04}\"/>\n\
             \x20   <item id=\"smil-{n:04}\" href=\"{}\" media-type=\"application/smil+xml\"/>\n\
             \x20   <item id=\"audio-{n:04}\" href=\"{}\" media-type=\"audio/mpeg\"/>\n",
            xml_escape(&chapter.xhtml_name), xml_escape(&chapter.smil_name), xml_escape(&chapter.audio_name),
        ));
    }
    let spine: String = chapters.iter().map(|chapter| {
        format!("    <itemref idref=\"ch-{:04}\"/>", chapter.index + 1)
    }).collect::<Vec<_>>().join("\n");
    let overlays: String = chapters.iter().map(|chapter| {
        format!(
            "    <meta property=\"media:duration\" refines=\"#smil-{:04}\">{}</meta>",
            chapter.index + 1, clock_us(chapter.duration_us),
        )
    }).collect::<Vec<_>>().join("\n");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"pub-id\" xml:lang=\"{lang}\">\n\
           <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n\
             <dc:identifier id=\"pub-id\">{identifier}</dc:identifier>\n\
             <dc:title>{title}</dc:title>{author}\n\
             <dc:language>{lang}</dc:language>\n\
             <meta property=\"dcterms:modified\">{modified}</meta>\n\
             <meta property=\"media:duration\">{total}</meta>\n{overlays}\n\
           </metadata>\n\
           <manifest>\n{manifest}  </manifest>\n\
           <spine>\n{spine}\n  </spine>\n\
         </package>\n",
        lang = xml_escape(lang), title = xml_escape(title), identifier = identifier, total = clock_us(total_us),
    )
}

fn build_xhtml(title: &str, lang: &str, chapter_index: usize, blocks: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"{lang}\" lang=\"{lang}\">\n\
         <head><meta charset=\"utf-8\"/><title>{title}</title></head>\n\
         <body epub:type=\"bodymatter\"><section epub:type=\"chapter\" id=\"chapter-{chapter_index:04}\">\n\
         <h1 id=\"c{chapter_index:04}-title\">{title}</h1>\n{blocks}\n\
         </section></body>\n\
         </html>\n",
        title = xml_escape(title), lang = xml_escape(lang),
    )
}

fn build_smil(_lang: &str, chapter: &ChapterDoc, pars: &[SmilPar], from24: usize, to24: usize, head24: usize, metrics: &Mp3Metrics) -> Result<String, String> {
    let mut entries: Vec<(usize, &SmilPar, usize, usize)> = Vec::with_capacity(pars.len());
    for par in pars {
        let begin = (par.begin + head24).saturating_sub(from24);
        let end = (par.end + head24).saturating_sub(from24);
        if begin < to24 && end <= begin {
            return Err(format!("EPUB interval for {} is empty", par.text_id));
        }
        let begin = begin.min(to24);
        let end = end.min(to24);
        if begin >= end {
            return Err(format!("EPUB interval for {} lies outside chapter audio", par.text_id));
        }
        let decoded_begin = metrics.delay_frames + begin * (MP3_RATE as usize / SR as usize);
        let decoded_end = metrics.delay_frames + end * (MP3_RATE as usize / SR as usize);
        entries.push((decoded_begin, par, decoded_end, par.order));
    }
    entries.sort_by(|a, b| (a.0, a.3).cmp(&(b.0, b.3)));
    let rows: String = entries.iter().map(|(begin, par, end, _)| {
        format!(
            "    <par id=\"{}\"><text src=\"../text/{}#{}\"/><audio src=\"../{}\" clipBegin=\"{}\" clipEnd=\"{}\"/></par>",
            format!("p{:04}", par.order + 1),
            xml_escape(&chapter.xhtml_name_fragment()),
            xml_escape(&par.text_id),
            xml_escape(&chapter.audio_name),
            clock_us(frames_us(*begin as u64, MP3_RATE)),
            clock_us(frames_us(*end as u64, MP3_RATE)),
        )
    }).collect::<Vec<_>>().join("\n");
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <smil xmlns=\"http://www.w3.org/ns/SMIL\" xmlns:epub=\"http://www.idpf.org/2007/ops\" version=\"3.0\">\n\
         <body><seq>\n{rows}\n</seq></body>\n\
         </smil>\n",
    ))
}

impl ChapterDoc {
    fn xhtml_name_fragment(&self) -> String {
        self.xhtml_name.rsplit('/').next().unwrap_or(&self.xhtml_name).to_string()
    }
}

fn write_epub(path: &Path, container: &str, opf: &str, nav: &str, chapters: &[ChapterDoc]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut zip = zip::ZipWriter::new(BufWriter::new(file));
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("mimetype", stored).map_err(|e| e.to_string())?;
    zip.write_all(MIMETYPE).map_err(|e| e.to_string())?;
    for (name, body) in [(CONTAINER_PATH, container), (OPF_PATH, opf), (NAV_PATH, nav)] {
        crate::jobs::check_cancelled()?;
        zip.start_file(name, deflated).map_err(|e| e.to_string())?;
        zip.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
    }
    for chapter in chapters {
        crate::jobs::check_cancelled()?;
        zip.start_file(format!("OEBPS/{}", chapter.xhtml_name), deflated).map_err(|e| e.to_string())?;
        zip.write_all(chapter.xhtml.as_bytes()).map_err(|e| e.to_string())?;
        zip.start_file(format!("OEBPS/{}", chapter.smil_name), deflated).map_err(|e| e.to_string())?;
        zip.write_all(chapter.smil.as_bytes()).map_err(|e| e.to_string())?;
        crate::jobs::check_cancelled()?;
        let options = stored.large_file(chapter.audio.bytes >= u64::from(u32::MAX));
        zip.start_file(format!("OEBPS/{}", chapter.audio_name), options).map_err(|e| e.to_string())?;
        let mut audio = File::open(&chapter.audio_path).map_err(|e| format!("{}: {e}", chapter.audio_path.display()))?;
        std::io::copy(&mut audio, &mut zip).map_err(|e| format!("{}: {e}", chapter.audio_path.display()))?;
    }
    let mut out = zip.finish().map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    out.get_ref().sync_all().map_err(|e| e.to_string())?;
    Ok(())
}

fn read_zip_text<R: Read + Seek>(archive: &mut zip::ZipArchive<R>, name: &str) -> Result<String, String> {
    let mut file = archive.by_name(name).map_err(|e| format!("missing EPUB entry {name}: {e}"))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|e| format!("{name}: {e}"))
}

fn verify_epub_reader<R: Read + Seek>(mut reader: R, expected: Option<&ExpectedEpub>) -> Result<(), String> {
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut header = [0u8; 58];
    reader.read_exact(&mut header).map_err(|e| format!("EPUB header: {e}"))?;
    if &header[..4] != b"PK\x03\x04"
        || u16::from_le_bytes([header[8], header[9]]) != 0
        || u16::from_le_bytes([header[26], header[27]]) != 8
        || u16::from_le_bytes([header[28], header[29]]) != 0
        || &header[30..38] != b"mimetype"
        || &header[38..58] != MIMETYPE
    {
        return Err("EPUB mimetype must be the first Stored entry without extra fields or BOM".into());
    }
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| format!("EPUB ZIP: {e}"))?;
    let mut names = Vec::new();
    let mut unique = HashSet::new();
    for i in 0..archive.len() {
        let name = archive.by_index(i).map_err(|e| e.to_string())?.name().map_err(|e| e.to_string())?.into_owned();
        if !zip_safe(&name) || !unique.insert(name.clone()) {
            return Err(format!("unsafe or duplicate EPUB entry {name:?}"));
        }
        names.push(name);
    }
    if names.first().map(String::as_str) != Some("mimetype") {
        return Err("EPUB mimetype is not the first ZIP entry".into());
    }
    {
        let mut first = archive.by_index(0).map_err(|e| e.to_string())?;
        let mut body = Vec::new();
        first.read_to_end(&mut body).map_err(|e| e.to_string())?;
        if first.compression() != zip::CompressionMethod::Stored || first.extra_data().is_some() || body != MIMETYPE {
            return Err("EPUB mimetype entry has wrong compression, extra data or bytes".into());
        }
    }
    let container = read_zip_text(&mut archive, CONTAINER_PATH)?;
    let container_doc = roxmltree::Document::parse(&container).map_err(|e| format!("{CONTAINER_PATH}: {e}"))?;
    let root = container_doc.root_element();
    if root.tag_name().name() != "container" {
        return Err(format!("{CONTAINER_PATH}: root is not container"));
    }
    let opf_path = root.descendants().filter(|n| n.is_element() && n.tag_name().name() == "rootfile")
        .find_map(|n| n.attribute("full-path")).ok_or("container.xml has no rootfile")?.to_string();
    if opf_path != OPF_PATH || !names.iter().any(|n| n == &opf_path) {
        return Err(format!("container.xml points to unsupported package {opf_path:?}"));
    }
    let opf = read_zip_text(&mut archive, &opf_path)?;
    let opf_doc = roxmltree::Document::parse(&opf).map_err(|e| format!("{opf_path}: {e}"))?;
    let package = opf_doc.root_element();
    if package.tag_name().name() != "package" || !package.attribute("version").is_some_and(|v| v.starts_with("3.")) {
        return Err("EPUB package is not OPF 3".into());
    }
    let unique_id = package.attribute("unique-identifier").ok_or("OPF has no unique-identifier")?;
    let metadata = package.children().find(|n| n.is_element() && n.tag_name().name() == "metadata").ok_or("OPF has no metadata")?;
    let title = metadata.descendants().find(|n| n.is_element() && n.tag_name().name() == "title").map(text_of).unwrap_or_default();
    let language = metadata.descendants().find(|n| n.is_element() && n.tag_name().name() == "language").map(text_of).unwrap_or_default();
    if title.trim().is_empty() || language.trim().is_empty() {
        return Err("OPF title and language are required".into());
    }
    let identifier = metadata.descendants().find(|n| n.is_element() && n.attribute("id") == Some(unique_id)).map(text_of).unwrap_or_default();
    let modified = metadata.descendants().find(|n| n.is_element() && n.attribute("property") == Some("dcterms:modified")).map(text_of).unwrap_or_default();
    if identifier.trim().is_empty() || modified.trim().is_empty() {
        return Err("OPF identifier and dcterms:modified are required".into());
    }
    let manifest = package.children().find(|n| n.is_element() && n.tag_name().name() == "manifest").ok_or("OPF has no manifest")?;
    let spine = package.children().find(|n| n.is_element() && n.tag_name().name() == "spine").ok_or("OPF has no spine")?;
    let mut items: HashMap<String, (String, String, String)> = HashMap::new();
    for item in manifest.children().filter(|n| n.is_element() && n.tag_name().name() == "item") {
        let id = item.attribute("id").ok_or("OPF manifest item has no id")?;
        let href = item.attribute("href").ok_or("OPF manifest item has no href")?;
        let media_type = item.attribute("media-type").ok_or("OPF manifest item has no media-type")?;
        if !safe_id(id) || items.contains_key(id) {
            return Err(format!("invalid or duplicate OPF manifest id {id:?}"));
        }
        let path = resolve_relative("OEBPS", href)?;
        if !names.iter().any(|n| n == &path) {
            return Err(format!("OPF manifest points to missing {path}"));
        }
        items.insert(id.to_string(), (path, media_type.to_string(), item.attribute("properties").unwrap_or_default().to_string()));
    }
    let nav = items.iter().find(|(_, (_, media, props))| props.split_whitespace().any(|p| p == "nav") && media == "application/xhtml+xml")
        .map(|(id, (path, _, _))| (id.clone(), path.clone())).ok_or("OPF has no navigation document")?;
    if !names.iter().any(|n| n.as_str() == NAV_PATH) || nav.1 != NAV_PATH {
        return Err("EPUB navigation document is not OEBPS/nav.xhtml".into());
    }
    let mut spine_files = Vec::new();
    let mut chapter_items = Vec::new();
    for itemref in spine.children().filter(|n| n.is_element() && n.tag_name().name() == "itemref") {
        let idref = itemref.attribute("idref").ok_or("spine item has no idref")?;
        let (path, media, _) = items.get(idref).ok_or_else(|| format!("spine points to unknown {idref}"))?;
        if media != "application/xhtml+xml" {
            return Err(format!("spine item {idref} is not XHTML"));
        }
        spine_files.push(path.clone());
        chapter_items.push(idref.to_string());
    }
    if spine_files.is_empty() {
        return Err("EPUB spine is empty".into());
    }
    if let Some(expected) = expected {
        if spine_files != expected.spine {
            return Err("EPUB spine order does not match the selected chapters".into());
        }
        let mut actual_entries = names.clone();
        actual_entries.sort();
        let mut wanted_entries = expected.entries.clone();
        wanted_entries.sort();
        if actual_entries != wanted_entries {
            return Err("EPUB ZIP entries differ from the built book".into());
        }
    }
    let mut media_duration = HashMap::new();
    let mut total_meta = None;
    for meta in metadata.children().filter(|n| n.is_element() && n.tag_name().name() == "meta") {
        if meta.attribute("property") != Some("media:duration") {
            continue;
        }
        let value = parse_clock(&text_of(meta))?;
        if let Some(refines) = meta.attribute("refines") {
            media_duration.insert(refines.trim_start_matches('#').to_string(), value);
        } else {
            total_meta = Some(value);
        }
    }
    let total_meta = total_meta.ok_or("OPF has no total media:duration")?;
    let nav_raw = read_zip_text(&mut archive, &nav.1)?;
    let nav_doc = roxmltree::Document::parse(&nav_raw).map_err(|e| format!("{}: {e}", nav.1))?;
    let mut nav_links = Vec::new();
    {
        let root = nav_doc.root_element();
        if root.tag_name().name() != "html" || root.tag_name().namespace() != Some("http://www.w3.org/1999/xhtml") {
            return Err("navigation document is not XHTML".into());
        }
        for link in root.descendants().filter(|n| n.is_element() && n.tag_name().name() == "a") {
            if let Some(href) = link.attribute("href") {
                nav_links.push(resolve_relative("OEBPS", href.split('#').next().unwrap_or(href))?);
            }
        }
    }
    if nav_links != spine_files {
        return Err("navigation links do not match the spine order".into());
    }
    let mut actual_durations = BTreeMap::new();
    let mut actual_audio = BTreeMap::new();
    for idref in &chapter_items {
        let (path, _, _) = items.get(idref).ok_or_else(|| format!("missing chapter item {idref}"))?;
        let overlay_id = manifest.children()
            .find(|n| n.is_element() && n.tag_name().name() == "item" && n.attribute("id") == Some(idref.as_str()))
            .and_then(|n| n.attribute("media-overlay"))
            .ok_or_else(|| format!("chapter {idref} has no media-overlay"))?.to_string();
        let (smil_path, smil_media, _) = items.get(&overlay_id).ok_or_else(|| format!("unknown media-overlay {overlay_id}"))?;
        if smil_media != "application/smil+xml" {
            return Err(format!("media-overlay {overlay_id} is not SMIL"));
        }
        let smil = read_zip_text(&mut archive, smil_path)?;
        let smil_doc = roxmltree::Document::parse(&smil).map_err(|e| format!("{smil_path}: {e}"))?;
        let smil_root = smil_doc.root_element();
        if smil_root.tag_name().name() != "smil" || smil_root.tag_name().namespace() != Some("http://www.w3.org/ns/SMIL") {
            return Err(format!("{smil_path}: root is not SMIL"));
        }
        let mut chapter_ids = HashSet::new();
        {
            let mut chapter = archive.by_name(path).map_err(|e| format!("{path}: {e}"))?;
            let mut raw = String::new();
            chapter.read_to_string(&mut raw).map_err(|e| format!("{path}: {e}"))?;
            let doc = roxmltree::Document::parse(&raw).map_err(|e| format!("{path}: {e}"))?;
            let root = doc.root_element();
            if root.tag_name().name() != "html" || root.tag_name().namespace() != Some("http://www.w3.org/1999/xhtml") {
                return Err(format!("{path}: not XHTML"));
            }
            for node in root.descendants().filter(|n| n.is_element()) {
                let name = node.tag_name().name();
                if matches!(name, "script" | "iframe" | "object" | "embed" | "form") {
                    return Err(format!("{path}: active HTML element {name} is not allowed"));
                }
                if let Some(src) = node.attribute("src").or_else(|| node.attribute("href")) {
                    if src.contains("://") || src.starts_with('/') || src.contains('\\') {
                        return Err(format!("{path}: external resource {src:?} is not allowed"));
                    }
                }
                if let Some(id) = node.attribute("id") {
                    if !safe_id(id) || !chapter_ids.insert(id.to_string()) {
                        return Err(format!("{path}: invalid or duplicate id {id:?}"));
                    }
                }
            }
        }
        let smil_duration = *media_duration.get(&overlay_id)
            .ok_or_else(|| format!("OPF has no media:duration for {overlay_id}"))?;
        let mut referenced_audio = None;
        let mut par_audio_end: f64 = 0.0;
        for par in smil_root.descendants().filter(|n| n.is_element() && n.tag_name().name() == "par") {
            let text = child(par, "text").ok_or_else(|| format!("{smil_path}: par without text"))?;
            let audio = child(par, "audio").ok_or_else(|| format!("{smil_path}: par without audio"))?;
            let text_src = text.attribute("src").ok_or("SMIL text has no src")?;
            let (text_file, fragment) = text_src.split_once('#').ok_or("SMIL text src has no fragment")?;
            let resolved_text = resolve_relative("OEBPS/overlays", text_file)?;
            if resolved_text != path.as_str() || !chapter_ids.contains(fragment) {
                return Err(format!("{smil_path}: text reference {text_src:?} does not resolve"));
            }
            let audio_src = audio.attribute("src").ok_or("SMIL audio has no src")?;
            let resolved_audio = resolve_relative("OEBPS/overlays", audio_src)?;
            if referenced_audio.as_ref().is_some_and(|known| known != &resolved_audio) {
                return Err(format!("{smil_path}: one chapter references different audio files"));
            }
            referenced_audio = Some(resolved_audio.clone());
            let begin = parse_clock(audio.attribute("clipBegin").ok_or("SMIL audio has no clipBegin")?)?;
            let end = parse_clock(audio.attribute("clipEnd").ok_or("SMIL audio has no clipEnd")?)?;
            if begin < 0.0 || end <= begin {
                return Err(format!("{smil_path}: invalid clip {begin}..{end}"));
            }
            let upper = expected.as_ref().and_then(|e| e.audio.get(&resolved_audio))
                .map(|a| frames_us(a.decoded_frames, a.rate) as f64 / 1_000_000.0)
                .unwrap_or(smil_duration);
            if end > upper + 1e-6 {
                return Err(format!("{smil_path}: clip {end} exceeds audio duration {upper}"));
            }
            par_audio_end = par_audio_end.max(end);
        }
        let audio_path = referenced_audio.ok_or_else(|| format!("{smil_path}: no audio clips"))?;
        if !names.iter().any(|n| n == &audio_path) {
            return Err(format!("SMIL references missing audio {audio_path}"));
        }
        if par_audio_end > smil_duration + 1e-6 {
            return Err(format!("{smil_path}: clips exceed media:duration {smil_duration}"));
        }
        actual_durations.insert(smil_path.clone(), smil_duration);
        actual_audio.insert(audio_path, (overlay_id, smil_path.clone()));
    }
    let sum: f64 = media_duration.values().sum();
    if (sum - total_meta).abs() > 2e-6 {
        return Err(format!("OPF total media:duration {total_meta} does not equal overlays {sum}"));
    }
    if let Some(expected) = expected {
        if actual_durations.len() != expected.overlays.len() {
            return Err("EPUB has a different number of media overlays".into());
        }
        for (path, us) in &expected.overlays {
            let got = actual_durations.get(path).ok_or_else(|| format!("missing media overlay {path}"))?;
            if (got * 1_000_000.0).round() as i64 != *us as i64 {
                return Err(format!("{path}: media:duration does not match decoded MP3"));
            }
        }
        if actual_audio.keys().collect::<Vec<_>>() != expected.audio.keys().collect::<Vec<_>>() {
            return Err("EPUB audio manifest does not match the built chapters".into());
        }
        for (path, expected_audio) in &expected.audio {
            let mut entry = archive.by_name(path).map_err(|e| format!("{path}: {e}"))?;
            let mut hasher = blake3::Hasher::new();
            let mut bytes = 0u64;
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let read = entry.read(&mut buffer).map_err(|e| format!("{path}: {e}"))?;
                if read == 0 {
                    break;
                }
                bytes += read as u64;
                hasher.update(&buffer[..read]);
            }
            if bytes != expected_audio.bytes || hasher.finalize().to_hex().as_str() != expected_audio.blake3.as_str() {
                return Err(format!("{path}: audio bytes changed after encoding"));
            }
        }
        if (total_meta * 1_000_000.0).round() as u64 != expected.total_us {
            return Err("OPF total media:duration does not match decoded MP3s".into());
        }
    }
    Ok(())
}

pub(crate) fn verify_agent_epub(file: &mut File) -> Result<(), String> {
    verify_epub_reader(file, None)
}

pub(crate) fn verify_manifest_pair(workspace: &Path, pid: &str, file: &mut File) -> Result<(), String> {
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    (&mut *file).take(4097).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > 4096 {
        return Err("EPUB checksum manifest is too long".into());
    }
    let text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    let body = text.strip_suffix('\n').ok_or("EPUB checksum manifest has no final newline")?;
    let mut lines = body.split('\n');
    let line = lines.next().ok_or("empty EPUB checksum manifest")?;
    let sources = lines.next();
    if lines.next().is_some() || body.contains('\r') {
        return Err("invalid EPUB checksum manifest entries".into());
    }
    let (hash, name) = line.split_once("  ").ok_or("EPUB checksum manifest has no filename")?;
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) || !name.ends_with(".epub")
        || name.contains(':') || name.ends_with(' ') || name.ends_with('.') || !crate::speech::naming::safe_file(name) {
        return Err("EPUB checksum manifest is malformed".into());
    }
    let dir = workspace.join(pid).join("exports");
    if let Some(entry) = sources {
        let (digest, report) = entry.split_once("  ").ok_or("missing EPUB sources filename")?;
        let stem = name.strip_suffix(".epub").ok_or("invalid EPUB filename")?;
        if report != format!("{stem}.sources.json") || !crate::speech::naming::safe_file(report)
            || digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid EPUB sources checksum entry".into());
        }
        let path = dir.join(report);
        if !path.symlink_metadata().map_err(|e| e.to_string())?.is_file()
            || !input_digest(&path)?.eq_ignore_ascii_case(digest) {
            return Err("EPUB checksum manifest does not match its sources".into());
        }
    }
    let target = dir.join(name);
    let mut epub = File::open(&target).map_err(|e| format!("{}: {e}", target.display()))?;
    verify_agent_epub(&mut epub)?;
    let actual = crate::setup::sha256_file(&target, &|| false).map_err(|e| e.to_string())?
        .ok_or("EPUB checksum was interrupted")?;
    if !actual.eq_ignore_ascii_case(hash) {
        return Err("EPUB checksum manifest does not match its book".into());
    }
    Ok(())
}

fn rollback_owned_file(path: &Path, expected_hash: &str) {
    if !path.is_file() {
        return;
    }
    if crate::setup::sha256_file(path, &|| false).ok().flatten().is_some_and(|hash| hash == expected_hash) {
        let _ = std::fs::remove_file(path);
    }
}

fn rollback_owned_manifest(path: &Path, expected: &[u8]) {
    if path.is_file() && std::fs::read(path).ok().as_deref() == Some(expected) {
        let _ = std::fs::remove_file(path);
    }
}

pub(crate) fn export(
    p: &SpeechPaths, pid: &str, opts: &ExportOpts, progress: &dyn Fn(Value),
) -> Result<Value, String> {
    if opts.format != "epub" {
        return Err("internal EPUB export called for another format".into());
    }
    validate_options(opts)?;
    let project = crate::speech::load(&p.workspace, pid)?;
    validate_project_target(&project, opts.chapter.as_deref())?;
    let dir = p.workspace.join(pid);
    let work = tempfile::Builder::new().prefix("epub-export-").tempdir_in(&dir).map_err(|e| e.to_string())?;
    let (SelectedExport { blocks, whole, kept, .. }, skipped) =
        plan_with_sources(p, pid, &project, opts, &ExportRequest::default(), Some(work.path()))?;
    if skipped != 0 {
        return Err("EPUB does not skip unvoiced blocks".into());
    }
    let mut stems = BTreeMap::new();
    let (mut mix, cues) = build_mix(
        p, pid, &project, &blocks, whole, opts, work.path(), progress, &mut stems, decode_export, crate::speech::tracks::mix_in,
    )?;
    if mix.is_empty() || cues.is_empty() {
        return Err(t!("speech-export-empty"));
    }
    progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-loudness"), "pct": 92 }));
    crate::jobs::check_cancelled()?;
    let acx = project.settings.loudness == "acx";
    let raw_len = mix.len();
    if acx {
        crate::speech::acx::master(&mut mix, SR, peak_for("mp3", crate::speech::acx::PEAK_MAX))?;
    } else {
        if let Some((target, peak, _)) = loudness(&project.settings.loudness) {
            crate::audio::loudness::level(&mut mix, SR, target, peak_for("mp3", peak), true)?;
        }
        if project.settings.room_tone {
            crate::speech::acx::room_tone(&mut mix, SR, 0.0, 0.0);
        }
    }
    let head24 = if acx { (crate::speech::acx::HEAD * SR as f64) as usize } else { 0 };
    if acx && mix.len() != raw_len + crate::speech::acx::padding(SR) {
        return Err("EPUB ACX mastering changed the montage length unexpectedly".into());
    }
    let final_len = mix.len();
    let ratio = (MP3_RATE / SR) as usize;
    let final_frames = final_len.checked_mul(ratio).ok_or("EPUB resample length overflow")?;
    let raw48_path = work.path().join("mix48.f32le");
    let mut raw48 = BufWriter::new(File::create(&raw48_path).map_err(|e| format!("{}: {e}", raw48_path.display()))?);
    let mut resampled_frames = 0usize;
    let mut peak = 0.0f32;
    audio_post::resample::mono_pieces(&mix, SR, MP3_RATE, |piece| {
        if let Err(error) = crate::jobs::check_cancelled() {
            return Err(anyhow::anyhow!(error));
        }
        for sample in piece {
            if !sample.is_finite() {
                return Err(anyhow::anyhow!("EPUB montage contains a non-finite audio sample"));
            }
            peak = peak.max(sample.abs());
            raw48.write_all(&sample.to_le_bytes()).map_err(anyhow::Error::from)?;
        }
        resampled_frames = resampled_frames.checked_add(piece.len()).ok_or_else(|| anyhow::anyhow!("EPUB resample length overflow"))?;
        Ok(())
    }).map_err(|e| format!("EPUB MP3 resample: {e}"))?;
    raw48.flush().map_err(|e| format!("{}: {e}", raw48_path.display()))?;
    raw48.get_ref().sync_all().map_err(|e| format!("{}: {e}", raw48_path.display()))?;
    drop(raw48);
    if resampled_frames != final_frames {
        return Err("EPUB MP3 resample changed the montage length".into());
    }
    let global_gain = if peak > 1.0 { 0.999_999 / peak } else { 1.0 };
    drop(mix);
    let mut chronological: Vec<&Cue> = cues.iter().collect();
    chronological.sort_by_key(|cue| cue.at);
    let mut chapter_starts: Vec<(usize, usize)> = Vec::new();
    let mut seen = HashSet::new();
    for (i, cue) in chronological.iter().enumerate() {
        if let Some(previous) = i.checked_sub(1).map(|at| chronological[at]) {
            if previous.chapter != cue.chapter {
                if previous.at == cue.at || seen.contains(&cue.chapter) || (opts.chapter.is_none() && cue.chapter < previous.chapter) {
                    return Err(chapter_split_error(
                        crate::i18n::language().language.as_str(), previous.chapter + 1, cue.chapter + 1, cue.at,
                    ));
                }
            }
        }
        seen.insert(cue.chapter);
        if chapter_starts.last().is_none_or(|&(chapter, _)| chapter != cue.chapter) {
            chapter_starts.push((cue.chapter, cue.at));
        }
    }
    if chapter_starts.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
        return Err("EPUB chapters overlap or start out of book order".into());
    }
    let lang = book_language(&project);
    let title = book_title(&project);
    let blocks_by_id: HashMap<&str, &crate::speech::project::Block> =
        project.blocks().map(|b| (b.id.as_str(), b)).collect();
    let metrics = measure_mp3_codec(work.path())?;
    let mut chapters: Vec<ChapterDoc> = Vec::with_capacity(chapter_starts.len());
    let mut report = Report::default();
    let mut any_word = false;
    let mut any_phrase = false;
    for (position, &(project_index, raw_from)) in chapter_starts.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        let raw_to = chapter_starts.get(position + 1).map_or(raw_len, |(_, at)| *at);
        let from_final = if position == 0 { 0 } else { raw_from + head24 };
        let to_final = if position + 1 == chapter_starts.len() { final_len } else { raw_to + head24 };
        if from_final >= to_final || to_final > final_len {
            return Err(format!("EPUB chapter {} has an empty audio range", project_index + 1));
        }
        let slice_len24 = to_final - from_final;
        let expected_frames = slice_len24.checked_mul(ratio).ok_or("EPUB MP3 frame count overflow")?;
        let mut bytes = vec![0u8; expected_frames.checked_mul(4).ok_or("EPUB MP3 slice size overflow")?];
        let mut resampled = File::open(&raw48_path).map_err(|e| format!("{}: {e}", raw48_path.display()))?;
        resampled.seek(SeekFrom::Start((from_final * ratio * 4) as u64)).map_err(|e| e.to_string())?;
        resampled.read_exact(&mut bytes).map_err(|e| format!("{}: {e}", raw48_path.display()))?;
        let mut slice = Vec::with_capacity(expected_frames);
        for chunk in bytes.chunks_exact(4) {
            slice.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) * global_gain);
        }
        drop(bytes);
        let chapter_no = position + 1;
        // Signal offsets refer to the montage before ACX padding and MP3 resampling.
        report.part(chapter_no, (from_final.saturating_sub(head24), raw_to), &blocks, &cues, &kept)?;
        progress(json!({
            "type": "progress", "stage": "speech_export",
            "msg": t!("speech-export-encoding", n = chapter_no as i64, total = chapter_starts.len() as i64),
            "pct": 94 + (position * 5 / chapter_starts.len()) as i64,
        }));
        let audio_name = format!("audio/chapter-{chapter_no:04}.mp3");
        let audio_path = work.path().join(format!("chapter-{chapter_no:04}.mp3"));
        encode_mp3(&slice, &audio_path, chapter_no)?;
        crate::jobs::check_cancelled()?;
        let (decoded, rate) = decode_export(&audio_path, work.path(), None)?;
        if rate != MP3_RATE {
            return Err(format!("EPUB chapter {chapter_no} decoded at {rate} Hz, expected {MP3_RATE}"));
        }
        if decoded.len() < metrics.delay_frames + expected_frames {
            return Err(format!(
                "EPUB chapter {chapter_no} lost audio in MP3 padding: decoded {}, expected at least {}",
                decoded.len(), metrics.delay_frames + expected_frames
            ));
        }
        let decoded_frames = decoded.len() as u64;
        drop(decoded);
        drop(slice);
        let bytes = std::fs::metadata(&audio_path).map_err(|e| format!("{}: {e}", audio_path.display()))?.len();
        let blake3 = blake3::Hasher::new().update_reader(File::open(&audio_path).map_err(|e| format!("{}: {e}", audio_path.display()))?)
            .map_err(|e| format!("{}: {e}", audio_path.display()))?.finalize().to_hex().to_string();
        let audio = AudioExpectation { bytes, blake3, decoded_frames, rate };
        let duration_us = frames_us(decoded_frames, rate);
        let chapter_cues: Vec<&Cue> = cues.iter().filter(|cue| cue.chapter == project_index).collect();
        if chapter_cues.is_empty() {
            return Err(format!("EPUB chapter {} has no selected blocks", project_index + 1));
        }
        let (body, mut pars, chapter_word, chapter_phrase) = chapter_body(&project, project_index, &chapter_cues, &blocks_by_id)?;
        any_word |= chapter_word;
        any_phrase |= chapter_phrase;
        let chapter_name = chapter_title(&project, project_index);
        let xhtml_name = format!("text/chapter-{chapter_no:04}.xhtml");
        let smil_name = format!("overlays/chapter-{chapter_no:04}.smil");
        let xhtml = build_xhtml(&chapter_name, &lang, chapter_no, &body);
        pars.sort_by_key(|par| (par.begin, par.order));
        let chapter = ChapterDoc {
            index: project_index, title: chapter_name.clone(), xhtml_name, smil_name, audio_name, audio_path,
            audio, xhtml, smil: String::new(), duration_us,
        };
        let smil = build_smil(&lang, &chapter, &pars, from_final, from_final + slice_len24, head24, &metrics)?;
        chapters.push(ChapterDoc { smil, ..chapter });
    }
    let total_us = chapters.iter().map(|c| c.duration_us).sum::<u64>();
    let total_duration = chapters.iter().map(|c| c.audio.decoded_frames as f64 / c.audio.rate as f64).sum::<f64>();
    let container = build_container();
    let opf = build_opf(&project, &title, &lang, &chapters, total_us);
    let nav = build_nav(&title, &lang, &chapters);
    let built = work.path().join("book.epub");
    write_epub(&built, &container, &opf, &nav, &chapters)?;
    crate::jobs::check_cancelled()?;
    let mut entries = zip_entry_names();
    let mut expected_audio = BTreeMap::new();
    let mut expected_overlays = BTreeMap::new();
    let mut expected_spine = Vec::new();
    for chapter in &chapters {
        entries.push(format!("OEBPS/{}", chapter.xhtml_name));
        entries.push(format!("OEBPS/{}", chapter.smil_name));
        entries.push(format!("OEBPS/{}", chapter.audio_name));
        expected_audio.insert(format!("OEBPS/{}", chapter.audio_name), chapter.audio.clone());
        expected_overlays.insert(format!("OEBPS/{}", chapter.smil_name), chapter.duration_us);
        expected_spine.push(format!("OEBPS/{}", chapter.xhtml_name));
    }
    let expected = ExpectedEpub { entries, audio: expected_audio, overlays: expected_overlays, spine: expected_spine, total_us };
    verify_epub_reader(File::open(&built).map_err(|e| format!("{}: {e}", built.display()))?, Some(&expected))?;
    let sha256 = input_digest(&built)?;
    report.write(work.path(), "book.sources.json")?;
    let staged_sources = work.path().join("book.sources.json");
    let sources_hash = input_digest(&staged_sources)?;
    progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-encoding", n = chapters.len() as i64, total = chapters.len() as i64), "pct": 99 }));
    crate::jobs::check_cancelled()?;
    let destination = dir.join("exports");
    let base = if opts.chapter.is_some() {
        let chapter = &chapters[0];
        file_stem(&project.name, Some(&format!("{:02} {}", chapter.index + 1, chapter.title)))
    } else {
        file_stem(&project.name, None)
    };
    let mut moved_epub: Option<PathBuf> = None;
    let mut moved_sources: Option<PathBuf> = None;
    let mut moved_manifest: Option<PathBuf> = None;
    let sync = match (any_word, any_phrase) {
        (true, true) => "mixed",
        (true, false) => "word",
        _ => "phrase",
    };
    let duration = total_duration;
    crate::speech::storage::with_project_lock(&p.workspace, pid, || {
        std::fs::create_dir_all(&destination).map_err(|e| format!("{}: {e}", destination.display()))?;
        let mut reserved = existing_names(&destination)?;
        let stem = reserve_name(&mut reserved, &base, &["epub", "sources.json", "sha256"]);
        let file_name = format!("{stem}.epub");
        let sources_name = format!("{stem}.sources.json");
        let manifest_name = format!("{stem}.sha256");
        let manifest_bytes = format!("{sha256}  {file_name}\n{sources_hash}  {sources_name}\n").into_bytes();
        let staged_manifest = work.path().join("manifest.sha256");
        std::fs::write(&staged_manifest, &manifest_bytes).map_err(|e| format!("{}: {e}", staged_manifest.display()))?;
        let guard = begin_publication(&p.workspace, pid, [&file_name, &sources_name, &manifest_name])?;
        let result = (|| -> Result<(), String> {
            publication_stage("before")?;
            crate::jobs::check_cancelled()?;
            let epub_target = destination.join(&file_name);
            move_exclusive(&built, &epub_target).map_err(|e| format!("{}: {e}", epub_target.display()))?;
            moved_epub = Some(epub_target.clone());
            crate::jobs::check_cancelled()?;
            publication_stage("between")?;
            crate::jobs::check_cancelled()?;
            let sources_target = destination.join(&sources_name);
            move_exclusive(&staged_sources, &sources_target).map_err(|e| format!("{}: {e}", sources_target.display()))?;
            moved_sources = Some(sources_target.clone());
            crate::jobs::check_cancelled()?;
            let manifest_target = destination.join(&manifest_name);
            move_exclusive(&staged_manifest, &manifest_target).map_err(|e| format!("{}: {e}", manifest_target.display()))?;
            moved_manifest = Some(manifest_target);
            crate::jobs::check_cancelled()?;
            verify_epub_reader(File::open(&epub_target).map_err(|e| format!("{}: {e}", epub_target.display()))?, Some(&expected))?;
            let manifest_path = destination.join(&manifest_name);
            if std::fs::read(&manifest_path).map_err(|e| format!("{}: {e}", manifest_path.display()))? != manifest_bytes {
                return Err("EPUB checksum manifest changed before publication".into());
            }
            let published = crate::setup::sha256_file(&epub_target, &|| false).map_err(|e| format!("{}: {e}", epub_target.display()))?
                .ok_or_else(|| format!("{}: hashing stopped", epub_target.display()))?;
            if published != sha256 {
                return Err("EPUB bytes changed before publication".into());
            }
            publication_stage("before_commit")?;
            crate::jobs::check_cancelled()?;
            if input_digest(&sources_target)? != sources_hash {
                return Err("EPUB sources changed before publication".into());
            }
            crate::jobs::check_cancelled()?;
            Ok(())
        })();
        if let Err(error) = result {
            if let Some(path) = moved_manifest.take() {
                rollback_owned_manifest(&path, &manifest_bytes);
            }
            if let Some(path) = moved_sources.take() {
                rollback_owned_file(&path, &sources_hash);
            }
            if let Some(path) = moved_epub.take() {
                rollback_owned_file(&path, &sha256);
            }
            drop(guard);
            return Err(error);
        }
        guard.commit();
        Ok(json!({ "file": file_name, "manifest": manifest_name, "sources_file": sources_name, "duration": duration, "sync": sync }))
    })
}

#[cfg(test)]
pub(crate) fn test_ready_project(root: &Path, name: &str, script: &str) -> (SpeechPaths, String, SpeechProject) {
    let p = SpeechPaths {
        repo_root: root.to_path_buf(),
        workspace: root.join("workspace"),
        voices_dir: root.join("voices"),
        models_root: root.join("models"),
    };
    let pid = sp::new_id();
    let mut project = sp::from_marked_text(name, script, "Narrator");
    project.settings.loudness = "off".into();
    project.settings.tidy_pauses = false;
    project.settings.level_pieces = false;
    project.settings.breaths = false;
    project.settings.room_tone = false;
    project.settings.pause_same_ms = 0;
    project.settings.pause_switch_ms = 0;
    let keys = super::keys(&p, &project);
    let dir = super::takes_dir(&p, &pid);
    std::fs::create_dir_all(&dir).unwrap();
    let samples: Vec<f32> = (0..SR / 2).map(|i| 0.2 * (i as f32 * 0.08).sin()).collect();
    for (index, block) in project.chapters.iter_mut().flat_map(|c| &mut c.blocks).enumerate() {
        let samples = &samples[..if index % 2 == 0 { samples.len() / 2 } else { samples.len() }];
        let file = format!("{}.wav", block.id);
        crate::audio::wavio::write_mono_f32(&dir.join(&file), samples, SR).unwrap();
        let bytes = std::fs::metadata(dir.join(&file)).unwrap().len();
        block.active = Some(1);
        block.review = "approved".into();
        block.approved_take = Some(1);
        block.takes.push(Take {
            n: 1, file, duration: samples.len() as f64 / SR as f64, text: block.text.clone(), key: keys[&block.id].clone(), bytes,
            ..Default::default()
        });
    }
    crate::speech::save(&p.workspace, &pid, &project).unwrap();
    (p, pid, project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::jobs::ExportOpts;
    use std::time::Duration;

    struct Spec {
        text: &'static str,
        samples: Vec<f32>,
        qc: Option<Vec<(&'static str, f64, f64)>>,
        checked: bool,
        cut: Option<[f64; 2]>,
        cut_previous: bool,
        pause_ms: Option<i64>,
    }

    fn tone(seconds: f64, freq: f64) -> Vec<f32> {
        (0..(seconds * SR as f64).round() as usize)
            .map(|i| 0.2 * (std::f64::consts::TAU * freq * i as f64 / SR as f64).sin() as f32)
            .collect()
    }

    fn spec(text: &'static str) -> Spec {
        Spec { text, samples: tone(1.0, 440.0), qc: None, checked: false, cut: None, cut_previous: false, pause_ms: None }
    }

    fn options() -> ExportOpts {
        ExportOpts {
            format: "epub".into(), chapter: None, per_block: false, part_minutes: None, per_chapter: false,
            stems: false, allow_duration: false, allow_unvoiced: false, quality: Default::default(),
        }
    }

    fn book(root: &Path, name: &str, chapters: &[(&str, Vec<Spec>)], loudness: &str) -> (SpeechPaths, String, SpeechProject) {
        let p = SpeechPaths {
            repo_root: root.to_path_buf(), workspace: root.join("workspace"),
            voices_dir: root.join("voices"), models_root: root.join("models"),
        };
        let pid = sp::new_id();
        let mut project = SpeechProject { name: name.into(), ..Default::default() };
        project.settings.loudness = loudness.into();
        project.settings.tidy_pauses = false;
        project.settings.level_pieces = false;
        project.settings.breaths = false;
        project.settings.room_tone = false;
        project.settings.pause_same_ms = 0;
        project.settings.pause_switch_ms = 0;
        project.chapters = chapters.iter().enumerate().map(|(ci, (title, specs))| {
            let blocks = specs.iter().enumerate().map(|(bi, spec)| {
                let mut block = crate::speech::project::Block {
                    id: format!("c{ci}-b{bi}"), speaker: "Narrator".into(), text: spec.text.into(),
                    pause_ms: spec.pause_ms, cut_previous: spec.cut_previous, ..Default::default()
                };
                let file = format!("{}.wav", block.id);
                let dir = crate::speech::jobs::takes_dir(&p, &pid);
                std::fs::create_dir_all(&dir).unwrap();
                crate::audio::wavio::write_mono_f32(&dir.join(&file), &spec.samples, SR).unwrap();
                let bytes = std::fs::metadata(dir.join(&file)).unwrap().len();
                let mut take = Take {
                    n: 1, file, duration: spec.samples.len() as f64 / SR as f64, text: spec.text.into(),
                    bytes, cut: spec.cut, ..Default::default()
                };
                if let Some(timed) = &spec.qc {
                    take.qc = Some(crate::audio::qc::Check {
                        text_checked: spec.checked, passed: spec.checked, timed: timed.iter().map(|(w, a, z)| (w.to_string(), *a, *z)).collect(),
                        ..Default::default()
                    });
                }
                block.active = Some(1);
                block.takes.push(take);
                block
            }).collect();
            crate::speech::project::Chapter { id: format!("chapter-{ci}"), title: (*title).into(), blocks }
        }).collect();
        let keys = crate::speech::jobs::keys(&p, &project);
        for block in project.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
            block.takes[0].key = keys[&block.id].clone();
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        (p, pid, project)
    }

    fn unpack(path: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut archive = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
        let mut out = BTreeMap::new();
        for i in 0..archive.len() {
            let mut file = archive.by_index(i).unwrap();
            let name = file.name().unwrap().into_owned();
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            out.insert(name, bytes);
        }
        out
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn attr<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> &'a str {
        node.attribute(name).unwrap()
    }

    fn extract_audio(entries: &BTreeMap<String, Vec<u8>>, name: &str, work: &Path) -> (Vec<f32>, u32) {
        let path = work.join("extracted.mp3");
        std::fs::write(&path, entries[name].as_slice()).unwrap();
        decode_export(&path, work, None).unwrap()
    }

    fn smil_pairs(raw: &str) -> Vec<(String, f64, f64)> {
        let doc = roxmltree::Document::parse(raw).unwrap();
        doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "par").map(|par| {
            let t = child(par, "text").unwrap();
            let a = child(par, "audio").unwrap();
            (attr(t, "src").to_string(), parse_clock(attr(a, "clipBegin")).unwrap(), parse_clock(attr(a, "clipEnd")).unwrap())
        }).collect()
    }

    #[test]
    fn two_chapters_follow_the_montage_and_acx_shifts_the_head_once() {
        let root = tempfile::tempdir().unwrap();
        let mut first = spec("Привет & <мир");
        first.qc = Some(vec![("Привет", 0.1, 0.4), ("мир", 0.6, 0.9)]);
        first.checked = true;
        first.pause_ms = Some(-200);
        let mut second = spec("Фраза без подтверждённых слов");
        second.pause_ms = Some(-150);
        let mut third = spec("Фраза с обрезкой");
        third.cut = Some([0.2, 0.8]);
        third.cut_previous = true;
        let mut fourth = spec("Вторая глава");
        fourth.qc = Some(vec![("Вторая", 0.1, 0.3), ("глава", 0.5, 0.8)]);
        fourth.checked = true;
        let (p, pid, _project) = book(
            root.path(), "Книга & <тест",
            &[("Одинаковая & <глава", vec![first, second, third]), ("Одинаковая & <глава", vec![fourth])],
            "acx",
        );
        let result = export(&p, &pid, &options(), &|_| {}).unwrap();
        assert_eq!(result["sync"], "mixed");
        let dir = p.workspace.join(&pid).join("exports");
        let file = result["file"].as_str().unwrap();
        let manifest = result["manifest"].as_str().unwrap();
        assert!(file.ends_with(".epub") && !file.chars().any(|c| c == '/' || c == '\\') && !file.contains(".."));
        assert!(manifest.ends_with(".sha256") && !manifest.chars().any(|c| c == '/' || c == '\\'));
        let path = dir.join(file);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], b"PK\x03\x04");
        assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), 0);
        assert_eq!(u16::from_le_bytes([bytes[26], bytes[27]]), 8);
        assert_eq!(u16::from_le_bytes([bytes[28], bytes[29]]), 0);
        assert_eq!(&bytes[30..38], b"mimetype");
        assert_eq!(&bytes[38..58], b"application/epub+zip");
        let hash = crate::setup::sha256_file(&path, &|| false).unwrap().unwrap();
        let sources = result["sources_file"].as_str().unwrap();
        assert_eq!(sources, format!("{}.sources.json", file.strip_suffix(".epub").unwrap()));
        let sources_hash = crate::setup::sha256_file(&dir.join(sources), &|| false).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(manifest)).unwrap(),
            format!("{hash}  {file}\n{sources_hash}  {sources}\n"));
        verify_manifest_pair(&p.workspace, &pid, &mut File::open(dir.join(manifest)).unwrap()).unwrap();
        let report: Value = serde_json::from_slice(&std::fs::read(dir.join(sources)).unwrap()).unwrap();
        assert_eq!(report["sources"][0]["count"], 4);
        assert_eq!(report["outputs"][0]["sources"][0]["count"], 3);
        assert_eq!(report["outputs"][1]["sources"][0]["count"], 1);
        let entries = unpack(&path);
        assert!(!entries.keys().any(|name| name.ends_with(".sources.json")));
        assert_eq!(entries["mimetype"].as_slice(), MIMETYPE);

        let container_raw = text(&entries[CONTAINER_PATH]);
        let container = roxmltree::Document::parse(&container_raw).unwrap();
        let rootfile = container.descendants().find(|n| n.is_element() && n.tag_name().name() == "rootfile").unwrap();
        assert_eq!(attr(rootfile, "full-path"), OPF_PATH);
        let opf_raw = text(&entries[OPF_PATH]);
        let opf = roxmltree::Document::parse(&opf_raw).unwrap();
        let package = opf.root_element();
        assert_eq!(attr(package, "version"), "3.0");
        let metadata = child(package, "metadata").unwrap();
        let title = metadata.descendants().find(|n| n.is_element() && n.tag_name().name() == "title").unwrap();
        assert_eq!(text_of(title), "Книга & <тест");
        let language = metadata.descendants().find(|n| n.is_element() && n.tag_name().name() == "language").unwrap();
        assert!(!text_of(language).is_empty());
        let modified = metadata.descendants().find(|n| n.is_element() && n.attribute("property") == Some("dcterms:modified")).unwrap();
        assert!(text_of(modified).ends_with('Z'));
        let manifest_node = child(package, "manifest").unwrap();
        let items: HashMap<String, (String, String)> = manifest_node.children()
            .filter(|n| n.is_element() && n.tag_name().name() == "item")
            .map(|item| (attr(item, "href").to_string(), (attr(item, "media-type").to_string(), item.attribute("media-overlay").unwrap_or_default().to_string())))
            .collect();
        let spine = child(package, "spine").unwrap();
        let spine_items: Vec<_> = spine.children().filter(|n| n.is_element() && n.tag_name().name() == "itemref")
            .map(|n| attr(n, "idref").to_string()).collect();
        assert_eq!(spine_items.len(), 2);
        let nav_raw = text(&entries[NAV_PATH]);
        let nav = roxmltree::Document::parse(&nav_raw).unwrap();
        let nav_links: Vec<_> = nav.descendants().filter(|n| n.is_element() && n.tag_name().name() == "a")
            .map(|n| (attr(n, "href").to_string(), text_of(n))).collect();
        assert_eq!(nav_links.len(), 2);
        assert_eq!(nav_links[0].1, "Одинаковая & <глава");
        assert_eq!(nav_links[1].1, "Одинаковая & <глава");
        assert_ne!(nav_links[0].0, nav_links[1].0);
        assert_eq!(items[&nav_links[0].0].0, "application/xhtml+xml");
        assert_eq!(items[&nav_links[1].0].0, "application/xhtml+xml");
        assert!(items.values().any(|(media, _)| media == "audio/mpeg"));
        assert!(items.values().all(|(media, _)| media != "audio/mp4"));
        assert_eq!(items[&nav_links[0].0].1, "smil-0001");
        assert_eq!(items[&nav_links[1].0].1, "smil-0002");

        let xhtml_one = text(&entries["OEBPS/text/chapter-0001.xhtml"]);
        assert!(xhtml_one.contains("&amp;") && xhtml_one.contains("&lt;"));
        assert!(!xhtml_one.contains("<script"));
        let chapter_one = roxmltree::Document::parse(&xhtml_one).unwrap();
        let all_one_text: String = chapter_one.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect();
        assert!(all_one_text.contains("Привет & <мир"));
        let one_ids: HashSet<_> = chapter_one.descendants().filter(|n| n.is_element()).filter_map(|n| n.attribute("id")).collect();
        let xhtml_two = text(&entries["OEBPS/text/chapter-0002.xhtml"]);
        let chapter_two = roxmltree::Document::parse(&xhtml_two).unwrap();
        let two_ids: HashSet<_> = chapter_two.descendants().filter(|n| n.is_element()).filter_map(|n| n.attribute("id")).collect();
        assert!(two_ids.contains("chapter-0002"));
        assert!(two_ids.iter().any(|id| id.ends_with("-w1")));

        let work = tempfile::tempdir().unwrap();
        let metrics = measure_mp3_codec(work.path()).unwrap();
        let delay = metrics.delay_frames as f64 / MP3_RATE as f64;
        let smil_one = text(&entries["OEBPS/overlays/chapter-0001.smil"]);
        let smil_two = text(&entries["OEBPS/overlays/chapter-0002.smil"]);
        let pars_one = smil_pairs(&smil_one);
        let pars_two = smil_pairs(&smil_two);
        assert!(pars_one.iter().all(|(src, a, z)| {
            let (_, fragment) = src.split_once('#').unwrap();
            one_ids.contains(fragment) && *a >= 0.0 && z > a && *z <= 10.0
        }));
        assert!(pars_two.iter().all(|(src, a, z)| {
            let (_, fragment) = src.split_once('#').unwrap();
            two_ids.contains(fragment) && *a >= 0.0 && z > a && *z <= 10.0
        }));
        assert!((pars_one[0].1 - (delay + 0.9)).abs() < 2e-6, "{:?}", pars_one[0]);
        assert!((pars_two[0].1 - (delay + 0.1)).abs() < 2e-6, "{:?}", pars_two[0]);

        let (wave_one, rate_one) = extract_audio(&entries, "OEBPS/audio/chapter-0001.mp3", work.path());
        let (wave_two, rate_two) = extract_audio(&entries, "OEBPS/audio/chapter-0002.mp3", work.path());
        assert_eq!((rate_one, rate_two), (MP3_RATE, MP3_RATE));
        let duration_one = wave_one.len() as f64 / rate_one as f64;
        let duration_two = wave_two.len() as f64 / rate_two as f64;
        let total_meta = opf_raw.lines().find(|line| line.contains("property=\"media:duration\"") && !line.contains("refines")).unwrap();
        let total_clock = total_meta.split('>').nth(1).unwrap().split('<').next().unwrap();
        assert!((parse_clock(total_clock).unwrap() - (duration_one + duration_two)).abs() < 1e-5);
        assert!((duration_one - duration_two - 2.05).abs() < 0.08, "{duration_one} {duration_two}");
        assert!((result["duration"].as_f64().unwrap() - (duration_one + duration_two)).abs() < 1e-5);
        assert!(wave_one.len() >= metrics.delay_frames + 2 * ((5.05 * SR as f64).round() as usize));
        assert!(wave_two.len() >= metrics.delay_frames + 2 * (SR as usize * 3));
        assert!(pars_one.iter().all(|(_, _, z)| *z <= duration_one + 1e-6));
        assert!(pars_two.iter().all(|(_, _, z)| *z <= duration_two + 1e-6));
    }

    #[test]
    fn word_phrase_and_mixed_precision_are_reported_from_verified_words() {
        let root = tempfile::tempdir().unwrap();
        let mut word = spec("Слово два");
        word.qc = Some(vec![("Слово", 0.1, 0.4), ("два", 0.5, 0.8)]);
        word.checked = true;
        let phrase = spec("Фраза без слов");
        let mut bad = spec("Неверная привязка");
        bad.qc = Some(vec![("Чужое", 0.1, 0.5)]);
        bad.checked = false;
        let (p, pid, _) = book(root.path(), "Sync", &[("One", vec![word, phrase, bad])], "off");
        let result = export(&p, &pid, &options(), &|_| {}).unwrap();
        assert_eq!(result["sync"], "mixed");
        let entries = unpack(&p.workspace.join(&pid).join("exports").join(result["file"].as_str().unwrap()));
        let xhtml = text(&entries["OEBPS/text/chapter-0001.xhtml"]);
        let smil = text(&entries["OEBPS/overlays/chapter-0001.smil"]);
        let pars = smil_pairs(&smil);
        assert_eq!(pars.len(), 4, "{pars:?}");
        assert!(pars[0].0.ends_with("-w1") && pars[1].0.ends_with("-w2"));
        assert!(pars[2].0.ends_with("-b0002") && pars[3].0.ends_with("-b0003"));
        assert!(xhtml.contains("c0001-b0001-w1") && xhtml.contains("c0001-b0001-w2"));
        assert!(!xhtml.contains("c0001-b0003-w1"));
        assert!(pars[0].2 > pars[0].1 && pars[1].2 > pars[1].1);

        let root = tempfile::tempdir().unwrap();
        let mut word = spec("Слово два");
        word.qc = Some(vec![("Слово", 0.1, 0.4), ("два", 0.5, 0.8)]);
        word.checked = true;
        let (p, pid, _) = book(root.path(), "Words", &[("One", vec![word])], "off");
        assert_eq!(export(&p, &pid, &options(), &|_| {}).unwrap()["sync"], "word");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = book(root.path(), "Phrases", &[("One", vec![spec("Одна фраза")])], "off");
        assert_eq!(export(&p, &pid, &options(), &|_| {}).unwrap()["sync"], "phrase");
    }

    #[test]
    fn missing_outside_a_selected_chapter_is_ignored_and_skipped_blocks_add_no_pause() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, project) = book(root.path(), "Scoped", &[("One", vec![spec("Первая")]), ("Two", vec![spec("Вторая")])], "off");
        let missing = crate::speech::jobs::takes_dir(&p, &pid).join(&project.chapters[0].blocks[0].takes[0].file);
        std::fs::remove_file(&missing).unwrap();
        assert!(export(&p, &pid, &options(), &|_| {}).is_err());
        let mut selected = options();
        selected.chapter = Some(project.chapters[1].id.clone());
        let result = export(&p, &pid, &selected, &|_| {}).unwrap();
        let entries = unpack(&p.workspace.join(&pid).join("exports").join(result["file"].as_str().unwrap()));
        let nav_raw = text(&entries[NAV_PATH]);
        let nav = roxmltree::Document::parse(&nav_raw).unwrap();
        assert_eq!(nav.descendants().filter(|n| n.is_element() && n.tag_name().name() == "a").count(), 1);
        assert!(entries.contains_key("OEBPS/text/chapter-0001.xhtml"));
        selected.chapter = Some("".into());
        assert!(export(&p, &pid, &selected, &|_| {}).is_err());
        selected.chapter = Some("unknown".into());
        assert!(export(&p, &pid, &selected, &|_| {}).is_err());

        let root = tempfile::tempdir().unwrap();
        let mut first = spec("Первая");
        first.pause_ms = Some(300);
        let (p, pid, _) = book(root.path(), "Gap", &[("One", vec![first, spec("Вторая")])], "off");
        let plain = export(&p, &pid, &options(), &|_| {}).unwrap();
        let plain_pars = {
            let entries = unpack(&p.workspace.join(&pid).join("exports").join(plain["file"].as_str().unwrap()));
            smil_pairs(&text(&entries["OEBPS/overlays/chapter-0001.smil"]))
        };
        let root = tempfile::tempdir().unwrap();
        let mut first = spec("Первая");
        first.pause_ms = Some(300);
        let mut hidden = spec("Скрытая");
        hidden.pause_ms = Some(5_000);
        hidden.samples = tone(1.0, 880.0);
        let (p, pid, project) = book(root.path(), "Gap", &[("One", vec![first, hidden, spec("Вторая")])], "off");
        let hidden_id = project.chapters[0].blocks[1].id.clone();
        let mut saved = crate::speech::load(&p.workspace, &pid).unwrap();
        saved.block_mut(&hidden_id).unwrap().hidden = true;
        crate::speech::save(&p.workspace, &pid, &saved).unwrap();
        let skipped = export(&p, &pid, &options(), &|_| {}).unwrap();
        let entries = unpack(&p.workspace.join(&pid).join("exports").join(skipped["file"].as_str().unwrap()));
        let skipped_pars = smil_pairs(&text(&entries["OEBPS/overlays/chapter-0001.smil"]));
        assert_eq!(skipped_pars.len(), 2);
        assert!((skipped_pars[1].1 - plain_pars[1].1).abs() < 1e-6);
        assert!((skipped_pars[1].2 - plain_pars[1].2).abs() < 1e-6);
    }

    #[tokio::test]
    async fn invalid_modes_encoding_failure_and_cancel_leave_the_previous_pair_alone_and_repeat_does_not_replace_it() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = book(root.path(), "Repeat", &[("One", vec![spec("Одна фраза")])], "off");
        let first = export(&p, &pid, &options(), &|_| {}).unwrap();
        let dir = p.workspace.join(&pid).join("exports");
        let old_file = first["file"].as_str().unwrap().to_string();
        let old_manifest = first["manifest"].as_str().unwrap().to_string();
        let old_bytes = std::fs::read(dir.join(&old_file)).unwrap();
        let old_hash = std::fs::read(dir.join(&old_manifest)).unwrap();
        let old_sources = dir.join(first["sources_file"].as_str().unwrap());
        let old_report = std::fs::read(&old_sources).unwrap();
        let before: HashSet<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        let mutations: [fn(&mut ExportOpts); 8] = [
            |o: &mut ExportOpts| o.per_block = true,
            |o: &mut ExportOpts| o.per_chapter = true,
            |o: &mut ExportOpts| o.stems = true,
            |o: &mut ExportOpts| o.allow_unvoiced = true,
            |o: &mut ExportOpts| o.part_minutes = Some(1),
            |o: &mut ExportOpts| o.quality.rate = Some(48_000),
            |o: &mut ExportOpts| o.quality.bits = Some(16),
            |o: &mut ExportOpts| o.quality.kbps = Some(192),
        ];
        for mutate in mutations {
            let mut opts = options();
            mutate(&mut opts);
            assert!(export(&p, &pid, &opts, &|_| {}).is_err());
        }
        let error = with_encode_failure(1, || export(&p, &pid, &options(), &|_| {})).unwrap_err();
        assert!(error.contains("synthetic EPUB encoding failure"), "{error}");
        assert_eq!(std::fs::read(dir.join(&old_file)).unwrap(), old_bytes);
        assert_eq!(std::fs::read(dir.join(&old_manifest)).unwrap(), old_hash);
        let after: HashSet<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        assert_eq!(after, before);
        assert!(!std::fs::read_dir(p.workspace.join(&pid)).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().starts_with("epub-export-")));

        let queue = crate::jobs::JobQueue::new();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let job_paths = p.clone();
        let job_pid = pid.clone();
        let job_opts = options();
        let id = queue.enqueue(
            crate::jobs::JobMeta::new(crate::jobs::JobKind::Export, Some(&pid)),
            Box::new(move |progress| {
                export(&job_paths, &job_pid, &job_opts, &|event| {
                    let pause = event["stage"] == "speech_export" && event["pct"] == 99;
                    progress(event);
                    if pause {
                        let _ = ready_tx.send(());
                        let _ = release_rx.recv_timeout(Duration::from_secs(10));
                    }
                })
            }),
        ).await.unwrap();
        tokio::task::spawn_blocking(move || ready_rx.recv_timeout(Duration::from_secs(10)))
            .await.unwrap().unwrap();
        assert_eq!(queue.cancel(&id).await.unwrap()["status"], "cancelling");
        release_tx.send(()).unwrap();
        let done = queue.wait(&id, 10).await.unwrap();
        assert_eq!(done["status"], "cancelled");
        assert_eq!(std::fs::read(dir.join(&old_file)).unwrap(), old_bytes);
        assert_eq!(std::fs::read(dir.join(&old_manifest)).unwrap(), old_hash);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before.len());
        assert!(!std::fs::read_dir(p.workspace.join(&pid)).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().starts_with("epub-export-")));

        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let job_paths = p.clone();
        let job_pid = pid.clone();
        let hook: PublicationHook = std::sync::Arc::new(move |stage| {
            if stage == "before_commit" {
                ready_tx.send(()).unwrap();
                release_rx.lock().unwrap().recv_timeout(Duration::from_secs(10)).unwrap();
            }
            Ok(())
        });
        let id = queue.enqueue(
            crate::jobs::JobMeta::new(crate::jobs::JobKind::Export, Some(&pid)),
            Box::new(move |progress| with_publication_hook(Some(hook), || {
                export(&job_paths, &job_pid, &options(), &|event| progress(event))
            })),
        ).await.unwrap();
        tokio::task::spawn_blocking(move || ready_rx.recv_timeout(Duration::from_secs(10))).await.unwrap().unwrap();
        for name in ["Repeat (2).epub", "Repeat (2).sources.json", "Repeat (2).sha256"] {
            assert!(dir.join(name).is_file());
            assert!(name_pending(&p.workspace, &pid, name));
        }
        assert_eq!(queue.cancel(&id).await.unwrap()["status"], "cancelling");
        release_tx.send(()).unwrap();
        assert_eq!(queue.wait(&id, 10).await.unwrap()["status"], "cancelled");
        let remaining: HashSet<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(remaining, before);
        assert_eq!(std::fs::read(&old_sources).unwrap(), old_report);
        assert!(!std::fs::read_dir(p.workspace.join(&pid)).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("epub-export-")));

        let repeated = export(&p, &pid, &options(), &|_| {}).unwrap();
        assert_ne!(repeated["sources_file"], first["sources_file"]);
        assert_eq!(std::fs::read(&old_sources).unwrap(), old_report);
        assert_ne!(repeated["file"], old_file);
        assert_ne!(repeated["manifest"], old_manifest);
        assert_eq!(std::fs::read(dir.join(&old_file)).unwrap(), old_bytes);
        assert_eq!(std::fs::read(dir.join(&old_manifest)).unwrap(), old_hash);
        assert!(dir.join(repeated["file"].as_str().unwrap()).is_file());
        assert!(dir.join(repeated["manifest"].as_str().unwrap()).is_file());
    }
}
