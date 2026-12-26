
/// Пауза между главами при сборке одним файлом (граница раздела у tts-audiobook-tool — 2–2,5 с).
const CHAPTER_PAUSE_MS: i64 = 2_000;
/// MP3 at a constant 192 kbps: ACX's rate, and plenty for speech.
const MP3_KBPS: u32 = 192;

/// Запас под сжатие: кодеки с потерями поднимают пики между отсчётами, поэтому для них потолок ниже на 1 дБ (AES TD1004).
const LOSSY_HEADROOM_DB: f64 = 1.0;

/// Потолок пиков перед кодированием в `format`.
pub fn peak_for(format: &str, tp: f64) -> f64 {
    if matches!(format, "wav" | "flac") { tp } else { tp - LOSSY_HEADROOM_DB }
}

/// Пресет громкости: интегральная громкость и потолок пиков; ACX — средний уровень −20 (RMS-цель ACX −23…−18), пики −3.
pub fn loudness(preset: &str) -> Option<(f64, f64, f64)> {
    match preset {
        "video" => Some((-14.0, -1.0, 11.0)),
        "podcast" => Some((-16.0, -1.0, 11.0)),
        "acx" => Some((-20.0, -3.0, 11.0)),
        _ => None,
    }
}

/// Где блок встаёт в склейке: после предыдущего через паузу (паузу после предыдущего блока, иначе по смене спикера или
/// того же; не короче паузы главы; отрицательная — перебивание), а в режиме таймкодов — на время реплики. Один расчёт
/// для экспорта и шкалы окна.
pub(crate) struct Placer<'a> {
    project: &'a SpeechProject,
    chapter_of: std::collections::HashMap<&'a str, usize>,
    sr: u32,
    cursor: i64,
    prev: Option<(&'a str, Option<usize>, Option<i64>)>,
}

impl<'a> Placer<'a> {
    pub fn new(project: &'a SpeechProject, sr: u32) -> Self {
        let chapter_of = project.chapters.iter().enumerate().flat_map(|(ci, c)| c.blocks.iter().map(move |b| (b.id.as_str(), ci))).collect();
        Placer { project, chapter_of, sr, cursor: 0, prev: None }
    }

    /// Начало блока длиной `len` сэмплов; `lead` — на сколько секунд дубль начат раньше реплики при подгонке.
    pub fn place(&mut self, b: &'a Block, lead: f64, len: usize) -> usize {
        let s = &self.project.settings;
        let chapter = self.chapter_of.get(b.id.as_str()).copied();
        if let Some((speaker, prev_chapter, after)) = self.prev {
            let ms = after.unwrap_or(if speaker == b.speaker { s.pause_same_ms } else { s.pause_switch_ms });
            let ms = if prev_chapter != chapter { ms.max(CHAPTER_PAUSE_MS) } else { ms };
            self.cursor = (self.cursor + self.sr as i64 * ms / 1000).max(0);
        }
        let at = match (s.timeline, b.start) {
            (true, Some(start)) => ((start - lead).max(0.0) * self.sr as f64) as usize,
            _ => self.cursor as usize,
        };
        self.cursor = self.cursor.max((at + len) as i64);
        self.prev = Some((b.speaker.as_str(), chapter, b.pause_ms));
        at
    }
}

/// The SHA-256 of every file a build made, in the `sha256sum` format (`<hash>  <name>`), so whoever receives the
/// files checks them with `sha256sum -c`.
fn sha256_manifest(dir: &Path, files: &[String]) -> Result<String, String> {
    let mut out = String::new();
    for name in files {
        let path = dir.join(name);
        let hash = crate::setup::sha256_file(&path, &|| false).map_err(|e| format!("{}: {e}", path.display()))?.ok_or_else(|| format!("{}: hashing stopped", path.display()))?;
        out.push_str(&format!("{hash}  {name}\n"));
    }
    Ok(out)
}

/// The lines of an exported file as a table (RFC 4180, UTF-8 with a BOM so spreadsheets read any script): where each
/// line sounds in the file, its chapter, speaker and text, and the take, engine and voice it was voiced with. `from`
/// is where the file starts in the whole export, for a part.
fn lines_csv(rows: &[(&(f64, f64, String, String), &(f64, Value))], chapters: &[(f64, f64, String)], from: f64) -> Result<Vec<u8>, String> {
    let clock = |s: f64| {
        let ms = (s.max(0.0) * 1000.0).round() as u64;
        format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
    };
    let mut out = csv::Writer::from_writer(b"\xEF\xBB\xBF".to_vec());
    let fail = |e: csv::Error| e.to_string();
    out.write_record(["n", "start", "end", "chapter", "speaker", "text", "take", "engine", "voice", "block"]).map_err(fail)?;
    for (k, ((start, end, speaker, text), (_, made))) in rows.iter().enumerate() {
        let chapter = chapters.iter().rev().find(|c| c.0 <= *start + 1e-6).map(|c| c.2.as_str()).unwrap_or_default();
        let field = |key: &str| made[key].as_str().map(str::to_string).or_else(|| made[key].as_u64().map(|n| n.to_string())).unwrap_or_default();
        out.write_record([(k + 1).to_string(), clock(start - from), clock(end - from), chapter.to_string(), speaker.clone(), text.clone(), field("take"), field("engine"), field("voice"), field("block")]).map_err(fail)?;
    }
    out.into_inner().map_err(|e| e.to_string())
}

/// The gain the loudness step put on each sample of the mix (level and limiter alike), for the speakers' tracks: where
/// the mix was near silence (room tone may have been added there) the last gain carries on.
fn gain_envelope(before: &[f32], after: &[f32]) -> Vec<f32> {
    let mut last = 1.0f32;
    before
        .iter()
        .enumerate()
        .map(|(n, b)| {
            if b.abs() > 1e-4 {
                if let Some(a) = after.get(n) {
                    last = (a / b).clamp(0.0, 100.0);
                }
            }
            last
        })
        .collect()
}

/// Перебивание обрывает предыдущую реплику: её звук после `cut` уходит из склейки за 30 мс; перебивание, что начато
/// раньше самой реплики, её не трогает.
pub(super) fn cut_tail(mix: &mut [f32], prev_at: usize, prev: &[f32], cut: usize) {
    if cut <= prev_at {
        return;
    }
    let fade = (SR as usize * 30 / 1000).max(1);
    for (k, s) in prev.iter().enumerate().skip(cut.saturating_sub(prev_at)) {
        let into = prev_at + k - cut;
        let keep = if into < fade { 1.0 - into as f32 / fade as f32 } else { 0.0 };
        if let Some(m) = mix.get_mut(prev_at + k) {
            *m -= s * (1.0 - keep);
        }
    }
}

/// Шкала проекта для окна: каждый блок, что войдёт в экспорт, с началом и концом в секундах (по дублю или, пока его
/// нет, по оценке длины текста) и перекрытием с тем из прежних, что звучит дольше всех; перебивание, что обрывает
/// предыдущую реплику, укорачивает её.
#[cfg(test)]
fn timeline(project: &SpeechProject) -> Vec<Value> {
    timeline_with(project, project.blocks().filter(|b| !b.hidden && !sp::silent_for(project, b)), None)
}

pub(super) fn output_silence(p: &SpeechPaths, project: &SpeechProject) -> Result<std::collections::HashSet<String>, String> {
    let ids: Vec<_> = project.blocks().map(|b| b.id.clone()).collect();
    silent_ids(p, project, &ids)
}

/// The same, with the takes' audio at hand: a take made before `tidy_pauses` is measured as the pause-preserving export
/// will trim it, instead of estimating the written pauses of the text, so the window and the export agree exactly. A take
/// the measurement needs but cannot read is an error, not a silent estimate: the window shows why its timeline changed.
pub fn timeline_for(p: &SpeechPaths, pid: &str, project: &SpeechProject) -> Result<Vec<Value>, String> {
    let silent = output_silence(p, project)?;
    let audible = || project.blocks().filter(|b| !silent.contains(&b.id));
    let mut measured = BTreeMap::new();
    if project.settings.tidy_pauses {
        for b in audible() {
            let Some(take) = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)) else { continue };
            if take.cut.is_some() || take.tidy_pauses.is_some() || take.tidy.is_none() || !crate::text::markup::has_explicit_pause(&b.text) {
                continue;
            }
            let path = takes_dir(p, pid).join(&take.file);
            measured.insert(b.id.clone(), legacy_take_secs(&path).map_err(|e| format!("{}: {e}", path.display()))?);
        }
    }
    Ok(timeline_with(project, audible(), Some(&measured)))
}

/// The audio a take's length was measured from: its file and the metadata that change when the file is rewritten.
#[derive(Clone, PartialEq, Eq, Hash)]
struct TakeAudio {
    path: PathBuf,
    len: u64,
    modified: Option<std::time::SystemTime>,
}

fn take_audio(path: &Path) -> Result<TakeAudio, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    Ok(TakeAudio { path: path.to_path_buf(), len: meta.len(), modified: meta.modified().ok() })
}

/// The lengths measured for legacy takes during this server's run: the timeline is asked for on every edit, and a take
/// is decoded through FFmpeg to be measured, so an unchanged audio is measured once. A take that cannot be measured is
/// an error, never a length kept here.
fn measured_legacy_takes() -> &'static std::sync::Mutex<std::collections::HashMap<TakeAudio, f64>> {
    static MEASURED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<TakeAudio, f64>>> =
        std::sync::OnceLock::new();
    MEASURED.get_or_init(Default::default)
}

/// The length the pause-preserving export gives the take in `path`, from the measurement kept for its audio if it has
/// one.
fn legacy_take_secs(path: &Path) -> Result<f64, String> {
    let audio = take_audio(path)?;
    if let Some(secs) = measured_legacy_takes().lock().unwrap_or_else(|p| p.into_inner()).get(&audio).copied() {
        return Ok(secs);
    }
    let secs = pause_preserving_take_secs(path)?;
    measured_legacy_takes().lock().unwrap_or_else(|p| p.into_inner()).insert(audio, secs);
    Ok(secs)
}

/// The length the pause-preserving export gives a take. Takes are stored as FLAC, which `read_mono_f32` cannot read,
/// so the take is decoded to a WAV first, as the export does, and measured on the decoded samples.
fn pause_preserving_take_secs(path: &Path) -> Result<f64, String> {
    let dir = tempfile::Builder::new().prefix("timeline-").tempdir().map_err(|e| e.to_string())?;
    let wav = dir.path().join("take.wav");
    crate::audio::media::extract_audio(path, &wav, SR, 1)?;
    let (samples, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    Ok(crate::audio::trim::tidy_keeping_pauses(&samples, sr).samples.len() as f64 / sr as f64)
}

fn timeline_with<'a>(project: &'a SpeechProject, blocks: impl Iterator<Item = &'a Block>, measured: Option<&BTreeMap<String, f64>>) -> Vec<Value> {
    const RATE: u32 = 1000;
    let mut placer = Placer::new(project, RATE);
    let mut furthest: Option<(&str, f64)> = None;
    let mut rows: Vec<Value> = Vec::new();
    for b in blocks {
        let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n));
        let lang = match project.lang_of(b) { "auto" => if crate::engines::stress::is_russian(&b.text, "auto") { "ru" } else { "en" }, own => own };
        let secs = take.map(|t| match t.cut {
            Some([a, z]) => z - a,
            None if project.settings.tidy_pauses => t.tidy_pauses.unwrap_or_else(|| {
                // An old take stored only the plain tidy length, which shortens a pause over 1.2 s to 0.6 s while the
                // export with written pauses keeps it as recorded: put back only what the text asked for beyond that.
                // A repaired take has no tidy of its own and its raw duration already carries the whole pause.
                let Some(tidy) = t.tidy else { return t.duration };
                if let Some(measured) = measured {
                    // export keeps the written pauses only when the text asks for one; otherwise it uses the plain tidy
                    if !crate::text::markup::has_explicit_pause(&b.text) {
                        return tidy;
                    }
                    if let Some(secs) = measured.get(&b.id) {
                        return *secs;
                    }
                }
                // The written pause is in the unfitted timeline: the take was fitted to its cue, and a fitted pause is the
                // written one divided by the speed the whole waveform was played at, both for the 1.2 s threshold and for
                // the amount the tidy removed down to 0.6 s.
                let pace = if t.fit_stretch.is_finite() && t.fit_stretch > 0.0 { t.fit_stretch } else { 1.0 };
                // Only an interior pause is shortened by the tidy; a leading or trailing one is edge silence, which both
                // trimmers cut to the edge margin alike, so it must not be put back.
                let pieces = stx::pieces(&b.text);
                let first = pieces.iter().position(|piece| matches!(piece, Piece::Say(_)));
                let last = pieces.iter().rposition(|piece| matches!(piece, Piece::Say(_)));
                let written: f64 = pieces
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| first.is_some_and(|f| *i > f) && last.is_some_and(|l| *i < l))
                    .filter_map(|(_, piece)| match piece {
                        Piece::Pause(ms) => {
                            let secs = *ms as f64 / 1000.0 / pace;
                            (secs > 1.2).then_some(secs - 0.6)
                        }
                        _ => None,
                    })
                    .sum();
                tidy + written
            }),
            None => t.duration,
        }).unwrap_or_else(|| dub_core::fit::estimate(&crate::speech::text::visible(&b.text), dub_core::fit::table_cps(lang)));
        let start = placer.place(b, take.map(|t| t.fit_lead).unwrap_or(0.0), (secs * RATE as f64) as usize) as f64 / RATE as f64;
        let end = start + secs;
        let overlap = furthest.filter(|(_, prev_end)| *prev_end > start + 1e-3).map(|(id, prev_end)| json!({ "with": id, "secs": round3(prev_end - start) }));
        if let (true, Some(last)) = (b.cut_previous && overlap.is_some(), rows.last_mut()) {
            last["end"] = json!(round3(start));
        }
        let prev = rows.last().and_then(|r| r["block"].as_str().map(str::to_string));
        rows.push(json!({
            "block": b.id, "speaker": b.speaker, "start": round3(start), "end": round3(end), "voiced": take.is_some(), "overlap": overlap, "cut_previous": b.cut_previous,
            "prev": prev, "take": take.map(|t| t.file.clone()), "take_secs": take.map(|t| t.duration), "cut": take.and_then(|t| t.cut), "mix": b.mix,
        }));
        if b.cut_previous || furthest.is_none_or(|(_, e)| end >= e) {
            furthest = Some((b.id.as_str(), end));
        }
    }
    rows
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Что мешает экспорту: блоки без звука, устаревшие, упавшие, со стёртым или изменённым после записи файлом дубля, не
/// влезшие в реплику даже с ускорением (`duration` — единственное, что пользователь может разрешить). Пусто — можно.
pub fn export_check(p: &SpeechPaths, pid: &str, project: &SpeechProject) -> Vec<Value> {
    match export_selection(p, pid, project, None) {
        Ok((_, problems)) => problems,
        Err(error) => vec![json!({ "state": "dictionary_error", "detail": error })],
    }
}

pub(super) fn export_selection<'a>(p: &SpeechPaths, pid: &str, project: &'a SpeechProject, chapter: Option<&str>) -> Result<(Vec<&'a Block>, Vec<Value>), String> {
    let mut blocks: Vec<_> = project.chapters.iter()
        .filter(|c| chapter.is_none_or(|id| c.id == id))
        .flat_map(|c| &c.blocks)
        .collect();
    let ids: Vec<_> = blocks.iter().map(|b| b.id.clone()).collect();
    let silent = silent_ids(p, project, &ids)?;
    blocks.retain(|b| !silent.contains(&b.id));
    let keys = selected_keys(p, project, &blocks.iter().map(|b| b.id.as_str()).collect())?;
    let problems = blocks.iter()
        .filter_map(|b| {
            match sp::status_for(project, b, &keys[&b.id]) {
                "skipped" => None,
                "ready" => {
                    let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n));
                    let size = take.and_then(|t| std::fs::metadata(takes_dir(p, pid).join(&t.file)).ok()).filter(|m| m.is_file()).map(|m| m.len());
                    let state = match (take, size) {
                        (_, None) => "missing",
                        (Some(t), Some(len)) if t.bytes > 0 && t.bytes != len => "modified",
                        (Some(t), _) if t.fit_over => "duration",
                        _ => return None,
                    };
                    Some(json!({ "block": b.id, "state": state }))
                }
                state => Some(json!({ "block": b.id, "state": state })),
            }
        })
        .collect();
    Ok((blocks, problems))
}

/// Share of checked takes that passed for each colour of the project's light: green from the first, amber from the second.
pub const LIGHT_GREEN: f64 = 0.95;
pub const LIGHT_AMBER: f64 = 0.8;

/// How the voiced blocks sound by the check of their takes: how many passed, failed and are not checked by recognition,
/// the light of the project, and the takes that failed, the worst first, with what was expected and what was heard.
pub fn quality(p: &SpeechPaths, project: &SpeechProject) -> Value {
    let selection = output_silence(p, project).and_then(|silent| keys_checked(p, project).map(|keys| (silent, keys)));
    let (silent, keys) = match selection {
        Ok(selection) => selection,
        Err(error) => {
            let total = project.blocks().filter(|b| !b.hidden && !sp::silent_for(project, b)).count();
            return json!({
                "dictionary_error": error, "total": total, "ready": 0, "checked": 0, "passed": 0, "failed": 0,
                "unchecked": [], "light": "none", "green": LIGHT_GREEN, "amber": LIGHT_AMBER, "worst": [],
            });
        }
    };
    let (mut total, mut ready, mut passed) = (0usize, 0usize, 0usize);
    let mut failed: Vec<(usize, f64, Value)> = Vec::new();
    let mut unchecked: Vec<String> = Vec::new();
    for ch in &project.chapters {
        for b in ch.blocks.iter().filter(|b| !silent.contains(&b.id)) {
            let key = &keys[&b.id];
            let state = sp::status_for(project, b, key);
            if state == "skipped" {
                continue;
            }
            total += 1;
            let Some(take) = voiced(b, state, key) else { continue };
            ready += 1;
            // the person's ear outranks the check: a take they approved passes whatever it found
            if sp::active_approved(b) {
                passed += 1;
                continue;
            }
            match &take.qc {
                Some(c) if c.text_checked && c.ok() => passed += 1,
                // a defect the sound check found fails the take whether or not its words were checked
                Some(c) if !c.ok() => {
                    let item = json!({
                        "block": b.id, "chapter": ch.title, "speaker": b.speaker, "take": take.n,
                        "text": if take.text.is_empty() { &b.text } else { &take.text }, "heard": c.heard, "off": c.off, "text_checked": c.text_checked,
                        "wer": c.wer, "passed": c.passed, "issues": c.issues, "notes": c.notes, "similarity": c.similarity, "similar": c.similar,
                    });
                    failed.push((c.issues.len(), c.wer, item));
                }
                _ => unchecked.push(b.id.clone()),
            }
        }
    }
    failed.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(b.0.cmp(&a.0)));
    let checked = passed + failed.len();
    let light = match checked {
        0 => "none",
        _ if passed as f64 / checked as f64 >= LIGHT_GREEN => "green",
        _ if passed as f64 / checked as f64 >= LIGHT_AMBER => "amber",
        _ => "red",
    };
    json!({
        "total": total, "ready": ready, "checked": checked, "passed": passed, "failed": failed.len(),
        "unchecked": unchecked, "light": light, "green": LIGHT_GREEN, "amber": LIGHT_AMBER,
        "worst": failed.into_iter().map(|f| f.2).collect::<Vec<_>>(),
    })
}

/// The take a block sounds with: a ready block's, or that of one the check failed after its retries (the block then
/// stands as failed with the check's reason, its take still there).
fn voiced<'a>(b: &'a sp::Block, state: &str, key: &str) -> Option<&'a sp::Take> {
    let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n))?;
    match state {
        "ready" => Some(take),
        "failed" if take.key == key && take.qc.is_some() => Some(take),
        _ => None,
    }
}

#[cfg(test)]
mod silent_output_tests {
    use super::*;
    use crate::text::pron_dict::{self, Entry};
    use std::fs;

    fn paths(root: &Path) -> SpeechPaths {
        SpeechPaths {
            repo_root: root.into(), workspace: root.join("workspace"),
            voices_dir: root.join("voices"), models_root: root.join("models"),
        }
    }

    fn options() -> ExportOpts {
        ExportOpts {
            format: "wav".into(), chapter: None, per_block: false, part_minutes: None, per_chapter: false,
            stems: false, allow_duration: false, allow_unvoiced: false, quality: Default::default(),
        }
    }

    fn book(p: &SpeechPaths, pid: &str) -> SpeechProject {
        let mut project = sp::from_marked_text("Book", "# One\nHello.\n\n(тихо) [pause 2s]\n\nGood night.\n# Two\nQuiet\n# Three\n(громкий голос)", "N");
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        project.dictionary.push(Entry { id: "silent".into(), find: "Quiet".into(), say: "(whispering)".into(), ..Default::default() });
        let keys = keys_checked(p, &project).unwrap();
        let dir = takes_dir(p, pid);
        fs::create_dir_all(&dir).unwrap();
        for b in project.chapters.iter_mut().flat_map(|ch| &mut ch.blocks) {
            if b.text == "Quiet" {
                continue;
            }
            let file = format!("{}.wav", b.id);
            if b.text.starts_with("(тихо)") {
                b.pause_ms = Some(9000);
                b.cut_previous = true;
            } else {
                fs::write(dir.join(&file), b"audio").unwrap();
            }
            b.active = Some(1);
            b.takes.push(Take {
                n: 1, key: keys[&b.id].clone(), text: b.text.clone(), file, duration: 1.0, tidy: Some(1.0), bytes: 5,
                ..Default::default()
            });
        }
        project
    }

    #[test]
    fn silent_chapters_and_lines_leave_timing_and_export_order_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = book(&p, &pid);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let silent = [project.chapters[0].blocks[1].id.clone(), project.chapters[1].blocks[0].id.clone()];
        assert_eq!(check_ready(&p, &pid, Some(&silent), &|_| panic!("unexpected QC")).unwrap(), json!({"checked":0,"failed":[]}));
        assert!(lint(&p, &project).iter().all(|issue| !silent.iter().any(|id| issue["block"] == *id)));
        let rows = timeline_for(&p, &pid, &project).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1]["start"], 1.3);
        assert_eq!(rows[2]["start"], 4.3);
        let report = quality(&p, &project);
        assert_eq!(report["total"], 3);
        assert_eq!(report["ready"], 3);
        assert_eq!(report["unchecked"].as_array().unwrap().len(), 3);
        assert!(export_check(&p, &pid, &project).is_empty());
        let selected = |project: &SpeechProject, opts: &ExportOpts| {
            let (blocks, skipped) = export_blocks(&p, &pid, project, opts).unwrap();
            assert_eq!(skipped, 0);
            blocks.iter().map(|b| b.text.clone()).collect::<Vec<_>>()
        };
        let opts = ExportOpts { per_chapter: true, ..options() };
        let spoken = selected(&project, &opts);
        assert_eq!(spoken, ["Hello.", "Good night.", "(громкий голос)"]);
        let clips = ExportOpts { per_block: true, chapter: Some(project.chapters[0].id.clone()), ..options() };
        assert_eq!(selected(&project, &clips), spoken[..2]);
        let empty = ExportOpts { chapter: Some(project.chapters[1].id.clone()), ..options() };
        assert_eq!(export(&p, &pid, &empty, &|_| panic!("unexpected encoding")).unwrap_err(), t!("speech-export-empty"));
        project.chapters.remove(1);
        project.chapters[0].blocks.remove(1);
        assert_eq!(timeline_for(&p, &pid, &project).unwrap(), rows);
        assert_eq!(quality(&p, &project), report);
        assert_eq!(selected(&project, &opts), spoken);
    }

    #[test]
    fn empty_output_and_broken_dictionary_stop_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = sp::from_lines("Book", "(тихо)\n（小声）\nHidden", "N");
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        project.chapters[0].blocks[2].hidden = true;
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let dir = p.workspace.join(&pid).join("exports");
        let progress = |_| panic!("unexpected job");
        assert_eq!(quality(&p, &project)["total"], 0);
        assert!(timeline_for(&p, &pid, &project).unwrap().is_empty());
        assert!(lint(&p, &project).is_empty());
        assert_eq!(check_ready(&p, &pid, None, &progress).unwrap()["checked"], 0);
        for per_block in [true, false] {
            let opts = ExportOpts { per_block, allow_unvoiced: true, ..options() };
            assert_eq!(export(&p, &pid, &opts, &progress).unwrap_err(), t!("speech-export-empty"));
        }
        assert!(!dir.exists());
        project.chapters[0].blocks[0].text.clear();
        assert_eq!(lint(&p, &project)[0]["kind"], "empty");
        project.chapters[0].blocks[2].hidden = false;
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Book.wav"), b"previous").unwrap();
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        let path = pron_dict::global_path(&p.repo_root);
        fs::write(&path, "{").unwrap();
        let error = timeline_for(&p, &pid, &project).unwrap_err();
        assert!(error.contains(&path.display().to_string()));
        assert_eq!(quality(&p, &project)["dictionary_error"], error);
        assert_eq!(quality(&p, &project)["total"], 1);
        assert_eq!(export_check(&p, &pid, &project)[0]["detail"], error);
        assert_eq!(check_ready(&p, &pid, None, &progress).unwrap_err(), error);
        let opts = ExportOpts { allow_unvoiced: true, ..options() };
        assert_eq!(export(&p, &pid, &opts, &progress).unwrap_err(), error);
        assert_eq!(fs::read(dir.join("Book.wav")).unwrap(), b"previous");
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn quality_and_export_follow_only_the_selected_approval() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = book(&p, &pid);
        let b = &mut project.chapters[0].blocks[0];
        b.review = "approved".into();
        b.approved_take = Some(1);
        b.approved_take_inferred = true;
        b.takes.push(Take { n: 2, file: "second.wav".into(), ..b.takes[0].clone() });
        b.active = Some(2);
        assert_eq!(quality(&p, &project)["passed"], 0);
        assert_eq!(export_check(&p, &pid, &project)[0]["state"], "missing");
        project.chapters[0].blocks[0].text = "Changed.".into();
        assert_eq!(export_check(&p, &pid, &project)[0]["state"], "stale");
        project.chapters[0].blocks[0].active = Some(1);
        assert_eq!(quality(&p, &project)["passed"], 1);
        assert!(export_check(&p, &pid, &project).is_empty());
    }

    #[test]
    fn approval_keeps_audio_but_does_not_hide_file_problems() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = book(&p, &pid);
        let b = &mut project.chapters[0].blocks[0];
        b.text = "(тихо)".into();
        b.review = "approved".into();
        b.takes[0].source = "own".into();
        let file = takes_dir(&p, &pid).join(&b.takes[0].file);
        assert_eq!(quality(&p, &project)["passed"], 1);
        assert_eq!(export_blocks(&p, &pid, &project, &options()).unwrap().0.len(), 3);
        fs::write(&file, b"modified").unwrap();
        assert_eq!(export_check(&p, &pid, &project)[0]["state"], "modified");
        fs::remove_file(file).unwrap();
        assert_eq!(export_check(&p, &pid, &project)[0]["state"], "missing");
        project.chapters[0].blocks[2].text = "Changed.".into();
        assert_eq!(export_check(&p, &pid, &project)[1]["state"], "stale");
        assert!(export_blocks(&p, &pid, &project, &options()).is_err());
        let partial = ExportOpts { allow_unvoiced: true, ..options() };
        let (blocks, skipped) = export_blocks(&p, &pid, &project, &partial).unwrap();
        assert_eq!((blocks.len(), skipped), (1, 2));
        project.chapters[0].blocks[0].hidden = true;
        assert_eq!(export_blocks(&p, &pid, &project, &partial).unwrap().1, 1);
    }
}
