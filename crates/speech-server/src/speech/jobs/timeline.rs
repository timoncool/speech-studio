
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
fn cut_tail(mix: &mut [f32], prev_at: usize, prev: &[f32], cut: usize) {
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
    timeline_with(project, None)
}

/// The same, with the takes' audio at hand: a take made before `tidy_pauses` is measured as the pause-preserving export
/// will trim it, instead of estimating the written pauses of the text, so the window and the export agree exactly. A take
/// the measurement needs but cannot read is an error, not a silent estimate: the window shows why its timeline changed.
pub fn timeline_for(p: &SpeechPaths, pid: &str, project: &SpeechProject) -> Result<Vec<Value>, String> {
    let mut measured = BTreeMap::new();
    if project.settings.tidy_pauses {
        for b in project.blocks().filter(|b| !b.hidden && !sp::says_nothing(&b.text)) {
            let Some(take) = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)) else { continue };
            if take.cut.is_some() || take.tidy_pauses.is_some() || take.tidy.is_none() || !crate::text::markup::has_explicit_pause(&b.text) {
                continue;
            }
            let path = takes_dir(p, pid).join(&take.file);
            measured.insert(b.id.clone(), legacy_take_secs(&path).map_err(|e| format!("{}: {e}", path.display()))?);
        }
    }
    Ok(timeline_with(project, Some(&measured)))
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

fn timeline_with(project: &SpeechProject, measured: Option<&BTreeMap<String, f64>>) -> Vec<Value> {
    const RATE: u32 = 1000;
    let mut placer = Placer::new(project, RATE);
    let mut furthest: Option<(&str, f64)> = None;
    let mut rows: Vec<Value> = Vec::new();
    for b in project.blocks().filter(|b| !b.hidden && !sp::says_nothing(&b.text)) {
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
    let keys = keys(p, project);
    project
        .blocks()
        .filter_map(|b| {
            let key = keys.get(&b.id).cloned().unwrap_or_default();
            match sp::status(b, &key) {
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
        .collect()
}

/// Share of checked takes that passed for each colour of the project's light: green from the first, amber from the second.
pub const LIGHT_GREEN: f64 = 0.95;
pub const LIGHT_AMBER: f64 = 0.8;

/// How the voiced blocks sound by the check of their takes: how many passed, failed and are not checked by recognition,
/// the light of the project, and the takes that failed, the worst first, with what was expected and what was heard.
pub fn quality(p: &SpeechPaths, project: &SpeechProject) -> Value {
    let keys = keys(p, project);
    let (mut total, mut ready, mut passed) = (0usize, 0usize, 0usize);
    let mut failed: Vec<(usize, f64, Value)> = Vec::new();
    let mut unchecked: Vec<String> = Vec::new();
    for ch in &project.chapters {
        for b in &ch.blocks {
            let key = keys.get(&b.id).cloned().unwrap_or_default();
            let state = sp::status(b, &key);
            if state == "skipped" {
                continue;
            }
            total += 1;
            let Some(take) = voiced(b, state, &key) else { continue };
            ready += 1;
            // the person's ear outranks the check: a take they approved passes whatever it found
            if b.review == "approved" {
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
