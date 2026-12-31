
pub(super) use pace_forecast::{Cue as ForecastCue, forecast_draft, table_seconds};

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

fn sample_at(seconds: f64, rate: u32) -> usize {
    (seconds * rate as f64).round() as usize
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
            (true, Some(start)) => sample_at(start, self.sr).saturating_sub(sample_at(lead, self.sr)),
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
        // Simultaneous cues in a joined timeline may have different source chapters.
        let chapter = made["chapter_title"].as_str().or_else(|| {
            chapters.iter().rev().find(|c| c.0 <= *start + 1e-6).map(|c| c.2.as_str())
        }).unwrap_or_default();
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

const INTERRUPTION_FADE: usize = SR as usize * 30 / 1000;

/// Перебивание обрывает предыдущую реплику: её звук после `cut` уходит из склейки за 30 мс; перебивание, что начато
/// раньше самой реплики, её не трогает.
pub(super) fn cut_tail(mix: &mut [f32], prev_at: usize, prev: &[f32], cut: usize) {
    if cut <= prev_at {
        return;
    }
    let fade = INTERRUPTION_FADE;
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
    let blocks = project.blocks().filter(|b| !b.hidden && !sp::silent_for(project, b)).collect();
    let root = tempfile::tempdir().unwrap();
    let paths = SpeechPaths {
        repo_root: root.path().into(), workspace: root.path().join("workspace"),
        voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
    };
    let mut batch = KeyBatch::new(&paths, project).unwrap();
    timeline_with(project, blocks, None, &pace_forecast::Rates::default(), &mut batch)
}

/// Compute the editor badges with the same full dictionary, measured takes, speaker
/// evidence and cue limits as the timeline, before removing the dictionary from the wire.
pub(super) fn editor_keys_and_fits(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, silent: Option<&std::collections::HashSet<String>>,
) -> (BTreeMap<String, String>, BTreeMap<String, &'static str>) {
    let mut fits = BTreeMap::new();
    if !project.settings.timeline || silent.is_none() {
        return (keys_cached(p, project), fits);
    }
    let Ok(mut batch) = KeyBatch::new(p, project) else { return (invalid_keys(project), fits) };
    let keys: BTreeMap<_, _> = with_cached_preparation(&mut batch, &KEY_CACHE, false, |batch, known, stored, _| {
        project.blocks().map(|b| (b.id.clone(), batch.key(b, Some((known, stored))))).collect()
    });
    let blocks = project.blocks().filter(|b| !silent.is_some_and(|s| s.contains(&b.id))).collect::<Vec<_>>();
    let rates = match pace_forecast::Rates::collect(&mut batch, pid, &blocks, Some(&keys)) {
        Ok(rates) => rates,
        Err(error) => {
            tracing::warn!("Cannot read voice timing samples: {error}");
            return (keys, fits);
        }
    };
    let cues = pace_forecast::cues(project);
    for b in blocks {
        let Some(cue) = cues.get(b.id.as_str()) else { continue };
        let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n));
        let (seconds, lead) = match take {
            Some(t) => {
                // Older takes may need a measurement from the original recording.
                let Some(duration) = stored_seconds(project, b, t).or_else(|| {
                    legacy_take_secs(&takes_dir(p, pid).join(&t.file)).ok()
                }) else { continue };
                (duration, t.fit_lead)
            }
            None => {
                let (seconds, lead, _) = rates.forecast(&mut batch, b, Some(cue));
                (seconds, lead)
            }
        };
        fits.insert(b.id.clone(), sp::fit_label(cue.verdict(seconds, Some(lead))));
    }
    (keys, fits)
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
            if !tidy_export(project, b, take) || take.cut.is_some() || take.tidy_pauses.is_some() || take.tidy.is_none() || !crate::text::markup::has_explicit_pause(&b.text) {
                continue;
            }
            let path = takes_dir(p, pid).join(&take.file);
            measured.insert(b.id.clone(), legacy_take_secs(&path).map_err(|e| format!("{}: {e}", path.display()))?);
        }
    }
    let blocks: Vec<_> = audible().collect();
    let mut batch = KeyBatch::new(p, project)?;
    let rates = pace_forecast::Rates::collect(&mut batch, pid, &blocks, None)?;
    let rows = timeline_with(project, blocks, Some(&measured), &rates, &mut batch);
    for (engine, provider) in &batch.providers {
        if let Err(error) = provider {
            eprintln!("speech: {engine} voice forecast unavailable: {error}");
        }
    }
    Ok(rows)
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

pub(super) fn stored_seconds(project: &SpeechProject, b: &Block, t: &Take) -> Option<f64> {
    if let Some([a, z]) = t.cut {
        return Some(export_sample(z).saturating_sub(export_sample(a)) as f64 / SR as f64);
    }
    if !tidy_export(project, b, t) { return Some(t.duration); }
    if t.tidy_pauses.is_some() || t.tidy.is_none() { return Some(t.tidy_pauses.unwrap_or(t.duration)); }
    if crate::text::markup::has_explicit_pause(&b.text) { return None; }
    t.tidy
}

fn timeline_with<'a>(
    project: &'a SpeechProject, blocks: Vec<&'a Block>, measured: Option<&BTreeMap<String, f64>>,
    rates: &pace_forecast::Rates, batch: &mut KeyBatch<'_>,
) -> Vec<Value> {
    // Two distinct export frames can have the same millisecond label.
    let display = |frame: usize| (frame as f64 * 1000.0 / SR as f64).round() / 1000.0;
    let mut placer = Placer::new(project, SR);
    let cues = pace_forecast::cues(project);
    let mut furthest: Option<(&str, usize)> = None;
    let mut before_previous = None;
    let mut previous_interval = None;
    let mut rows: Vec<Value> = Vec::new();
    for b in blocks {
        let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n));
        let measured_take = take.map(|t| (t.fit_lead, stored_seconds(project, b, t)
            .unwrap_or_else(|| {
                // An old take stored only the plain tidy length, which shortens a pause over 1.2 s to 0.6 s while the
                // export with written pauses keeps it as recorded: put back only what the text asked for beyond that.
                let tidy = t.tidy.expect("legacy tidy duration");
                if let Some(secs) = measured.and_then(|map| map.get(&b.id)) { return *secs; }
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
            })));
        let (secs, lead, forecast) = match measured_take {
            Some((lead, seconds)) => (seconds, lead, None),
            None => {
                let (seconds, lead, estimate) = rates.forecast(batch, b, cues.get(b.id.as_str()));
                (seconds, lead, Some(estimate))
            }
        };
        let length = export_sample(secs);
        let start = placer.place(b, lead, length);
        let end = start + length;
        let overlap = furthest.filter(|(_, prev_end)| *prev_end > start + SR as usize / 1000)
            .map(|(id, prev_end)| json!({ "with": id, "secs": display(prev_end - start) }));
        // cut_tail leaves simultaneous and earlier interruptions untouched.
        let cuts = b.cut_previous && previous_interval.is_some_and(|(a, z)| a < start && start < z);
        if let (true, Some(last)) = (cuts, rows.last_mut()) {
            last["end"] = json!(display(start));
            furthest = before_previous;
        }
        previous_interval = Some((start, end));
        before_previous = furthest;
        let prev = rows.last().and_then(|r| r["block"].as_str().map(str::to_string));
        let mut row = json!({
            "block": b.id, "speaker": b.speaker, "start": display(start), "end": display(end), "voiced": take.is_some(), "overlap": overlap, "cut_previous": b.cut_previous,
            "prev": prev, "take": take.map(|t| t.file.clone()), "take_secs": take.map(|t| t.duration), "cut": take.and_then(|t| t.cut), "mix": b.mix,
        });
        if let Some(estimate) = forecast {
            row["forecast"] = estimate;
        }
        rows.push(row);
        if furthest.is_none_or(|(_, e)| end >= e) {
            furthest = Some((b.id.as_str(), end));
        }
    }
    rows
}

/// Что мешает экспорту: блоки без звука, устаревшие, упавшие, со стёртым или изменённым после записи файлом дубля, не
/// влезшие в реплику даже с ускорением (`duration` — единственное, что пользователь может разрешить). Пусто — можно.
pub fn export_check(p: &SpeechPaths, pid: &str, project: &SpeechProject) -> Vec<Value> {
    match export_selection(p, pid, project, None) {
        Ok((_, problems)) => problems,
        Err(error) => vec![json!({ "state": "dictionary_error", "detail": error })],
    }
}

/// The blocks of an export: the whole project, one chapter, explicit IDs, or an inclusive book-order range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportScope {
    Project,
    Blocks(Vec<String>),
    Range { first: String, last: String },
}

impl ExportScope {
    pub fn parse_json(text: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(text).map_err(|e| format!("scope: {e}"))?;
        Self::parse(&value)
    }

    pub fn parse(value: &Value) -> Result<Self, String> {
        let object = value.as_object().ok_or_else(|| "scope must be a JSON object".to_string())?;
        let kind = object.get("kind").and_then(Value::as_str).ok_or_else(|| "scope.kind must be a string".to_string())?;
        let only = |allowed: &[&str]| object.keys().all(|key| allowed.contains(&key.as_str()));
        match kind {
            "project" if only(&["kind"]) => Ok(Self::Project),
            "project" => Err("scope project has unexpected fields".into()),
            "blocks" if only(&["kind", "ids"]) => {
                let ids = object.get("ids").and_then(Value::as_array).ok_or_else(|| "scope.ids must be an array".to_string())?;
                if ids.is_empty() {
                    return Err("scope.ids must not be empty".into());
                }
                let mut out = Vec::with_capacity(ids.len());
                let mut seen = std::collections::HashSet::with_capacity(ids.len());
                for id in ids {
                    let id = id.as_str().filter(|id| !id.is_empty()).ok_or_else(|| "scope.ids must contain block ID strings".to_string())?;
                    if !seen.insert(id) {
                        return Err(format!("scope.ids repeats block ID {id}"));
                    }
                    out.push(id.to_string());
                }
                Ok(Self::Blocks(out))
            }
            "blocks" => Err("scope blocks has invalid or unexpected fields".into()),
            "range" if only(&["kind", "first", "last"]) => {
                let first = object.get("first").and_then(Value::as_str).filter(|id| !id.is_empty())
                    .ok_or_else(|| "scope.first must be a block ID string".to_string())?;
                let last = object.get("last").and_then(Value::as_str).filter(|id| !id.is_empty())
                    .ok_or_else(|| "scope.last must be a block ID string".to_string())?;
                Ok(Self::Range { first: first.to_string(), last: last.to_string() })
            }
            "range" => Err("scope range has invalid or unexpected fields".into()),
            other => Err(format!("unknown export scope kind: {other}")),
        }
    }

    pub fn is_whole(&self) -> bool {
        matches!(self, Self::Project)
    }
}

pub(super) fn export_selection<'a>(p: &SpeechPaths, pid: &str, project: &'a SpeechProject, chapter: Option<&str>) -> Result<(Vec<&'a Block>, Vec<Value>), String> {
    select_export(p, pid, project, chapter, None, None)
        .map(|selected| (selected.blocks, selected.problems))
        .map_err(ExportSelectionError::detail)
}

#[derive(Debug)]
enum ExportSelectionError {
    Dictionary(String),
    Other(String),
}

impl From<String> for ExportSelectionError {
    fn from(detail: String) -> Self {
        Self::Other(detail)
    }
}

impl ExportSelectionError {
    fn detail(self) -> String {
        match self {
            Self::Dictionary(detail) | Self::Other(detail) => detail,
        }
    }
}

#[derive(Debug)]
struct SelectedExport<'a> {
    blocks: Vec<&'a Block>,
    kept: std::collections::HashSet<&'a str>,
    problems: Vec<Value>,
    whole: bool,
}

pub(super) fn export_check_problems(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, chapter: Option<&str>,
) -> Result<Vec<Value>, String> {
    export_check_problems_scoped(p, pid, project, chapter, None)
}

pub(super) fn export_check_problems_scoped(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, chapter: Option<&str>, scope: Option<&ExportScope>,
) -> Result<Vec<Value>, String> {
    export_check_sources(p, pid, project, chapter, scope).map(|(problems, _)| problems)
}

pub(super) fn export_check_sources(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, chapter: Option<&str>, scope: Option<&ExportScope>,
) -> Result<(Vec<Value>, Vec<Value>), String> {
    // Only the whole-book check accepts a problem without a block identity.
    let whole = chapter.is_none() && scope.is_none_or(|scope| scope.is_whole());
    match select_export(p, pid, project, chapter, scope, None) {
        Ok(selected) if selected.blocks.is_empty() => Err(t!("speech-export-empty").into()),
        Ok(selected) => {
            let sources = export_sources::preview(&selected)?;
            Ok((selected.problems, sources))
        }
        Err(ExportSelectionError::Dictionary(detail)) if whole => {
            Ok((vec![json!({ "state": "dictionary_error", "detail": detail })], Vec::new()))
        }
        Err(error) => Err(error.detail()),
    }
}

fn selection_blocks<'a>(
    project: &'a SpeechProject, chapter: Option<&str>, scope: Option<&ExportScope>,
) -> Result<(Vec<&'a Block>, bool), String> {
    if chapter.is_some() && scope.is_some() {
        return Err("chapter and scope cannot be combined".into());
    }
    let mut all = Vec::new();
    let mut chapter_of = Vec::new();
    let mut positions = std::collections::HashMap::new();
    for (ci, chapter) in project.chapters.iter().enumerate() {
        for block in &chapter.blocks {
            let position = all.len();
            if positions.insert(block.id.as_str(), position).is_some() {
                return Err(format!("project repeats block ID {}", block.id));
            }
            all.push(block);
            chapter_of.push(ci);
        }
    }
    let (indices, whole): (Vec<usize>, bool) = if let Some(id) = chapter {
        if id.trim().is_empty() {
            return Err(t!("speech-export-empty").into());
        }
        let matches: Vec<usize> = project.chapters.iter().enumerate()
            .filter(|(_, chapter)| chapter.id == id)
            .map(|(index, _)| index)
            .collect();
        if matches.len() != 1 {
            return Err(t!("speech-export-empty").into());
        }
        let ci = matches[0];
        ((0..all.len()).filter(|&index| chapter_of[index] == ci).collect(), false)
    } else {
        match scope {
            None | Some(ExportScope::Project) => ((0..all.len()).collect(), true),
            Some(ExportScope::Blocks(ids)) => {
                if ids.is_empty() {
                    return Err("export scope selects no blocks".into());
                }
                let mut seen = std::collections::HashSet::with_capacity(ids.len());
                let mut indices = Vec::with_capacity(ids.len());
                for id in ids {
                    if !seen.insert(id.as_str()) {
                        return Err(format!("export scope repeats block ID {id}"));
                    }
                    let position = positions.get(id.as_str()).copied().ok_or_else(|| format!("export scope names no block: {id}"))?;
                    indices.push(position);
                }
                indices.sort_unstable();
                (indices, false)
            }
            Some(ExportScope::Range { first, last }) => {
                let first = positions.get(first.as_str()).copied().ok_or_else(|| format!("export range starts at no block: {first}"))?;
                let last = positions.get(last.as_str()).copied().ok_or_else(|| format!("export range ends at no block: {last}"))?;
                if first > last {
                    return Err("export range ends before it starts".into());
                }
                ((first..=last).collect(), false)
            }
        }
    };
    Ok((indices.into_iter().map(|index| all[index]).collect(), whole))
}

pub(super) fn validate_export_selection(
    project: &SpeechProject, chapter: Option<&str>, scope: Option<&ExportScope>,
) -> Result<(), String> {
    selection_blocks(project, chapter, scope).map(|_| ())
}

fn select_export<'a>(
    p: &SpeechPaths, pid: &str, project: &'a SpeechProject, chapter: Option<&str>,
    scope: Option<&ExportScope>, snapshot: Option<&Path>,
) -> Result<SelectedExport<'a>, ExportSelectionError> {
    let (mut blocks, whole) = selection_blocks(project, chapter, scope).map_err(ExportSelectionError::Other)?;
    let ids: Vec<_> = blocks.iter().map(|b| b.id.clone()).collect();
    let silent = silent_ids(p, project, &ids).map_err(ExportSelectionError::Dictionary)?;
    blocks.retain(|b| !silent.contains(&b.id));
    if !whole && blocks.is_empty() {
        return Err(ExportSelectionError::Other(t!("speech-export-empty").into()));
    }
    let selected: std::collections::HashSet<&str> = blocks.iter().map(|b| b.id.as_str()).collect();
    let keys = selected_keys(p, project, &selected).map_err(ExportSelectionError::Dictionary)?;
    let mut kept = std::collections::HashSet::new();
    let mut problems = Vec::new();
    let mut sources = alignment::SourceRead::default();
    for b in &blocks {
        let state = match sp::status_for(project, b, &keys[&b.id]) {
            "skipped" => continue,
            "ready" if sources.stale(p, pid, project, b, &keys[&b.id]) => "stale",
            "ready" => {
                let take = selected_take(b)?;
                if sp::active_approved(b) && take.key != keys[&b.id] {
                    kept.insert(b.id.as_str());
                }
                let src = takes_dir(p, pid).join(&take.file);
                if snapshot.is_some() {
                    crate::jobs::check_cancelled()?;
                }
                // Metadata alone does not establish read access. Check the opened
                // take in both paths, without opening special files such as FIFOs.
                let opened = src.metadata().and_then(|metadata| {
                    if !metadata.is_file() {
                        return Err(std::io::ErrorKind::InvalidInput.into());
                    }
                    std::fs::File::open(&src)
                });
                let size = match opened {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(e) => Err(e),
                    Ok(mut input) => {
                        if let Some(dir) = snapshot {
                            // Validate the private copy, not a path the editor can replace between check and decode.
                            let dest = snapshot_path(dir, b, take);
                            let mut output = std::fs::File::create_new(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
                            std::io::copy(&mut input, &mut output).map(Some)
                        } else {
                            std::io::Read::read(&mut input, &mut [0; 1])
                                .and_then(|_| input.metadata()).map(|m| Some(m.len()))
                        }
                    }
                };
                match size {
                    Err(e) => return Err(format!("{}: {e}", src.display()).into()),
                    Ok(None) => "missing",
                    Ok(Some(len)) if take.bytes > 0 && take.bytes != len => "modified",
                    Ok(Some(_)) if take.fit_over => "duration",
                    _ => continue,
                }
            }
            state => state,
        };
        problems.push(json!({ "block": b.id, "state": state }));
    }
    Ok(SelectedExport { blocks, problems, whole, kept })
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
                "reference_hints": [], "reference_errors": [],
            });
        }
    };
    let (mut total, mut ready, mut passed) = (0usize, 0usize, 0usize);
    let mut failed: Vec<(usize, f64, Value)> = Vec::new();
    let mut unchecked: Vec<String> = Vec::new();
    let mut reference_hints = Vec::new();
    let mut reference_errors = Vec::new();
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
            match reference_bleed::hints(p, b, take) {
                Ok(hints) => reference_hints.extend(hints),
                Err(error) => reference_errors.push(json!({ "block": b.id, "detail": error })),
            }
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
        "reference_hints": reference_hints, "reference_errors": reference_errors,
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
mod timeline {
    use super::*;

    #[test]
    fn interrupts_on_distinct_export_frames_even_with_identical_display_times() {
        let mut project = sp::from_lines("Book", "First.\nSecond.", "N");
        project.settings.timeline = true;
        project.settings.tidy_pauses = false;
        for block in &mut project.chapters[0].blocks {
            block.active = Some(1);
            block.takes.push(Take { n: 1, duration: 1.0, ..Default::default() });
        }
        project.chapters[0].blocks[1].cut_previous = true;
        let frame = 1.0 / SR as f64;
        for (first, next, lead, cut) in [
            (1.0006, 1.001, 0.0, true),
            (1.001, 1.0006, 0.0, false),
            (1.001, 1.001, 0.0, false),
            (1.001, 1.001 + frame, 0.0, true),
            (1.001, 1.001 + frame, frame, false),
            (1.00049, 1.00051, 0.0, false),
        ] {
            project.chapters[0].blocks[0].start = Some(first);
            project.chapters[0].blocks[1].start = Some(next);
            project.chapters[0].blocks[1].takes[0].fit_lead = lead;
            let rows = timeline(&project);
            assert_eq!(rows[0]["start"], 1.001);
            assert_eq!(rows[1]["start"], 1.001);
            assert_eq!(rows[0]["end"], if cut { 1.001 } else { 2.001 });
        }
    }

    #[test]
    fn selection_scopes_problems_and_checks_the_approved_take() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = sp::new_id();
        let mut project = sp::from_marked_text("Book", "# Intro\nMissing.\n# Intro\nReady.\n\nHidden.", "N");
        let id = project.chapters[1].id.clone();
        let dir = takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("one.wav"), b"audio").unwrap();
        project.chapters[1].blocks[1].hidden = true;
        let b = &mut project.chapters[1].blocks[0];
        b.active = Some(1);
        b.review = "approved".into();
        b.approved_take = Some(1);
        b.takes.push(Take { n: 1, file: "one.wav".into(), bytes: 5, key: "old".into(), ..Default::default() });
        b.takes.push(Take { n: 2, file: "two.wav".into(), bytes: 5, key: "old".into(), ..Default::default() });
        let problems = |book: &SpeechProject| export_selection(&p, &pid, book, Some(&id)).unwrap().1;
        assert!(problems(&project).is_empty());
        assert_eq!(export_check(&p, &pid, &project)[0]["state"], "pending");
        project.chapters[1].blocks[0].active = Some(2);
        assert_eq!(problems(&project)[0]["state"], "stale");
        project.chapters[1].blocks[0].active = Some(1);
        project.chapters[1].blocks[0].takes[0].fit_over = true;
        let mut opts = ExportOpts { format:"wav".into(), chapter: Some(id.clone()), per_block:false, per_chapter:false,
            part_minutes:None, stems:false, allow_duration:false, allow_unvoiced:true, quality:Default::default() };
        assert_eq!(problems(&project)[0]["state"], "duration");
        assert!(export_blocks(&p, &pid, &project, &opts).is_err());
        opts.allow_duration = true;
        assert_eq!(export_blocks(&p, &pid, &project, &opts).unwrap().0.len(), 1);
        std::fs::write(dir.join("one.wav"), b"changed").unwrap();
        assert_eq!(problems(&project)[0]["state"], "modified");
        assert!(export_blocks(&p, &pid, &project, &opts).is_err());
        std::fs::remove_file(dir.join("one.wav")).unwrap();
        assert_eq!(problems(&project)[0]["state"], "missing");
        project.chapters[1].blocks[0].hidden = true;
        for chapter in [id.as_str(), "", "unknown"] {
            assert!(export_selection(&p, &pid, &project, Some(chapter)).is_err());
        }
    }

    #[test]
    fn explicit_blocks_and_ranges_keep_book_order_and_scope_qc() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("ws"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
        };
        let pid = sp::new_id();
        let mut project = sp::from_marked_text(
            "Book",
            "# Intro\nFirst.\n\nOutside.\n# Intro\nMiddle.\n# Third\nHidden.",
            "N",
        );
        let ids: Vec<String> = project.blocks().map(|b| b.id.clone()).collect();
        assert_eq!(ids.len(), 4);
        let keys = keys_checked(&p, &project).unwrap();
        let dir = takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("first.wav"), b"audio").unwrap();
        project.chapters[0].blocks[0].active = Some(1);
        project.chapters[0].blocks[0].takes.push(Take {
            n: 1, file: "first.wav".into(), bytes: 5, key: keys[&ids[0]].clone(), ..Default::default()
        });
        project.chapters[1].blocks[0].active = Some(1);
        project.chapters[1].blocks[0].takes.push(Take {
            n: 1, file: "missing.wav".into(), bytes: 5, key: keys[&ids[2]].clone(), ..Default::default()
        });
        project.chapters[2].blocks[0].hidden = true;

        let blocks = ExportScope::Blocks(vec![ids[2].clone(), ids[0].clone(), ids[3].clone()]);
        let selected = select_export(&p, &pid, &project, None, Some(&blocks), None).unwrap();
        assert_eq!(
            selected.blocks.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
            [ids[0].as_str(), ids[2].as_str()]
        );
        assert_eq!(selected.problems, vec![json!({"block": ids[2].clone(), "state": "missing"})]);

        let only_first = ExportScope::Blocks(vec![ids[0].clone()]);
        let selected = select_export(&p, &pid, &project, None, Some(&only_first), None).unwrap();
        assert!(selected.problems.is_empty(), "pending and missing blocks outside the scope do not count");

        let range = ExportScope::Range { first: ids[0].clone(), last: ids[2].clone() };
        let selected = select_export(&p, &pid, &project, None, Some(&range), None).unwrap();
        assert_eq!(selected.blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), vec!["First.", "Outside.", "Middle."]);
        assert_eq!(selected.problems, vec![
            json!({"block": ids[1].clone(), "state": "pending"}),
            json!({"block": ids[2].clone(), "state": "missing"}),
        ]);

        let hidden_only = ExportScope::Blocks(vec![ids[3].clone()]);
        assert_eq!(
            select_export(&p, &pid, &project, None, Some(&hidden_only), None).unwrap_err().detail(),
            t!("speech-export-empty")
        );
        assert_eq!(
            select_export(
                &p, &pid, &project, None,
                Some(&ExportScope::Range { first: ids[2].clone(), last: ids[0].clone() }), None,
            ).unwrap_err().detail(),
            "export range ends before it starts"
        );
        assert!(validate_export_selection(&project, Some(&project.chapters[0].id), Some(&ExportScope::Project)).is_err());
        assert!(ExportScope::parse_json(r#"{"kind":"blocks","ids":[]}"#).is_err());
        assert!(ExportScope::parse_json(r#"{"kind":"blocks","ids":["a","a"]}"#).is_err());
        assert!(ExportScope::parse_json(r#"{"kind":"blocks","ids":"a"}"#).is_err());
        assert!(ExportScope::parse_json(r#"{"kind":"range","first":"a"}"#).is_err());
        assert!(ExportScope::parse(&json!({"kind":"project","ids":[]})).is_err());
        assert_eq!(ExportScope::parse_json(r#"{"kind":"project"}"#).unwrap(), ExportScope::Project);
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
        assert_eq!(export_check_sources(&p, &pid, &project, None, None).unwrap_err(), t!("speech-export-empty"));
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
