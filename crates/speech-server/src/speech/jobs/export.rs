
pub(super) struct Rendered<'a> {
    pub take: &'a Take,
    pub at: usize,
    pub samples: Vec<f32>,
    pub words: Vec<(String, f64, f64)>,
    trimmed_words: bool,
    word_indices: Vec<usize>,
}

pub(super) fn render_block<'a>(
    p: &SpeechPaths, pid: &str, work: &Path, placer: &mut Placer<'a>, b: &'a Block,
) -> Result<Rendered<'a>, String> {
    let take = selected_take(b)?;
    let src = takes_dir(p, pid).join(&take.file);
    let (samples, _) = decode_export(&src, work, Some(SR))?;
    verify_target_audio(placer.project, b, take, &src, &samples)?;
    render_samples(placer, b, take, samples)
}

fn verify_target_audio(
    project: &SpeechProject, block: &Block, take: &Take, path: &Path, samples: &[f32],
) -> Result<(), String> {
    if let Some([start, end]) = acting::target_rhythm::checked_file(project, block, take, path)? {
        if samples.len() != export_sample(take.duration)
            || !samples.get(start as usize..end as usize).is_some_and(|span| span.iter().all(|&x| x == 0.0))
        {
            return Err("source_pause_unverified".into());
        }
    }
    Ok(())
}

fn tidy_export(project: &SpeechProject, block: &Block, take: &Take) -> bool {
    project.settings.tidy_pauses && take.source != "own-fragment"
        && acting::target_rhythm::observation(project, block, take).is_none()
}

fn selected_take(b: &Block) -> Result<&Take, String> {
    let mut matches = b.takes.iter().filter(|t| Some(t.n) == b.active);
    matches.next().filter(|_| matches.next().is_none()).ok_or_else(|| t!("speech-export-not-ready", count = 1))
}

fn snapshot_path(dir: &Path, b: &Block, take: &Take) -> PathBuf {
    let identity = format!("{}:{}:{}:{}", b.id.len(), b.id, take.n, take.file);
    dir.join(blake3::hash(identity.as_bytes()).to_hex().as_str())
}

fn trimmed_take(take: &Take, samples: Vec<f32>) -> (usize, Vec<f32>) {
    let Some([a, z]) = take.cut else { return (0, samples) };
    let from = export_sample(a).min(samples.len());
    let to = export_sample(z).clamp(from, samples.len());
    (from, samples[from..to].to_vec())
}

fn render_samples<'a>(placer: &mut Placer<'a>, b: &'a Block, take: &'a Take, samples: Vec<f32>) -> Result<Rendered<'a>, String> {
    let project = placer.project;
    let (from, samples) = trimmed_take(take, samples);
    let to = from + samples.len();
    let tidied = tidy_export(project, b, take).then(|| {
        if crate::text::markup::has_explicit_pause(&b.text) {
            crate::audio::trim::tidy_keeping_pauses(&samples, SR)
        } else {
            crate::audio::trim::tidy(&samples, SR)
        }
    });
    let place = |frame: usize| {
        let relative = frame - from;
        tidied.as_ref().map_or(relative, |t| export_sample(t.at(sample_center(relative))))
    };
    let samples = match &tidied { Some(t) => t.samples.clone(), None => samples };
    let mut samples = match project.fx_of(b) {
        Some(fx) => crate::voices::fx::apply(&samples, SR, fx)?,
        None => samples,
    };
    if project.settings.level_pieces {
        crate::audio::loudness::level_piece(&mut samples, SR);
    }
    b.mix.apply(&mut samples, SR);
    let at = placer.place(b, take.fit_lead, samples.len());
    let mut words = Vec::new();
    let mut trimmed_words = false;
    let mut word_indices = Vec::new();
    let mut previous = 0;
    for (index, (word, a, z)) in take.qc.iter().flat_map(|q| &q.timed).enumerate() {
        if word.trim().is_empty() || !a.is_finite() || !z.is_finite() || *a < 0.0 || z <= a {
            continue;
        }
        let (a, z) = (export_sample(*a), export_sample(*z));
        if z <= a {
            continue;
        }
        if a < from || z > to {
            trimmed_words |= take.cut.is_some();
            continue;
        }
        let start = place(a);
        let end = place(z);
        if start >= previous && end > start && end <= samples.len() {
            words.push((word.clone(), (at + start) as f64 / SR as f64, (at + end) as f64 / SR as f64));
            word_indices.push(index);
            previous = end;
        }
    }
    Ok(Rendered { take, at, samples, words, trimmed_words, word_indices })
}

fn export_sample(seconds: f64) -> usize {
    sample_at(seconds, SR)
}

// Tidied::at and tracks::mix_in floor seconds back to samples. A frame's exact
// left edge can round below it on conversion, so address its interior instead.
fn sample_center(frame: usize) -> f64 {
    (frame as f64 + 0.5) / SR as f64
}

pub(super) fn retain_before(words: &mut Vec<(String, f64, f64)>, cut: usize) {
    words.retain_mut(|(_, start, end)| {
        if export_sample(*end) > cut {
            return false;
        }
        *end = (*end).min(cut as f64 / SR as f64);
        *start < *end
    });
}

fn chapter_split_error(language: &str, first: usize, second: usize, at: usize) -> String {
    let time = srt_time(at as f64 / SR as f64);
    match language {
        "ru" => format!("Нельзя разделить главы {first} и {second}: реплики чередуются или начинаются одновременно на отметке {time}."),
        "es" => format!("No se pueden separar los capítulos {first} y {second}: las intervenciones se intercalan o empiezan a la vez en {time}."),
        "fr" => format!("Impossible de séparer les chapitres {first} et {second} : les répliques s’entrecroisent ou commencent en même temps à {time}."),
        "pt" => format!("Não é possível separar os capítulos {first} e {second}: as falas se intercalam ou começam ao mesmo tempo em {time}."),
        "zh" => format!("无法拆分第 {first} 章和第 {second} 章：两章的台词在 {time} 处交错或同时开始。"),
        "tr" => format!("{first}. ve {second}. bölümler ayrılamıyor: {time} konumunda replikler iç içe geçiyor veya aynı anda başlıyor."),
        _ => format!("Cannot split interleaved or simultaneous chapter cues: chapters {first} and {second} at {time}."),
    }
}

#[derive(serde::Serialize)]
pub struct ExportOpts {
    pub format: String,
    pub chapter: Option<String>,
    /// Пакет: каждый блок — свой файл с громкостью по пресету.
    pub per_block: bool,
    /// Длинная книга — частями не длиннее стольких минут (по границам глав).
    pub part_minutes: Option<u32>,
    /// A file per chapter, all levelled as one book: the loudness is set on the whole mix before it is cut, so the
    /// chapters keep their levels against each other.
    pub per_chapter: bool,
    /// Beside the file a ZIP with a track per speaker, as long as the file, with only that speaker's lines in their
    /// places and the file's own gain on them, so the tracks add up to the file.
    pub stems: bool,
    /// Экспортировать, хотя дубли не влезли в реплику по длительности.
    pub allow_duration: bool,
    /// Экспортировать готовое, пропустив блоки без дубля (не озвучены, упали, файл дубля пропал).
    pub allow_unvoiced: bool,
    pub quality: crate::audio::media::Quality,
}

/// Additive export controls that do not change the long-standing `ExportOpts` layout.
#[derive(Clone, Debug, Default)]
pub struct ExportRequest {
    pub scope: Option<ExportScope>,
    pub template: Option<String>,
    pub subfolder: Option<String>,
    pub retry: Option<ExportRetry>,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportRetry {
    pub export_id: String,
    pub part_index: usize,
}

struct ExportInputs {
    id: String,
    versions: BTreeMap<PathBuf, (TakeAudio, String)>,
}

struct DecodedTakes {
    remaining: BTreeMap<String, usize>,
    decoded: BTreeMap<String, Vec<f32>>,
    spool: Option<paged::Disk>,
    offsets: BTreeMap<String, (usize, usize)>,
}

fn input_digest(path: &Path) -> Result<String, String> {
    crate::setup::sha256_file(path, &crate::jobs::cancelled)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .ok_or_else(|| crate::jobs::CANCELLED.to_string())
}

impl ExportInputs {
    fn capture(
        p: &SpeechPaths, pid: &str, project: &SpeechProject, blocks: &[&Block], whole: bool,
        opts: &ExportOpts, request: &ExportRequest, work: &Path, language: &str,
    ) -> Result<Self, String> {
        let mut versions = BTreeMap::new();
        let mut hash = blake3::Hasher::new();
        let plan = json!(["speech-export-v1", pid, project, opts, format!("{:?}", request.scope),
            request.template, request.subfolder, language, blocks.iter().map(|b| &b.id).collect::<Vec<_>>()]);
        hash.update(&serde_json::to_vec(&plan).map_err(|e| e.to_string())?);
        for b in blocks {
            crate::jobs::check_cancelled()?;
            let take = selected_take(b)?;
            let path = takes_dir(p, pid).join(&take.file);
            let snapshot = input_digest(&snapshot_path(work, b, take))?;
            if let std::collections::btree_map::Entry::Vacant(entry) = versions.entry(path.clone()) {
                entry.insert((take_audio(&path)?, input_digest(&path)?));
            }
            if versions[&path].1 != snapshot {
                return Err(format!("{}: export source changed during snapshot", path.display()));
            }
        }
        if !opts.per_block {
            let cover = project.book.as_ref().and_then(|book| book.cover.as_ref()).map(|file| p.workspace.join(pid).join(file));
            let media = crate::speech::tracks::media_dir(&p.workspace, pid);
            let tracks = project.tracks.iter().filter(|track| whole && !track.muted)
                .flat_map(|track| &track.clips).map(|clip| media.join(&clip.file));
            for path in cover.into_iter().chain(tracks) {
                if !versions.contains_key(&path) {
                    versions.insert(path.clone(), (take_audio(&path)?, input_digest(&path)?));
                }
            }
        }
        for (version, digest) in versions.values() {
            hash.update(digest.as_bytes());
            hash.update(format!("{:?}", version.modified).as_bytes());
        }
        let id = hash.finalize().to_hex().to_string();
        if request.retry.as_ref().is_some_and(|retry| retry.export_id != id) {
            return Err("stale or unrelated export retry".into());
        }
        Ok(Self { id, versions })
    }

    fn check(&self, verify_bytes: bool) -> Result<(), String> {
        crate::jobs::check_cancelled()?;
        for (path, (version, digest)) in &self.versions {
            if take_audio(path)? != *version || (verify_bytes && input_digest(path)? != *digest) {
                return Err(format!("{}: export source changed", path.display()));
            }
        }
        crate::jobs::check_cancelled()
    }

    fn ready(&self, progress: &dyn Fn(Value), index: usize, total: usize, part: &Value) -> Result<(), String> {
        progress(json!({"stage":"speech_export_part", "export_id":self.id,
            "part_index":index + 1, "part_total":total, "part":part}));
        self.check(false)
    }
}

impl DecodedTakes {
    fn new(blocks: &[&Block]) -> Result<Self, String> {
        let mut remaining = BTreeMap::new();
        for block in blocks {
            *remaining.entry(selected_take(block)?.file.clone()).or_insert(0) += 1;
        }
        Ok(Self { remaining, decoded: BTreeMap::new(), spool: None, offsets: BTreeMap::new() })
    }

    fn samples(
        &mut self, b: &Block, take: &Take, work: &Path,
        decode: fn(&Path, &Path, Option<u32>) -> Result<(Vec<f32>, u32), String>,
    ) -> Result<Vec<f32>, String> {
        let uses = self.remaining.get_mut(&take.file).ok_or("unplanned export source")?;
        *uses -= 1;
        if let Some(spool) = &mut self.spool {
            if let Some(&(start, end)) = self.offsets.get(&take.file) {
                return spool.read(start, end);
            }
            let (samples, _) = decode(&snapshot_path(work, b, take), work, Some(SR))?;
            if *uses > 0 {
                let start = spool.len();
                spool.write(start, &samples)?;
                self.offsets.insert(take.file.clone(), (start, spool.len()));
            }
            return Ok(samples);
        }
        if *uses == 0 {
            if let Some(samples) = self.decoded.remove(&take.file) {
                return Ok(samples);
            }
        } else if let Some(samples) = self.decoded.get(&take.file) {
            return Ok(samples.clone());
        }
        let (samples, _) = decode(&snapshot_path(work, b, take), work, Some(SR))?;
        if *uses > 0 {
            self.decoded.insert(take.file.clone(), samples.clone());
        }
        Ok(samples)
    }
}

fn export_indices(request: &ExportRequest, total: usize) -> Result<std::ops::Range<usize>, String> {
    match &request.retry {
        None => Ok(0..total),
        Some(retry) if (1..=total).contains(&retry.part_index) => Ok(retry.part_index - 1..retry.part_index),
        Some(_) => Err("retry.part_index outside export plan".into()),
    }
}

fn export_template<'a>(project: &'a SpeechProject, opts: &ExportOpts, request: &'a ExportRequest) -> Option<&'a str> {
    if let Some(template) = request.template.as_deref() {
        return Some(template);
    }
    let configured = if opts.per_block { project.settings.clip_name.as_str() } else { project.settings.export_name.as_str() };
    (!configured.is_empty()).then_some(configured)
}

fn export_subfolder(request: &ExportRequest) -> Result<Vec<String>, String> {
    request.subfolder.as_deref().map(crate::speech::naming::export_subfolder).transpose().map(|parts| parts.unwrap_or_default())
}

pub fn validate_export_request(project: &SpeechProject, opts: &ExportOpts, request: &ExportRequest) -> Result<(), String> {
    validate_export_selection(project, opts.chapter.as_deref(), request.scope.as_ref())?;
    if opts.format == "epub" {
        if request.scope.is_some() {
            return Err("EPUB does not accept scope".into());
        }
        if request.template.is_some() {
            return Err("EPUB does not accept template".into());
        }
        if request.subfolder.is_some() {
            return Err("EPUB does not accept subfolder".into());
        }
        if request.retry.is_some() {
            return Err("EPUB does not accept retry".into());
        }
    }
    if let Some(template) = request.template.as_deref().filter(|template| template.trim().is_empty()) {
        return Err(format!("export template must not be empty: {template:?}"));
    }
    if let Some(template) = export_template(project, opts, request) {
        let allowed: &[&str] = if opts.per_block {
            &crate::speech::naming::CLIP_NAME_KEYS[..]
        } else {
            &crate::speech::naming::EXPORT_NAME_KEYS[..]
        };
        name_keys(template, allowed)?;
    }
    if let Some(raw) = request.subfolder.as_deref() {
        crate::speech::naming::export_subfolder(raw)?;
    }
    Ok(())
}

#[cfg(test)]
fn export_blocks<'a>(p: &SpeechPaths, pid: &str, project: &'a SpeechProject, opts: &ExportOpts) -> Result<(Vec<&'a Block>, usize), String> {
    plan_export(p, pid, project, opts, None)
}

fn plan_export<'a>(p: &SpeechPaths, pid: &str, project: &'a SpeechProject, opts: &ExportOpts, snapshot: Option<&Path>) -> Result<(Vec<&'a Block>, usize), String> {
    plan_export_with(p, pid, project, opts, &ExportRequest::default(), snapshot)
        .map(|(blocks, skipped, _)| (blocks, skipped))
}

fn plan_export_with<'a>(
    p: &SpeechPaths, pid: &str, project: &'a SpeechProject, opts: &ExportOpts,
    request: &ExportRequest, snapshot: Option<&Path>,
) -> Result<(Vec<&'a Block>, usize, bool), String> {
    plan_with_sources(p, pid, project, opts, request, snapshot)
        .map(|(selection, skipped)| (selection.blocks, skipped, selection.whole))
}

fn plan_with_sources<'a>(
    p: &SpeechPaths, pid: &str, project: &'a SpeechProject, opts: &ExportOpts,
    request: &ExportRequest, snapshot: Option<&Path>,
) -> Result<(SelectedExport<'a>, usize), String> {
    validate_export_request(project, opts, request)?;
    let selected = select_export(p, pid, project, opts.chapter.as_deref(), request.scope.as_ref(), snapshot)
        .map_err(ExportSelectionError::detail)?;
    let whole = selected.whole;
    let (mut blocks, check) = (selected.blocks, selected.problems);
    // allow_unvoiced lets the done part export: a block with no usable take (not voiced, failed, or its take file
    // gone) is left out of the file and counted; "duration" (a take that is there but too long) is allow_duration's.
    let skip_unvoiced: std::collections::HashSet<String> = if opts.allow_unvoiced {
        check
            .iter()
            .filter(|x| matches!(x["state"].as_str(), Some("pending" | "failed" | "stale" | "missing")))
            .filter_map(|x| x["block"].as_str().map(str::to_string))
            .collect()
    } else {
        std::collections::HashSet::new()
    };
    let problems: Vec<Value> = check
        .into_iter()
        .filter(|x| !(opts.allow_duration && x["state"] == "duration"))
        .filter(|x| !x["block"].as_str().is_some_and(|id| skip_unvoiced.contains(id)))
        .collect();
    if !problems.is_empty() {
        return Err(t!("speech-export-not-ready", count = problems.len() as i64));
    }
    blocks.retain(|b| !skip_unvoiced.contains(&b.id));
    if blocks.is_empty() {
        return Err(t!("speech-export-empty"));
    }
    Ok((SelectedExport { blocks, whole, kept: selected.kept, problems }, skip_unvoiced.len()))
}

/// Склеить проект в файл `exports/<имя>.<формат>`.
pub fn export(p: &SpeechPaths, pid: &str, opts: &ExportOpts, progress: &dyn Fn(Value)) -> Result<Value, String> {
    export_with_request_codec(p, pid, opts, &ExportRequest::default(), progress, &ExportCodec {
        decode: decode_export,
        encode: encode_part,
        frame_slack: codec_frame_slack,
        mix_tracks: crate::speech::tracks::mix_in,
        encode_stem: |samples| {
            audio_post::encode::flac(&audio_post::Stereo::new(samples.clone(), samples, SR)).map_err(|e| e.to_string())
        },
    })
}

pub fn export_request(
    p: &SpeechPaths, pid: &str, opts: &ExportOpts, request: &ExportRequest, progress: &dyn Fn(Value),
) -> Result<Value, String> {
    export_with_request_codec(p, pid, opts, request, progress, &ExportCodec {
        decode: decode_export,
        encode: encode_part,
        frame_slack: codec_frame_slack,
        mix_tracks: crate::speech::tracks::mix_in,
        encode_stem: |samples| {
            audio_post::encode::flac(&audio_post::Stereo::new(samples.clone(), samples, SR)).map_err(|e| e.to_string())
        },
    })
}

struct ExportCodec {
    frame_slack: fn(&Path) -> (usize, usize),
    decode: fn(&Path, &Path, Option<u32>) -> Result<(Vec<f32>, u32), String>,
    encode: fn(&[f32], &Path, &Path, &ExportOpts, bool, &crate::audio::media::AudioMeta) -> Result<(), String>,
    mix_tracks: fn(&Path, &str, &SpeechProject, u32, &mut Vec<f32>, &Path, Option<&mut std::collections::BTreeMap<String, Vec<f32>>>) -> Result<(), String>,
    encode_stem: fn(Vec<f32>) -> Result<Vec<u8>, String>,
}

fn run_export_ffmpeg(mut command: std::process::Command) -> Result<(), String> {
    let output = dub_core::proc::output(&mut command).map_err(|e| t!("common-ffmpeg-start", error = e.to_string()))?;
    check_export_ffmpeg(output.status.code(), &output.stderr)
}

fn check_export_ffmpeg(code: Option<i32>, stderr: &[u8]) -> Result<(), String> {
    // All export commands run at -v error. A decoder can log corrupt frames and still exit zero.
    if code != Some(0) || !stderr.iter().all(u8::is_ascii_whitespace) {
        let tail = String::from_utf8_lossy(stderr).chars().rev().take(1500).collect::<String>().chars().rev().collect::<String>();
        return Err(t!("common-ffmpeg-exit", code = format!("{code:?}"), tail = tail));
    }
    Ok(())
}

fn verification_decoder(src: &Path, dir: &Path) -> std::process::Command {
    // Segment the decoded PCM, not the input: priming is removed once, and no RIFF approaches 4 GiB.
    let mut command = dub_core::proc::host_command(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
    command.current_dir(dir).args(["-v", "error", "-xerror", "-err_detect", "explode", "-y", "-i"]).arg(src)
        .args(["-map", "0:a:0", "-c:a", "pcm_f32le", "-f", "segment", "-segment_format", "wav",
            "-segment_time", "300", "-reset_timestamps", "1", "part-%08d.wav"]);
    command
}

fn pcm_segment_error(language: &str, path: &Path, unexpected: bool) -> String {
    let (out_of_order, invalid) = match language {
        "ru" => ("Неожиданный сегмент PCM", "Некорректный сегмент PCM"),
        "es" => ("Segmento PCM inesperado", "Segmento PCM no válido"),
        "fr" => ("Segment PCM inattendu", "Segment PCM non valide"),
        "pt" => ("Segmento PCM inesperado na sequência", "Segmento PCM inválido"),
        "zh" => ("出现意外的 PCM 片段", "PCM 片段无效"),
        "tr" => ("Beklenmeyen PCM bölümü", "Geçersiz PCM bölümü"),
        _ => ("Unexpected PCM segment", "Invalid PCM segment"),
    };
    format!("{}: {}", path.display(), if unexpected { out_of_order } else { invalid })
}

fn read_verification_segments(dir: &Path) -> Result<(Vec<f32>, u32), String> {
    let mut files = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?
        .map(|entry| entry.map(|f| f.path())).collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    files.sort();
    let mut samples = Vec::new();
    let mut rate = 0;
    for (index, path) in files.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        if !path.ends_with(format!("part-{index:08}.wav")) {
            return Err(pcm_segment_error(crate::i18n::language().language.as_str(), path, true));
        }
        // Preserve the native rate and average identical channels at unity gain.
        let (chunk, sr) = crate::audio::wavio::read_mono_f32(path)?;
        if index == 0 {
            rate = sr;
            samples.try_reserve_exact(chunk.len().saturating_mul(files.len())).map_err(|e| e.to_string())?;
        }
        if sr != rate || chunk.is_empty() {
            return Err(pcm_segment_error(crate::i18n::language().language.as_str(), path, false));
        }
        samples.extend_from_slice(&chunk);
    }
    if samples.is_empty() {
        return Err(t!("speech-export-empty"));
    }
    Ok((samples, rate))
}

fn decode_export(src: &Path, work: &Path, rate: Option<u32>) -> Result<(Vec<f32>, u32), String> {
    if let Some(rate) = rate {
        let wav = work.join("decoded.wav");
        crate::audio::media::extract_audio(src, &wav, rate, 1)?;
        return crate::audio::wavio::read_mono_f32(&wav);
    }
    if src.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
        && src.metadata().map_err(|e| format!("{}: {e}", src.display()))?.len() <= u32::MAX as u64 {
        return crate::audio::wavio::read_mono_f32(src);
    }
    let dir = tempfile::Builder::new().prefix("verify-").tempdir_in(work).map_err(|e| e.to_string())?;
    let input = std::path::absolute(src).map_err(|e| e.to_string())?;
    run_export_ffmpeg(verification_decoder(&input, dir.path()))?;
    read_verification_segments(dir.path()).map_err(|e| format!("{}: {e}", src.display()))
}

struct Cue {
    lexical: bool,
    signal: export_sources::Signal,
    signal_end: usize,
    at: usize,
    end: usize,
    chapter: usize,
    speaker: String,
    text: String,
    recipe: Value,
    words: Vec<(String, f64, f64)>,
    word_indices: Vec<usize>,
    trimmed_words: bool,
    had_words: bool,
    clipped: bool,
    positions: Vec<Vec<usize>>,
}

mod paged {
    include!("export/paged.rs");
}

#[cfg(test)]
mod paged_tests {
    use super::*;
    include!("export/paged_tests.rs");
}

fn build_mix<'a>(
    p: &SpeechPaths, pid: &str, project: &'a SpeechProject, blocks: &[&'a Block], whole: bool, opts: &ExportOpts, work: &Path,
    progress: &dyn Fn(Value),
    stems: &mut std::collections::BTreeMap<String, Vec<f32>>,
    decode: fn(&Path, &Path, Option<u32>) -> Result<(Vec<f32>, u32), String>,
    mix_tracks: fn(&Path, &str, &SpeechProject, u32, &mut Vec<f32>, &Path, Option<&mut std::collections::BTreeMap<String, Vec<f32>>>) -> Result<(), String>,
) -> Result<(Vec<f32>, Vec<Cue>), String> {
    let (mut mix, cues) = assemble_mix(p, pid, project, blocks, whole, opts, work,
        progress, stems, decode, mix_tracks, paged::Mix::Memory(Vec::new()))?;
    Ok((std::mem::take(mix.memory()?), cues))
}

/// The one montage both ordinary exports and EPUB read: the selected blocks are rendered through `Placer` and
/// `render_samples`, with interruptions, breaths, tracks and the final trailing pause applied before loudness.
fn assemble_mix<'a>(
    p: &SpeechPaths, pid: &str, project: &'a SpeechProject, blocks: &[&'a Block], whole: bool, opts: &ExportOpts, work: &Path,
    progress: &dyn Fn(Value),
    stems: &mut std::collections::BTreeMap<String, Vec<f32>>,
    decode: fn(&Path, &Path, Option<u32>) -> Result<(Vec<f32>, u32), String>,
    mix_tracks: fn(&Path, &str, &SpeechProject, u32, &mut Vec<f32>, &Path, Option<&mut std::collections::BTreeMap<String, Vec<f32>>>) -> Result<(), String>,
    mut mix: paged::Mix,
) -> Result<(paged::Mix, Vec<Cue>), String> {
    let export_language = crate::i18n::language();
    let mut takes = DecodedTakes::new(blocks)?;
    if matches!(&mix, paged::Mix::Disk(_)) && takes.remaining.values().any(|&n| n > 1) {
        takes.spool = Some(paged::Disk::new(work)?);
    }
    // EPUB enters the shared montage without the audio export's snapshot validation.
    if opts.format == "epub" {
        let mut snapshots = BTreeMap::new();
        for block in blocks {
            let take = selected_take(block)?;
            if takes.remaining[&take.file] > 1 {
                let digest = input_digest(&snapshot_path(work, block, take))?;
                if snapshots.entry(&take.file).or_insert_with(|| digest.clone()) != &digest {
                    return Err(format!("{}: export source changed during snapshot", take.file));
                }
            }
        }
    }
    let chapter_of: std::collections::HashMap<&str, usize> = project.chapters.iter().enumerate()
        .flat_map(|(ci, c)| c.blocks.iter().map(move |b| (b.id.as_str(), ci))).collect();

    let mut placer = Placer::new(project, SR);
    let mut prev_audio: Option<(usize, Vec<f32>)> = None;
    let mut cues: Vec<Cue> = Vec::with_capacity(blocks.len());
    let mut prev_end: Option<usize> = None;
    let mut prev_speaker = String::new();
    let mut prev_block: Option<&str> = None;
    let previous_source: std::collections::HashMap<&str, Option<&str>> = {
        let mut previous = None;
        let mut map = std::collections::HashMap::new();
        for block in project.chapters.iter().flat_map(|chapter| &chapter.blocks) {
            map.insert(block.id.as_str(), previous);
            previous = Some(block.id.as_str());
        }
        map
    };
    for (i, b) in blocks.iter().enumerate() {
        progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-block", n = (i + 1) as i64, total = blocks.len() as i64), "pct": (i * 90 / blocks.len()) as i64 }));
        crate::jobs::check_cancelled()?;
        let take = selected_take(b)?;
        let samples = takes.samples(b, take, work, decode)?;
        verify_target_audio(project, b, take, &snapshot_path(work, b, take), &samples)?;
        let Rendered { take, at, samples, words, trimmed_words, word_indices } = render_samples(&mut placer, b, take, samples)?;
        let consecutive = whole || previous_source.get(b.id.as_str()).copied().flatten() == prev_block;
        if let Some((prev_at, prev)) = prev_audio.as_ref()
            .filter(|(pa, pv)| consecutive && b.cut_previous && *pa < at && at < pa + pv.len())
        {
            mix.edit(*prev_at, prev.len(), |audio| cut_tail(audio, 0, prev, at - *prev_at))?;
            if let Some(track) = stems.get_mut(&prev_speaker) {
                cut_tail(track, *prev_at, prev, at);
            }
            if let Some(cue) = cues.last_mut() {
                cue.signal_end = cue.signal_end.min(at + INTERRUPTION_FADE);
                cue.end = at;
                retain_before(&mut cue.words, at);
                cue.clipped = true;
            }
            prev_end = Some(at);
        }
        let lexical = acting::target_rhythm::observation(project, b, take).is_some();
        let text = crate::speech::text::visible(if lexical { &take.text } else { &b.text });
        let positions = if !words.is_empty() && (take.cut.is_some() || opts.per_chapter
            || opts.part_minutes.is_some() || blocks.get(i + 1).is_some_and(|next| next.cut_previous)) {
            player_positions(&text, take, &recorded_language(project, b, take), trimmed_words, &word_indices)?
        } else {
            Vec::new()
        };
        let had_words = lexical || trimmed_words || !words.is_empty();
        cues.push(Cue {
            lexical,
            signal: export_sources::Signal::new(&samples), signal_end: at + samples.len(),
            at, end: at + samples.len(), chapter: chapter_of[b.id.as_str()],
            speaker: b.speaker.clone(), text, positions,
            recipe: recipe_block(b, take), had_words, words, word_indices, trimmed_words, clipped: had_words && take.cut.is_some(),
        });
        if let Some(end) = prev_end.filter(|_| project.settings.breaths) {
            let gap = at.saturating_sub(end) as f64 / SR as f64;
            if (0.40..=1.80).contains(&gap) {
                let level = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt();
                let b = breath(SR, i, level);
                let margin = (0.04 * SR as f64) as usize;
                let b_at = at.saturating_sub(b.len() + margin).max(end + margin);
                if b_at < at {
                    mix.add(b_at, &b[..b.len().min(at - b_at)])?;
                }
                if opts.stems {
                    let track = stems.entry(blocks[i].speaker.clone()).or_default();
                    if track.len() < at {
                        track.resize(at, 0.0);
                    }
                    for (k, s) in b.iter().enumerate().take(at.saturating_sub(b_at)) {
                        track[b_at + k] += *s;
                    }
                }
            }
        }
        mix.add(at, &samples)?;
        if opts.stems {
            let track = stems.entry(b.speaker.clone()).or_default();
            if track.len() < at + samples.len() {
                track.resize(at + samples.len(), 0.0);
            }
            for (k, s) in samples.iter().enumerate() {
                track[at + k] += *s;
            }
        }
        prev_speaker = b.speaker.clone();
        prev_end = Some(at + samples.len());
        if let Some(own) = b.pause_ms.filter(|_| i + 1 == blocks.len()) {
            mix.extend_to(mix.len() + (SR as i64 * own.max(0) / 1000) as usize)?;
        }
        prev_audio = Some((at, samples));
        prev_block = Some(b.id.as_str());
    }
    if !project.tracks.is_empty() && whole {
        let mut with_tracks = project.clone();
        let position = |seconds| sample_center(export_sample(seconds));
        for clip in with_tracks.tracks.iter_mut().flat_map(|track| &mut track.clips) {
            clip.start = position(clip.start);
            clip.cut = Some(clip.kept().map(position));
        }
        crate::i18n::with_message_language("tracks-stem", &export_language, || {
            mix_tracks(&p.workspace, pid, &with_tracks, SR, mix.memory()?, work, opts.stems.then_some(stems))
        })?;
    }
    Ok((mix, cues))
}

fn export_with(p: &SpeechPaths, pid: &str, opts: &ExportOpts, progress: &dyn Fn(Value), codec: &ExportCodec) -> Result<Value, String> {
    export_with_request_codec(p, pid, opts, &ExportRequest::default(), progress, codec)
}

fn export_with_request_codec(
    p: &SpeechPaths, pid: &str, opts: &ExportOpts, request: &ExportRequest,
    progress: &dyn Fn(Value), codec: &ExportCodec,
) -> Result<Value, String> {
    let export_language = crate::i18n::language();
    if opts.format == "epub" {
        let project = crate::speech::load(&p.workspace, pid)?;
        validate_export_request(&project, opts, request)?;
        return epub_overlay::export(p, pid, opts, progress);
    }
    if !crate::audio::media::EXPORT_FORMATS.contains(&opts.format.as_str()) {
        return Err(t!("media-bad-format", format = opts.format.clone()));
    }
    let project = crate::speech::load(&p.workspace, pid)?;
    validate_export_request(&project, opts, request)?;
    let subfolder = export_subfolder(request)?;
    let dir = p.workspace.join(pid);
    let exports_root = dir.join("exports");
    validate_export_destination(&exports_root, &subfolder)?;
    let work = tempfile::Builder::new().prefix("export-").tempdir_in(&dir).map_err(|e| e.to_string())?;
    let (SelectedExport { blocks, whole, kept, .. }, skipped) =
        plan_with_sources(p, pid, &project, opts, request, Some(work.path()))?;
    let inputs = ExportInputs::capture(p, pid, &project, &blocks, whole, opts, request, work.path(), &export_language.to_string())?;
    let chapter_of: std::collections::HashMap<&str, usize> = project.chapters.iter().enumerate()
        .flat_map(|(ci, c)| c.blocks.iter().map(move |b| (b.id.as_str(), ci))).collect();
    let first = chapter_of[blocks[0].id.as_str()];
    let same_chapter = blocks.iter().all(|b| chapter_of[b.id.as_str()] == first);
    let selected = (opts.chapter.is_some() || (!whole && same_chapter)
        || (skipped > 0 && project.chapters.len() > 1 && same_chapter)).then_some(first);
    if opts.per_block {
        let mut result = export_clips_with_request(
            p, pid, &project, &blocks, selected, &export_language, opts, request, &subfolder,
            work.path(), progress, codec, inputs, &kept,
        )?;
        result["skipped"] = json!(skipped);
        crate::jobs::check_cancelled()?;
        return Ok(result);
    }
    let mut stems: std::collections::BTreeMap<String, Vec<f32>> = std::collections::BTreeMap::new();
    let storage = if !opts.stems && (!whole || project.tracks.is_empty())
        && (opts.per_chapter || opts.part_minutes.is_some_and(|m| m > 0))
    {
        paged::Mix::Disk(paged::Disk::new(work.path())?)
    } else {
        paged::Mix::Memory(Vec::new())
    };
    let (mut mix, cues) = assemble_mix(
        p, pid, &project, &blocks, whole, opts, work.path(), &|mut event| {
            event["export_id"] = json!(inputs.id);
            progress(event);
        }, &mut stems, codec.decode, codec.mix_tracks, storage,
    )?;
    // Interruptions and multipart global marks follow project order. All file-local records
    // follow playback order, with project order breaking ties within a chapter.
    let mut chronological: Vec<_> = cues.iter().collect();
    chronological.sort_by_key(|cue| cue.at);
    let mut chapter_starts = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (i, cue) in chronological.iter().enumerate() {
        if i > 0 {
            let previous = chronological[i - 1];
            if previous.chapter == cue.chapter {
                continue;
            }
            // Overlapping tails can carry words into the next file. Cue starts,
            // however, must belong to one contiguous run per chapter file.
            if opts.per_chapter && (previous.at == cue.at || seen.contains(&cue.chapter)) {
                return Err(chapter_split_error(crate::i18n::language().language.as_str(), previous.chapter + 1, cue.chapter + 1, cue.at));
            }
        }
        seen.insert(cue.chapter);
        chapter_starts.push((cue.chapter, cue.at));
    }
    progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-loudness"), "pct": 92 }));
    crate::jobs::check_cancelled()?;
    let acx = project.settings.loudness == "acx";
    let seconds = |n: usize| n as f64 / SR as f64;
    let title_for = |ci: usize| {
        let title = project.chapters[ci].title.trim();
        if title.is_empty() {
            crate::i18n::tr_in(&export_language, "speech-chapter-n", vec![("n", ((ci + 1) as i64).into())])
        } else {
            title.to_string()
        }
    };
    let chapters: Vec<_> = chapter_starts.iter().map(|&(ci, at)| {
        // Simultaneous navigation markers share an interval in a joined file.
        let next = chapter_starts.partition_point(|&(_, start)| start <= at);
        let end = chapter_starts.get(next).map_or(mix.len(), |c| c.1);
        (at, end, title_for(ci))
    }).collect();
    // Use sample indices throughout the cut search. A delayed first cue is not a cut.
    let padding = if acx { crate::speech::acx::padding(SR) } else { 0 };
    let mut cuts: Vec<usize> = match opts.part_minutes.filter(|m| *m > 0) {
        _ if opts.per_chapter => chapters.iter().skip(1).map(|c| c.0).collect(),
        Some(m) => part_cuts(mix.len() as f64, m as f64 * 60.0 * SR as f64 - padding as f64,
            &chapters.iter().map(|c| c.0 as f64).collect::<Vec<_>>(),
            &chronological.iter().map(|c| c.at as f64).collect::<Vec<_>>())
            .into_iter().map(|n| n as usize).collect(),
        None => Vec::new(),
    };
    cuts.push(mix.len());
    let bounds: Vec<_> = std::iter::once(0).chain(cuts.iter().copied()).zip(cuts.iter().copied()).collect();
    if bounds.iter().any(|(a, z)| a >= z) {
        return Err(t!("speech-export-empty"));
    }
    let indices = export_indices(request, bounds.len())?;
    let selected_bounds = &bounds[indices.clone()];
    let unlevelled = if opts.stems && !acx { Some(mix.memory()?.clone()) } else { None };
    let levelled = match loudness(&project.settings.loudness) {
        Some((i, tp, _)) if !acx => Some(mix.level(i, peak_for(&opts.format, tp))?),
        _ => None,
    };
    let mut lufs_before = levelled.map(|l| l.before);
    let mut lufs_after = levelled.map(|l| l.after);
    if !acx && project.settings.room_tone {
        mix.room_tone()?;
    }
    for track in stems.values_mut() {
        track.resize(mix.len(), 0.0);
    }
    if let Some(before) = unlevelled {
        let gains = gain_envelope(&before, mix.memory()?);
        for track in stems.values_mut() {
            track.iter_mut().zip(&gains).for_each(|(s, g)| *s *= g);
        }
    }
    let destination = export_directory(&exports_root, &subfolder);
    let exports = work.path().join("outputs");
    std::fs::create_dir(&exports).map_err(|e| format!("{}: {e}", exports.display()))?;
    let single_chapter = selected.is_some() || opts.per_chapter;
    let configured_template = export_template(&project, opts, request);
    let base = if single_chapter && chapters.len() == 1 {
        fill_name("{n} {project} - {chapter}", &[("n", &format!("{:02}", chapter_starts[0].0 + 1)),
            ("project", &project.name), ("chapter", &chapters[0].2)])
    } else {
        file_stem(&project.name, None)
    };
    let voice = project.settings.voice.clone().unwrap_or_default();
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    if bounds.len() > 1 {
        if let Some(template) = configured_template {
            let keys = name_keys(template, &EXPORT_NAME_KEYS)?;
            let numbered = keys.iter().any(|key| *key == "n" || sequence_width(key).is_some());
            if !numbered && !(opts.per_chapter && keys.contains(&"chapter")) {
                return Err(t!("speech-name-template-same", template = template.to_string(), count = bounds.len() as i64));
            }
        }
    }
    let mut reserved = existing_names(&destination)?;
    let mut names = Vec::new();
    let subdivisions = !opts.per_chapter && bounds.len() > 1;
    for (k, &(from, _)) in bounds.iter().enumerate() {
        let index = chapters.iter().rposition(|c| c.0 <= from).unwrap_or(0);
        let number = if single_chapter { chapter_starts[index].0 + 1 } else { k + 1 };
        let title = &chapters[index].2;
        let template = configured_template.unwrap_or(if single_chapter { "{n} {project} - {chapter}" } else { "{project}" });
        let suffix = if subdivisions {
            let part = crate::i18n::tr_in(&export_language, "speech-part-n", vec![("n", ((k + 1) as i64).into())]);
            format!(" ({part})")
        } else {
            String::new()
        };
        let file_suffix = if single_chapter || configured_template.is_none() {
            suffix.as_str()
        } else {
            ""
        };
        let stem = fill_export_name(template, &[("project", &project.name), ("chapter", title),
            ("n", &format!("{number:02}")), ("date", &today)], file_suffix);
        let name = reserve_name(&mut reserved, &stem, &[
            &opts.format, "chapters.txt", "srt", "vtt", "ass", "csv", "lrc", "player.html", "timings.json",
            &format!("{}.recipe.json", opts.format),
        ]);
        names.push((name, index, suffix));
    }
    let manifest = format!("{}.sha256", reserve_name(&mut reserved, &base, &["sha256"]));
    let sources = format!("{}.sources.json", reserve_name(&mut reserved, &base, &["sources.json"]));
    let public_sources = public_export_id(&subfolder, &sources)?;
    let mut report = export_sources::Report::default();
    let zip_stem = format!("{base} - {}", crate::i18n::tr_in(&export_language, "speech-by-speaker", Vec::new()));
    let zip_name = format!("{}.zip", reserve_name(&mut reserved, &zip_stem, &["zip"]));
    if !subfolder.is_empty() {
        for (name, _, _) in &names {
            for suffix in [opts.format.as_str(), "chapters.txt", "srt", "vtt", "ass", "csv", "lrc", "player.html", "timings.json"] {
                public_export_id(&subfolder, &format!("{name}.{suffix}"))?;
            }
            public_export_id(&subfolder, &format!("{name}.{}.recipe.json", opts.format))?;
        }
        public_export_id(&subfolder, &manifest)?;
        public_export_id(&subfolder, &zip_name)?;
    }
    let mut outputs = Vec::new();
    let mut part_offsets = Vec::new();
    let mut total = 0.0;
    let mut tag_problems: Vec<String> = Vec::new();
    let mut stem_lengths = Vec::new();
    let mut checksums = String::new();
    let mut built = Vec::new();
    for k in indices.clone() {
        let (from, to) = bounds[k];
        crate::jobs::check_cancelled()?;
        report.part(k + 1, (from, to), &blocks, &cues, &kept)?;
        let (name, index, suffix) = &names[k];
        let ci = chapter_starts[*index].0;
        let chapter_title = &chapters[*index].2;
        let mastered;
        let head = if acx { export_sample(crate::speech::acx::HEAD) } else { 0 };
        let part = mix.part(from, to)?;
        let audio = if acx {
            if bounds.len() == 1 {
                lufs_before = crate::audio::loudness::integrated_lufs(&part, SR);
            }
            mastered = master_part(&part, from, &mut stems, &opts.format)?;
            mastered.as_slice()
        } else {
            part.as_ref()
        };
        let within = |s: f64| (from..to).contains(&export_sample(s));
        let local = |s: f64| (s - seconds(from) + seconds(head)).clamp(seconds(head), seconds(head + to - from));
        let part_chapters: Vec<_> = chapters.iter()
            .filter(|(s, e, _)| s < e && *s < to && *e > from)
            .map(|(s, e, title)| (local(seconds(*s)), local(seconds(*e)), title.clone()))
            .collect();
        let mut part_cues = Vec::new();
        let mut subtitle_cues = Vec::new();
        let mut part_made = Vec::new();
        let mut events = Vec::new();
        for cue in &chronological {
            if cue.at >= to {
                break;
            }
            if cue.end <= from && cue.at < from {
                continue;
            }
            let local_words: Vec<_> = cue.words.iter().filter(|(_, ws, _)| within(*ws))
                .map(|(word, ws, we)| (word.clone(), local(*ws), local(*we))).collect();
            if cue.lexical {
                subtitle_cues.extend(cue.words.iter().filter(|(_, start, _)| within(*start))
                    .map(|(word, start, end)| (*start, *end, cue.speaker.clone(), word.clone())));
            } else if cue.at >= from {
                subtitle_cues.push((seconds(cue.at), seconds(cue.end), cue.speaker.clone(), cue.text.clone()));
            }
            // A preceding block can continue under the next speaker. Its cue belongs to the first file,
            // but each timed word belongs to the file in which that word starts.
            if cue.at >= from {
                let start = local(seconds(cue.at));
                let end = local(seconds(cue.end)).max(start);
                let mut recipe = cue.recipe.clone();
                recipe["start"] = json!(start);
                recipe["chapter_number"] = json!(cue.chapter + 1);
                recipe["chapter_title"] = json!(title_for(cue.chapter));
                part_made.push((start, recipe));
                part_cues.push((seconds(cue.at), seconds(cue.end), cue.speaker.clone(), cue.text.clone()));
                // Interruptions and part boundaries remove a suffix of the ordered
                // word intervals. Keep their original authored positions, not a
                // fresh alignment against the shortened transcript.
                let alignment = if cue.clipped || cue.end > to {
                    let positions = &cue.positions[..local_words.len()];
                    let complete = positions.len() == cue.text.split_whitespace().count()
                        && positions.iter().enumerate().all(|(i, indices)| indices.as_slice() == [i]);
                    (!complete).then_some(positions)
                } else {
                    None
                };
                let event = (start, end, cue.speaker.clone(), cue.text.clone(), local_words);
                events.push((event, alignment, cue.had_words));
            } else if let (Some(first), Some(last)) = (local_words.first(), local_words.last()) {
                events.push(((first.1, last.2, cue.speaker.clone(), String::new(), local_words), None, true));
            }
        }
        events.sort_by(|(a, ..), (b, ..)| a.0.total_cmp(&b.0));
        // A timed cue with no local starts is not an untimed recording. Keep the
        // authored cue in the player, but let its words appear only where heard.
        let lyrics = lrc_lines(events.iter().filter_map(|(event, _, had_words)| {
            (!*had_words || !event.4.is_empty()).then_some(event)
        }));
        let (part_timed, clipped): (Vec<_>, Vec<_>) = events.into_iter().map(|(event, split, _)| (event, split)).unzip();
        part_offsets.push(total + seconds(head) - seconds(from));
        let file = format!("{name}.{}", opts.format);
        let target = exports.join(&file);
        let meta = crate::audio::media::AudioMeta {
            title: if single_chapter {
                format!("{:02} {chapter_title}{suffix}", ci + 1)
            } else {
                format!("{}{suffix}", project.name)
            },
            artist: project.book.as_ref().map(|b| b.author.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| voice.clone()),
            album: project.book.as_ref().map(|b| b.title.clone()).unwrap_or_default(),
            comment: format!("Speech Studio · {}", crate::engines::get(&project.settings.engine).map(|e| e.name).unwrap_or("")),
            genre: if project.book.is_some() { "Audiobook".into() } else { String::new() },
            chapters: if part_chapters.len() > 1 { part_chapters.clone() } else { Vec::new() },
            cover: project.book.as_ref().and_then(|b| b.cover.as_ref()).map(|c| dir.join(c)),
            lyrics,
        };
        progress(json!({ "type": "progress", "stage": "speech_export", "export_id": inputs.id, "msg": t!("speech-export-encoding", n = (k + 1) as i64, total = bounds.len() as i64), "pct": 94 + (k * 5 / bounds.len()) as i64 }));
        crate::jobs::check_cancelled()?;
        (codec.encode)(audio, &target, work.path(), opts, acx, &meta)?;
        crate::jobs::check_cancelled()?;
        if crate::audio::tagging::taggable(&target) {
            let cover = meta.cover.as_ref().and_then(|c| std::fs::read(c).ok().map(|bytes| (if c.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) { "image/png" } else { "image/jpeg" }.to_string(), bytes)));
            let tags = crate::audio::tagging::TrackTags {
                title: meta.title.clone(),
                album: if meta.album.is_empty() { "Speech Studio".into() } else { meta.album.clone() },
                // as the studios name the engine the performer when nobody else is
                artist: if meta.artist.is_empty() { crate::engines::get(&project.settings.engine).map(|e| e.name.to_string()).unwrap_or_default() } else { meta.artist.clone() },
                genre: Some(meta.genre.clone()).filter(|g| !g.is_empty()),
                lyrics: Some(meta.lyrics.clone()).filter(|l| !l.is_empty()),
                bpm: None,
                cover,
            };
            // as in the studios a tag never loses the file: the problem is logged and named in the answer
            if let Err(e) = crate::audio::tagging::write_tags(&target, &tags).and_then(|()| crate::audio::tagging::write_chapters(&target, &part_chapters)) {
                tracing::error!("[ERROR] could not tag {}: {e:#}", target.display());
                tag_problems.push(format!("{file}: {e:#}"));
            }
        }
        check_staged_audio(&target)?;
        let (acx_report, duration) = if acx {
            let (report, duration) = verify_acx(codec, &target, work.path(), audio.len(),
                (bounds.len() == 1).then_some(&mut lufs_after))?;
            if !stems.is_empty() {
                // Each boundary is rounded once on the same cumulative clock as global marks.
                stem_lengths.push((head, export_sample(total + duration) - export_sample(total)));
            }
            (Some(report), duration)
        } else {
            (None, seconds(to - from))
        };
        total += duration;
        let chapter_list = (part_chapters.len() > 1).then(|| format!("{name}.chapters.txt"));
        if let Some(list) = &chapter_list {
            let text: String = part_chapters.iter().map(|(s, _, t)| format!("{}\t{t}\n", srt_time(*s).replace(',', "."))).collect();
            std::fs::write(exports.join(list), text).map_err(|e| format!("{list}: {e}"))?;
        }
        // Use the verified ACX tail for the last subtitle tick, not for marks.
        // Classify SRT overlaps before clipping changes their duration.
        let subtitle_frames = export_sample(duration);
        let subtitles = format!("{name}.srt");
        subtitle_cues.sort_by(|a, b| a.0.total_cmp(&b.0));
        let srt_text = part_srt(&subtitle_cues, local, subtitle_frames).map_err(|e| format!("{subtitles}: {e}"))?;
        for cue in &mut part_cues {
            cue.0 = local(cue.0);
            cue.1 = local(cue.1);
        }
        let part_marks: Vec<_> = part_cues.iter().zip(&part_made).map(|(cue, (_, m))| {
            json!({"block": m["block"], "start":cue.0, "end":cue.1})
        }).collect();
        std::fs::write(exports.join(&subtitles), srt_text).map_err(|e| format!("{subtitles}: {e}"))?;
        let mut subtitle_files = vec![subtitles.clone()];
        for (format, ticks) in [("vtt", 1000), ("ass", 100)] {
            let file = format!("{name}.{format}");
            let rows = part_cues.iter().map(|(a, z, who, text)| {
                let (start, end) = subtitle_interval(*a, *z, subtitle_frames, ticks)?;
                Ok(crate::listening::subtitles::Row { start, end, speaker: who.clone(), text: text.clone(), words: Vec::new() })
            }).collect::<Result<Vec<_>, String>>().map_err(|e| format!("{file}: {e}"))?;
            let text = crate::listening::subtitles::render_rows(&rows, format, &crate::listening::subtitles::Opts { speakers: true, times: true, rules: None, digits: false }).unwrap_or_default();
            std::fs::write(exports.join(&file), text).map_err(|e| format!("{file}: {e}"))?;
            subtitle_files.push(file);
        }
        let table = format!("{name}.csv");
        let rows: Vec<_> = part_cues.iter().zip(&part_made).collect();
        std::fs::write(exports.join(&table), lines_csv(&rows, &part_chapters, 0.0)?).map_err(|e| format!("{table}: {e}"))?;
        let lyrics = format!("{name}.lrc");
        std::fs::write(exports.join(&lyrics), &meta.lyrics).map_err(|e| format!("{lyrics}: {e}"))?;
        subtitle_files.push(lyrics);
        let recipe = format!("{file}.recipe.json");
        let body = json!({
            "made_with": format!("Speech Studio {}", crate::app::service::app_version()),
            "project": project.name,
            "file": file,
            "export": { "format": opts.format, "quality": opts.quality,
                "chapter": single_chapter.then_some(&project.chapters[ci].id),
                "chapter_number": single_chapter.then_some(ci + 1), "chapter_title": single_chapter.then_some(chapter_title),
                "part": (bounds.len() > 1).then_some(k + 1), "parts": bounds.len() },
            "settings": project.settings,
            "blocks": part_made.iter().map(|(_, m)| m).collect::<Vec<_>>(),
        });
        std::fs::write(exports.join(&recipe), serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?).map_err(|e| format!("{recipe}: {e}"))?;
        let timings = format!("{name}.timings.json");
        let timed_blocks: Vec<_> = part_timed.iter().map(|(s, e, who, text, words)| {
            let mut event = json!({ "start": s, "end": e, "speaker": who, "text": text,
                "words": words.iter().map(|(w, ws, we)| json!({ "word": w, "start": ws, "end": we })).collect::<Vec<_>>() });
            if text.is_empty() && !words.is_empty() {
                event["continuation"] = json!(true);
            }
            event
        }).collect();
        let body = json!({ "file": file, "blocks": timed_blocks });
        std::fs::write(exports.join(&timings), serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?).map_err(|e| format!("{timings}: {e}"))?;
        let player = format!("{name}.player.html");
        let html = part_player(&meta.title, &file, timed_blocks, &clipped)?;
        std::fs::write(exports.join(&player), html).map_err(|e| format!("{player}: {e}"))?;
        built.extend([table.clone(), timings.clone(), player.clone(), recipe.clone()]);
        built.extend(chapter_list.iter().cloned());
        built.extend(subtitle_files.iter().cloned());
        built.push(file.clone());
        let mut output = json!({ "file": file, "table": table, "subtitles": subtitles, "subtitle_files": subtitle_files,
            "timings": timings, "player": player, "recipe": recipe, "chapters": chapter_list,
            "path": destination.join(&file).to_string_lossy(), "duration": duration, "acx": acx_report,
            "marks": part_marks, "part_number": subdivisions.then_some(k + 1),
            "chapter_number": single_chapter.then_some(ci + 1), "chapter_title": single_chapter.then_some(chapter_title) });
        encode_output_ids(&mut output, &subfolder)?;
        // The last batch also commits the shared archive and checksum manifest.
        if k + 1 < indices.end {
            checksums.push_str(&sha256_manifest(&exports, &built)?);
            inputs.check(false)?;
            crate::speech::storage::with_project_lock(&p.workspace, pid, || publish_export(&exports, &exports_root, &subfolder, &built))?;
            inputs.ready(progress, k, bounds.len(), &output)?;
            built.clear();
        }
        outputs.push(output);
    }
    if request.retry.is_some() && opts.stems {
        let (from, to) = selected_bounds[0];
        for track in stems.values_mut() {
            track.truncate(to);
            track.drain(..from);
        }
    }
    let retry_bounds = [(0, selected_bounds[0].1 - selected_bounds[0].0)];
    let stem_bounds = if request.retry.is_some() { &retry_bounds[..] } else { selected_bounds };
    let mut stems_float = None;
    let stems_zip = if opts.stems && !stems.is_empty() {
        progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-stems", count = stems.len() as i64), "pct": 99 }));
        // FLAC is integer PCM. Keep the original over-range signals separately
        // for editing, but always deliver the promised, summable FLAC archive.
        if acx && stems.values().any(|track| track.iter().any(|s| s.abs() >= 1.0)) {
            let float_name = format!("{}.wav.zip", reserve_name(&mut reserved, &zip_stem, &["wav.zip"]));
            write_stem_archive(&exports.join(&float_name), &stems, stem_bounds, &stem_lengths, codec, true)?;
            fit_cancelling_stems(&mut stems);
            stems_float = Some(float_name);
        }
        write_stem_archive(&exports.join(&zip_name), &stems, stem_bounds, &stem_lengths, codec, false)?;
        Some(zip_name)
    } else {
        None
    };
    built.extend(stems_zip.clone());
    built.extend(stems_float.clone());
    report.write(&exports, &sources)?;
    built.push(sources);
    checksums.push_str(&sha256_manifest(&exports, &built)?);
    std::fs::write(exports.join(&manifest), checksums).map_err(|e| format!("{manifest}: {e}"))?;
    built.push(manifest.clone());
    let public_manifest = public_export_id(&subfolder, &manifest)?;
    let public_stems = stems_zip.as_deref().map(|name| public_export_id(&subfolder, name)).transpose()?;
    let public_stems_float = stems_float.as_deref().map(|name| public_export_id(&subfolder, name)).transpose()?;
    inputs.check(true)?;
    crate::speech::storage::with_project_lock(&p.workspace, pid, || publish_export(&exports, &exports_root, &subfolder, &built))?;
    inputs.ready(progress, indices.end - 1, bounds.len(), &outputs[outputs.len() - 1])?;
    let mut result = outputs[0].clone();
    if outputs.len() > 1 {
        // Only multipart exports need a second, book-wide clock. A start on a
        // cut belongs to the next file, an end on that cut to the previous file.
        let boundaries = &cuts[..cuts.len() - 1];
        result["marks"] = Value::Array(cues.iter().map(|cue| {
            let mut a = seconds(cue.at);
            let mut z = seconds(cue.end);
            if acx {
                a += part_offsets[boundaries.partition_point(|&cut| cut <= cue.at)];
                z += part_offsets[boundaries.partition_point(|&cut| cut < cue.end)];
            }
            json!({"block":cue.recipe["block"], "start":a, "end":z.max(a)})
        }).collect());
        result["acx"] = Value::Null;
        result["part_number"] = Value::Null;
        result["chapter_number"] = Value::Null;
        result["chapter_title"] = Value::Null;
        result["parts"] = Value::Array(outputs);
    } else if bounds.len() > 1 {
        result["parts"] = Value::Array(outputs);
    } else {
        result["parts"] = Value::Null;
    }
    result["export_id"] = json!(inputs.id);
    result["manifest"] = json!(public_manifest);
    result["sources_file"] = json!(public_sources);
    result["stems"] = json!(public_stems);
    result["stems_float"] = json!(public_stems_float);
    result["tag_problems"] = json!(tag_problems);
    result["duration"] = json!(total);
    result["skipped"] = json!(skipped);
    result["lufs_before"] = json!(lufs_before);
    result["lufs"] = json!(lufs_after);
    crate::jobs::check_cancelled()?;
    Ok(result)
}

fn check_staged_audio(path: &Path) -> Result<(), String> {
    let meta = path.symlink_metadata().map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || is_reparse_point(&meta) || meta.len() == 0 {
        return Err(format!("{}: invalid staged audio", path.display()));
    }
    if path.extension().is_some_and(|ext| ext == "wav") && meta.len() <= u32::MAX as u64 {
        let reader = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if reader.duration() == 0 || reader.spec().sample_rate == 0 {
            return Err(format!("{}: empty staged WAV", path.display()));
        }
    }
    Ok(())
}

// Remove only the excess cancelling amplitude: subtract the same amount from
// positive and negative contributions, keeping their sum and all other frames.
fn fit_cancelling_stems(stems: &mut std::collections::BTreeMap<String, Vec<f32>>) {
    let mut tracks: Vec<_> = stems.values_mut().collect();
    let length = tracks.first().map_or(0, |track| track.len());
    for i in 0..length {
        let mut totals = [0.0_f64; 2];
        let mut peaks = [0.0_f64; 2];
        for track in &tracks {
            let value = track[i] as f64;
            let side = usize::from(value < 0.0);
            totals[side] += value.abs();
            peaks[side] = peaks[side].max(value.abs());
        }
        if peaks[0].max(peaks[1]) < 1.0 {
            continue;
        }
        let excess = (0..2).filter(|&side| peaks[side] >= 1.0)
            .map(|side| totals[side] * (1.0 - 0.999 / peaks[side])).fold(0.0, f64::max);
        for track in &mut tracks {
            let value = track[i] as f64;
            if value != 0.0 {
                track[i] = (value * (1.0 - excess / totals[usize::from(value < 0.0)])) as f32;
            }
        }
    }
}

fn write_stem_archive(
    path: &Path, stems: &std::collections::BTreeMap<String, Vec<f32>>, bounds: &[(usize, usize)],
    stem_lengths: &[(usize, usize)], codec: &ExportCodec, floating: bool,
) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let method = if floating { zip::CompressionMethod::Deflated } else { zip::CompressionMethod::Stored };
    let options = zip::write::SimpleFileOptions::default().compression_method(method);
    for (k, (speaker, track)) in stems.iter().enumerate() {
        let name = format!("{:02} {}", k + 1, file_stem(speaker, None));
        let aligned = bounds.iter().zip(stem_lengths).flat_map(|(&(from, to), &(head, length))| {
            let tail = length - head - (to - from);
            std::iter::repeat_n(0.0, head)
                .chain(track[from..to].iter().copied())
                .chain(std::iter::repeat_n(0.0, tail))
        });
        if floating {
            let frames = stem_lengths.iter().map(|&(_, length)| length).sum::<usize>();
            let header = float_stem_header(frames as u64);
            let size = header.len() as u64 + frames as u64 * 8;
            zip.start_file(format!("{name}.wav"), options.large_file(size >= u32::MAX as u64)).map_err(|e| e.to_string())?;
            std::io::Write::write_all(&mut zip, &header).map_err(|e| e.to_string())?;
            let mut buffer = Vec::with_capacity(65536);
            for sample in aligned {
                let bytes = sample.to_le_bytes();
                buffer.extend_from_slice(&bytes);
                buffer.extend_from_slice(&bytes);
                if buffer.len() == 65536 {
                    crate::jobs::check_cancelled()?;
                    std::io::Write::write_all(&mut zip, &buffer).map_err(|e| e.to_string())?;
                    buffer.clear();
                }
            }
            std::io::Write::write_all(&mut zip, &buffer).map_err(|e| e.to_string())?;
            continue;
        }
        let samples = if !stem_lengths.is_empty() { aligned.collect::<Vec<_>>() } else { track.clone() };
        let bytes = (codec.encode_stem)(samples)?;
        zip.start_file(format!("{name}.flac"), options).map_err(|e| e.to_string())?;
        std::io::Write::write_all(&mut zip, &bytes).map_err(|e| e.to_string())?;
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

// ZIP entries cannot seek back to patch lengths. Use the final decoded part lengths
// up front and switch to RF64 for books beyond the RIFF size limit.
fn float_stem_header(frames: u64) -> Vec<u8> {
    let bytes = frames * 8;
    let riff_size = bytes + 50; // WAVE + fmt (18) + fact (4) + three chunk headers
    let large = riff_size > u32::MAX as u64;
    let mut header = Vec::new();
    if large {
        header.extend_from_slice(b"RF64\xff\xff\xff\xffWAVEds64");
        header.extend(28u32.to_le_bytes());
        header.extend((riff_size + 36).to_le_bytes());
        header.extend(bytes.to_le_bytes());
        header.extend(frames.to_le_bytes());
        header.extend(0u32.to_le_bytes());
    } else {
        header.extend_from_slice(b"RIFF");
        header.extend((riff_size as u32).to_le_bytes());
        header.extend_from_slice(b"WAVE");
    }
    header.extend_from_slice(b"fmt ");
    header.extend(18u32.to_le_bytes());
    header.extend(3u16.to_le_bytes()); // IEEE float
    header.extend(2u16.to_le_bytes());
    header.extend(SR.to_le_bytes());
    header.extend((SR * 8).to_le_bytes());
    header.extend(8u16.to_le_bytes());
    header.extend(32u16.to_le_bytes());
    header.extend(0u16.to_le_bytes());
    header.extend_from_slice(b"fact");
    header.extend(4u32.to_le_bytes());
    header.extend((frames.min(u32::MAX as u64) as u32).to_le_bytes());
    header.extend_from_slice(b"data");
    let data_size = if large { u32::MAX } else { bytes as u32 };
    header.extend(data_size.to_le_bytes());
    header
}

fn master_part(
    source: &[f32], from: usize, stems: &mut std::collections::BTreeMap<String, Vec<f32>>, format: &str,
) -> Result<Vec<f32>, String> {
    let mut audio = source.to_vec();
    let mut gains = (!stems.is_empty()).then(|| vec![1.0; source.len()]);
    crate::speech::acx::master_with_gains(&mut audio, SR, peak_for(format, crate::speech::acx::PEAK_MAX),
        gains.as_deref_mut().map(|g| (source, g)))?;
    if let Some(gains) = gains {
        for track in stems.values_mut() {
            track[from..from + source.len()].iter_mut().zip(&gains).for_each(|(s, g)| *s *= g);
        }
    }
    Ok(audio)
}

// Allowed missing/extra frames at the decoded rate. Gapless MP3 and lossless formats
// have no codec padding; AAC rounds up to a packet, Vorbis may discard its first overlap.
fn codec_frame_slack(file: &Path) -> (usize, usize) {
    match file.extension().and_then(|ext| ext.to_str()) {
        Some("m4a" | "m4b") => (0, 1023),
        Some("ogg") => (128, 0),
        _ => (0, 0),
    }
}

fn decoded_frame_range(codec: &ExportCodec, file: &Path, padded_len: usize, rate: u32) -> std::ops::RangeInclusive<u128> {
    let frames = padded_len as u128 * rate as u128;
    let (missing, extra) = (codec.frame_slack)(file);
    let minimum = (frames / SR as u128).saturating_sub(missing as u128);
    let maximum = frames.div_ceil(SR as u128) + extra as u128;
    minimum..=maximum
}

fn frame_count_error(
    language: &str, file: &Path, frames: usize, rate: u32, expected: &std::ops::RangeInclusive<u128>,
) -> String {
    let detail = match language {
        "ru" => format!("Кадров PCM при частоте {rate} Гц: {frames}, ожидалось {expected:?}"),
        "es" => format!("{frames} tramas PCM a {rate} Hz; se esperaban {expected:?}"),
        "fr" => format!("{frames} trames PCM à {rate} Hz, plage attendue : {expected:?}"),
        "pt" => format!("{frames} quadros PCM a {rate} Hz; intervalo esperado: {expected:?}"),
        "zh" => format!("采样率为 {rate} Hz 时解码得到 {frames} 个 PCM 帧，预期范围为 {expected:?}"),
        "tr" => format!("{rate} Hz hızında {frames} PCM karesi çözüldü, beklenen aralık: {expected:?}"),
        _ => format!("{frames} PCM frames at {rate} Hz, expected {expected:?}"),
    };
    format!("{}: {detail}", file.display())
}

fn verify_acx(
    codec: &ExportCodec, file: &Path, work: &Path, padded_len: usize, lufs: Option<&mut Option<f64>>,
) -> Result<(crate::speech::acx::Report, f64), String> {
    let (decoded, rate) = (codec.decode)(file, work, None)?;
    if rate == 0 || decoded.is_empty() {
        return Err(format!("{}: {}", file.display(), t!("speech-export-empty")));
    }
    let expected = decoded_frame_range(codec, file, padded_len, rate);
    if !expected.contains(&(decoded.len() as u128)) {
        return Err(frame_count_error(crate::i18n::language().language.as_str(), file, decoded.len(), rate, &expected));
    }
    let duration = decoded.len() as f64 / rate as f64;
    if let Some(after) = lufs {
        *after = crate::audio::loudness::integrated_lufs(&decoded, rate);
    }
    Ok((crate::speech::acx::report(&decoded, rate)?, duration))
}

fn acx_mp3_encoder(pcm: &Path, target: &Path) -> std::process::Command {
    // A seekable MP3 lets the muxer finalize the Info/Xing delay and padding fields on every part.
    let mut command = dub_core::proc::host_command(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
    command.args(["-v", "error", "-y", "-f", "f32le", "-ar"]).arg(SR.to_string())
        .args(["-ac", "1", "-i"]).arg(pcm)
        .args(["-af", "pan=stereo|c0=c0|c1=c0", "-c:a", "libmp3lame", "-b:a"])
        .arg(format!("{MP3_KBPS}k")).args(["-ar", "44100", "-write_xing", "1", "-f", "mp3"]).arg(target);
    command
}

// Atomic encoders add their own suffix before the extension. Keep it off the
// final, potentially NAME_MAX-sized component in the private output tree.
fn encode_staged(target: &Path, work: &Path, encode: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    let stage = tempfile::Builder::new().prefix("encode-").tempdir_in(work).map_err(|e| e.to_string())?;
    let short = stage.path().join("audio").with_extension(target.extension().ok_or("missing audio extension")?);
    encode(&short)?;
    crate::jobs::check_cancelled()?;
    std::fs::rename(&short, target).map_err(|e| format!("{}: {e}", target.display()))
}

fn encode_part(audio: &[f32], target: &Path, work: &Path, opts: &ExportOpts, acx: bool, meta: &crate::audio::media::AudioMeta) -> Result<(), String> {
    match opts.format.as_str() {
        "mp3" if acx && !opts.per_block => {
            use std::io::Write;
            let pcm = work.join("master.f32le");
            let mut file = std::fs::File::create(&pcm).map_err(|e| format!("{}: {e}", pcm.display()))?;
            let mut bytes = Vec::new();
            for chunk in audio.chunks(64 * 1024) {
                crate::jobs::check_cancelled()?;
                bytes.clear();
                bytes.extend(chunk.iter().flat_map(|sample| sample.to_le_bytes()));
                file.write_all(&bytes).map_err(|e| format!("{}: {e}", pcm.display()))?;
            }
            drop(file);
            run_export_ffmpeg(acx_mp3_encoder(&pcm, target)).map_err(|e| format!("{}: {e}", target.display()))
        }
        // FLAC and MP3 as the music studios write them: libFLAC 24-bit and LAME from audio-post, tags by lofty
        "flac" | "mp3" if !opts.per_block && !(opts.format == "flac" && opts.quality.bits == Some(16)) => {
            let fail = |e: String| format!("{}: {e}", target.display());
            let mut file = std::fs::File::options().read(true).write(true).create(true).truncate(true).open(target).map_err(|e| fail(e.to_string()))?;
            if opts.format == "mp3" {
                let (rate, kbps) = (opts.quality.rate.unwrap_or(48_000), opts.quality.kbps.unwrap_or(MP3_KBPS));
                let mut sink = std::io::BufWriter::new(&mut file);
                audio_post::encode::mp3_dual_mono(audio, SR, rate, kbps, &mut sink).map_err(|e| fail(e.to_string()))?;
                std::io::Write::flush(&mut sink).map_err(|e| fail(e.to_string()))
            } else {
                audio_post::encode::flac_dual_mono(audio, SR, opts.quality.rate.unwrap_or(SR), &mut file).map_err(|e| fail(e.to_string()))
            }
        }
        _ => {
            let joined = work.join("part.wav");
            crate::audio::wavio::write_mono_f32(&joined, audio, SR)?;
            encode_staged(target, work, |short| {
                crate::audio::media::encode_audio_meta(&joined, short, &opts.format, acx, meta, &opts.quality)
            })
        }
    }
}

// Save All flattens the files and compares NFC uppercase basenames on Windows and macOS.
fn export_name_key(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.nfc().collect::<String>().to_uppercase()
}

fn existing_names(dir: &Path) -> Result<std::collections::HashSet<String>, String> {
    let mut names = std::collections::HashSet::new();
    if dir.try_exists().map_err(|e| format!("{}: {e}", dir.display()))? {
        for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            names.insert(export_name_key(&entry.file_name().to_string_lossy()));
        }
    }
    Ok(names)
}

fn export_directory(root: &Path, parts: &[String]) -> PathBuf {
    let mut directory = root.to_path_buf();
    for part in parts {
        directory.push(part);
    }
    directory
}

fn public_export_id(subfolder: &[String], name: &str) -> Result<String, String> {
    let mut parts = subfolder.to_vec();
    parts.push(name.to_string());
    crate::speech::naming::export_id(&parts)
}

fn encode_output_ids(output: &mut Value, subfolder: &[String]) -> Result<(), String> {
    for key in ["file", "table", "subtitles", "timings", "player", "recipe", "chapters"] {
        let name = output.get(key).and_then(Value::as_str).map(str::to_string);
        if let Some(name) = name {
            let id = public_export_id(subfolder, &name)?;
            output[key] = json!(id);
        }
    }
    if let Some(files) = output.get_mut("subtitle_files").and_then(Value::as_array_mut) {
        for file in files {
            let name = file.as_str().map(str::to_string);
            if let Some(name) = name {
                let id = public_export_id(subfolder, &name)?;
                *file = json!(id);
            }
        }
    }
    Ok(())
}

fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(unix)]
    {
        metadata.file_type().is_symlink()
    }
    #[cfg(not(any(windows, unix)))]
    {
        metadata.file_type().is_symlink()
    }
}

fn existing_component(parent: &Path, name: &str) -> Result<Option<String>, String> {
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", parent.display())),
    };
    let wanted = export_name_key(name);
    let mut found = None;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", parent.display()))?;
        let actual = entry.file_name().to_string_lossy().into_owned();
        if export_name_key(&actual) != wanted {
            continue;
        }
        if actual != name {
            return Err(format!("{}: export path case collision between {name:?} and {actual:?}", parent.display()));
        }
        if found.replace(actual).is_some() {
            return Err(format!("{}: duplicate case-insensitive export path {name:?}", parent.display()));
        }
    }
    Ok(found)
}

fn ensure_real_export_dir(path: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !metadata.is_dir() || is_reparse_point(&metadata) {
        return Err(format!("{}: export path is not a real directory", path.display()));
    }
    Ok(())
}

fn validate_export_destination(root: &Path, parts: &[String]) -> Result<(), String> {
    if let Some(project) = root.parent() {
        ensure_real_export_dir(project)?;
    }
    let mut current = root.to_path_buf();
    match std::fs::symlink_metadata(&current) {
        Ok(metadata) if metadata.is_dir() && !is_reparse_point(&metadata) => {}
        Ok(_) => return Err(format!("{}: export root is not a real directory", current.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{}: {error}", current.display())),
    }
    for part in parts {
        if existing_component(&current, part)?.is_none() {
            break;
        }
        current.push(part);
        ensure_real_export_dir(&current)?;
    }
    Ok(())
}

fn create_export_directory(root: &Path, parts: &[String]) -> Result<PathBuf, String> {
    if let Some(project) = root.parent() {
        ensure_real_export_dir(project)?;
    }
    match std::fs::create_dir(root) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(format!("{}: {error}", root.display())),
    }
    ensure_real_export_dir(root)?;
    let mut current = root.to_path_buf();
    for part in parts {
        if existing_component(&current, part)?.is_none() {
            match std::fs::create_dir(current.join(part)) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(format!("{}: {error}", current.join(part).display())),
            }
        }
        let actual = existing_component(&current, part)?
            .ok_or_else(|| format!("{}: export subdirectory {part:?} disappeared", current.display()))?;
        if actual.as_str() != part.as_str() {
            return Err(format!("{}: export subdirectory case collision for {part:?}", current.display()));
        }
        current.push(part);
        ensure_real_export_dir(&current)?;
    }
    Ok(current)
}

fn pin_export_directory(root: &Path, parts: &[String]) -> Result<Vec<std::fs::File>, String> {
    let mut paths = vec![root.to_path_buf()];
    let mut current = root.to_path_buf();
    for part in parts {
        current.push(part);
        paths.push(current.clone());
    }
    let mut pins = Vec::with_capacity(paths.len());
    for path in paths {
        #[cfg(windows)]
        {
            use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
            use windows_sys::Win32::Storage::FileSystem::{
                BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
                GetFileInformationByHandle,
            };
            let file = std::fs::File::options().access_mode(0).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: the open handle and information buffer are live for this call.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
                || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                || info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
            {
                return Err(format!("{}: export directory was redirected", path.display()));
            }
            pins.push(file);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let file = std::fs::File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            ensure_real_export_dir(&path)?;
            pins.push(file);
        }
        #[cfg(not(any(windows, unix)))]
        {
            ensure_real_export_dir(&path)?;
            pins.push(std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?);
        }
    }
    Ok(pins)
}

// Component limits on Unix count encoded bytes, not Unicode scalar values.
const EXPORT_COMPONENT_BYTES: usize = 255;

fn filename_prefix(text: &str, budget: usize) -> &str {
    let mut end = budget.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].trim_end_matches(['.', ' '])
}

fn reserve_name(names: &mut std::collections::HashSet<String>, stem: &str, extensions: &[&str]) -> String {
    let extension = extensions.iter().map(|s| if s.is_empty() { 0 } else { s.len() + 1 }).max().unwrap_or(0);
    let budget = EXPORT_COMPONENT_BYTES - extension;
    let mut candidate = filename_prefix(stem, budget).to_string();
    let mut suffix = 1;
    loop {
        let files: Vec<_> = extensions.iter().map(|ext| {
            if ext.is_empty() { export_name_key(&candidate) } else { export_name_key(&format!("{candidate}.{ext}")) }
        }).collect();
        if files.iter().all(|f| !names.contains(f)) {
            names.extend(files);
            return candidate;
        }
        suffix += 1;
        let ending = format!(" ({suffix})");
        candidate = format!("{}{ending}", filename_prefix(stem, budget - ending.len()));
    }
}

fn publish_export(stage: &Path, exports_root: &Path, subfolder: &[String], files: &[String]) -> Result<(), String> {
    let destination = create_export_directory(exports_root, subfolder)?;
    let _pins = pin_export_directory(exports_root, subfolder)?;
    publish_checked(stage, &destination, files, |_| {
        validate_export_destination(exports_root, subfolder)?;
        crate::jobs::check_cancelled()
    })
}

#[cfg(windows)]
fn extended_export_path(path: &Path) -> std::io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    // canonicalize produces a verbatim drive or UNC path. Only resolve the existing
    // directory: the destination itself must not exist or be followed through a link.
    let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
    let parent = std::fs::canonicalize(path.parent().ok_or_else(invalid)?)?;
    let absolute = parent.join(path.file_name().ok_or_else(invalid)?);
    Ok(absolute.as_os_str().encode_wide().chain([0]).collect())
}

#[cfg(windows)]
fn move_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let (from, to) = (extended_export_path(from)?, extended_export_path(to)?);
    // Both strings remain live and NUL terminated; no MOVEFILE_REPLACE_EXISTING.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn move_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // Both names refer to the same workspace volume and live through the syscall.
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::renameat2(libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE)
    };
    #[cfg(target_os = "macos")]
    let status = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let status = return Err(std::io::ErrorKind::Unsupported.into());
    if status != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn rollback_file(original: &std::fs::File, path: &Path) -> std::io::Result<()> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo,
        GetFileInformationByHandle, SetFileInformationByHandle,
    };
    let identity = |file: &std::fs::File| {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // File pins this handle for the entire query.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
    };
    const DELETE_ACCESS: u32 = 0x0001_0000;
    let named = std::fs::OpenOptions::new().access_mode(DELETE_ACCESS | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(path)?;
    if identity(&named)? != identity(original)? {
        return Ok(());
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true.into() };
    // Delete the verified object by handle, never a fresh lookup of a replaceable name.
    if unsafe {
        SetFileInformationByHandle(named.as_raw_handle(), FileDispositionInfo,
            std::ptr::from_ref(&disposition).cast(), std::mem::size_of_val(&disposition) as u32)
    } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
enum PublishedFile {
    StagingLink(PathBuf),
    Moved { metadata: std::fs::Metadata, digest: String },
}

#[cfg(unix)]
fn publication_digest(path: &Path) -> std::io::Result<String> {
    crate::setup::sha256_file(path, &|| false)?
        .ok_or_else(|| std::io::Error::other("publication checksum interrupted"))
}

#[cfg(unix)]
fn publish_unix_file(
    source: PathBuf, target: &Path, link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<PublishedFile> {
    // A link pins the inode. Linkless volumes need a bounded identity record
    // instead of a descriptor per artifact, and a digest to guard inode reuse.
    match link(&source, target) {
        Ok(()) => Ok(PublishedFile::StagingLink(source)),
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported || e.raw_os_error() == Some(libc::ENOTSUP) || matches!(e.raw_os_error(),
            Some(libc::EPERM | libc::EOPNOTSUPP | libc::EMLINK | libc::ENOSYS | libc::EINVAL)) => {
            tracing::debug!("{}: hard link unavailable ({e}); publishing by exclusive rename", target.display());
            let digest = publication_digest(&source)?;
            let metadata = source.metadata()?;
            move_exclusive(&source, target)?;
            Ok(PublishedFile::Moved { metadata, digest })
        }
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
fn reserve_rollback(destination: &Path) -> std::io::Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new().prefix(".rollback-").tempdir_in(destination)?;
    std::fs::File::create_new(dir.path().join("file"))?;
    Ok(dir)
}

#[cfg(unix)]
fn rollback_file(original: &PublishedFile, path: &Path, slot: &mut Option<tempfile::TempDir>) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let id = |meta: &std::fs::Metadata| (meta.dev(), meta.ino(), meta.len(), meta.mtime(), meta.mtime_nsec());
    let expected = match original {
        PublishedFile::StagingLink(link) => id(&link.metadata()?),
        PublishedFile::Moved { metadata, .. } => id(metadata),
    };
    if id(&path.symlink_metadata()?) != expected {
        return Ok(());
    }
    // Reuse one allocated directory entry, even on ENOSPC. Only replace a private
    // placeholder or an already verified member of this batch.
    let dir = slot.as_ref().ok_or_else(|| std::io::Error::other("rollback slot unavailable"))?;
    let isolated = dir.path().join("file");
    std::fs::rename(path, &isolated)?;
    let check = (|| -> std::io::Result<bool> {
        if id(&isolated.symlink_metadata()?) != expected {
            return Ok(false);
        }
        match original {
            PublishedFile::StagingLink(_) => Ok(true),
            PublishedFile::Moved { digest, .. } => Ok(&publication_digest(&isolated)? == digest),
        }
    })();
    if !matches!(check, Ok(true)) {
        if let Err(e) = move_exclusive(&isolated, path) {
            if let Some(dir) = slot.take() {
                let _ = dir.keep();
            }
            return Err(std::io::Error::other(format!("{}: {e}", isolated.display())));
        }
    }
    check.map(|_| ())
}

fn publish_checked(
    stage: &Path, destination: &Path, files: &[String], mut before: impl FnMut(usize) -> Result<(), String>,
) -> Result<(), String> {
    crate::jobs::check_cancelled()?;
    std::fs::create_dir_all(destination).map_err(|e| format!("{}: {e}", destination.display()))?;
    // Rendering happens outside the project lock; a different export may have finished in the meantime.
    let mut reserved = existing_names(destination)?;
    for name in files {
        if !reserved.insert(export_name_key(name)) {
            return Err(format!("{}: {}", destination.join(name).display(), std::io::ErrorKind::AlreadyExists));
        }
    }
    // Only multi-file batches need rollback pins.
    #[cfg(unix)]
    let mut slot = (files.len() > 1).then(|| reserve_rollback(destination)).transpose()
        .map_err(|e| format!("{}: {e}", destination.display()))?;
    let mut published = Vec::new();
    for (i, name) in files.iter().enumerate() {
        let target = destination.join(name);
        let source = stage.join(name);
        let publish = || -> Result<(), String> {
            if files.len() == 1 {
                before(i)?;
                return move_exclusive(&source, &target).map_err(|e| format!("{}: {e}", target.display()));
            }
            #[cfg(windows)]
            let pin = std::fs::File::open(&source)
                .map_err(|e| format!("{}: {e}", source.display()))?;
            before(i)?;
            #[cfg(windows)]
            move_exclusive(&source, &target).map_err(|e| format!("{}: {e}", target.display()))?;
            #[cfg(unix)]
            let pin = publish_unix_file(source, &target, |a, b| std::fs::hard_link(a, b))
                .map_err(|e| format!("{}: {e}", target.display()))?;
            published.push((pin, target));
            Ok(())
        };
        if let Err(mut error) = publish() {
            for (file, path) in published.into_iter().rev() {
                #[cfg(unix)]
                let rollback = rollback_file(&file, &path, &mut slot);
                #[cfg(windows)]
                let rollback = rollback_file(&file, &path);
                if let Err(e) = rollback {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        error.push_str(&format!("; {}: {e}", path.display()));
                    }
                }
            }
            return Err(error);
        }
    }
    Ok(())
}

/// How a block was voiced: the take in the file and what made it, to make it again.
fn recipe_block(b: &Block, take: &Take) -> Value {
    json!({
        "block": b.id, "speaker": b.speaker, "text": take.text, "take": take.n, "engine": take.engine, "voice": take.voice,
        "seed": take.seed, "temperature": take.temperature, "top_k": take.top_k, "top_p": take.top_p, "max_tokens": take.max_tokens,
        "direction": take.direction, "source": take.source, "wer": take.qc.as_ref().map(|q| q.wer),
    })
}

/// Where a long export is cut into parts of at most `limit` seconds: at the last chapter start that keeps a part under
/// it, else at the last block start; a single block longer than the limit stays whole.
fn part_cuts(total: f64, limit: f64, chapters: &[f64], blocks: &[f64]) -> Vec<f64> {
    let mut blocks = blocks.to_vec();
    blocks.sort_by(f64::total_cmp);
    let Some(&first) = blocks.first() else { return Vec::new() };
    let blocks = &blocks[blocks.partition_point(|&t| t <= first)..];
    let mut chapters: Vec<_> = chapters.iter().copied().filter(|&t| t > first).collect();
    chapters.sort_by(f64::total_cmp);
    let mut cuts = Vec::new();
    let mut start = 0.0;
    while total - start > limit {
        let inside = |marks: &[f64]| {
            let end = marks.partition_point(|&t| t <= start + limit);
            marks[..end].last().copied().filter(|&t| t > start + 1e-6)
        };
        let cut = inside(&chapters).or_else(|| inside(blocks))
            .or_else(|| blocks.get(blocks.partition_point(|&t| t <= start + 1e-6)).copied());
        match cut {
            Some(c) => {
                cuts.push(c);
                start = c;
            }
            None => break,
        }
    }
    cuts
}

/// Пакет: каждый блок — отдельный файл `exports/<проект>/<NNN> <имя>.<формат>`, громкость — по пресету каждого.
fn export_clips(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, blocks: &[&Block], source_chapter: Option<usize>,
    export_language: &crate::i18n::fluent_templates::LanguageIdentifier,
    opts: &ExportOpts, work: &Path, progress: &dyn Fn(Value), codec: &ExportCodec,
) -> Result<Value, String> {
    let inputs = ExportInputs::capture(p, pid, project, blocks, false, opts, &ExportRequest::default(), work, &export_language.to_string())?;
    export_clips_with_request(
        p, pid, project, blocks, source_chapter, export_language, opts,
        &ExportRequest::default(), &[], work, progress, codec, inputs, &std::collections::HashSet::new(),
    )
}

fn export_clips_with_request(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, blocks: &[&Block], source_chapter: Option<usize>,
    export_language: &crate::i18n::fluent_templates::LanguageIdentifier,
    opts: &ExportOpts, request: &ExportRequest, subfolder: &[String], work: &Path,
    progress: &dyn Fn(Value), codec: &ExportCodec, inputs: ExportInputs,
    kept: &std::collections::HashSet<&str>,
) -> Result<Value, String> {
    let indices = export_indices(request, blocks.len())?;
    let mut takes = DecodedTakes::new(&blocks[indices.clone()])?;
    let exports_root = p.workspace.join(pid).join("exports");
    let destination = export_directory(&exports_root, subfolder);
    validate_export_destination(&exports_root, subfolder)?;
    let selected = source_chapter.map(|index| (index, &project.chapters[index]));
    let chapter_label = selected.map(|(index, chapter)| {
        let title = if chapter.title.trim().is_empty() {
            crate::i18n::tr_in(export_language, "speech-chapter-n", vec![("n", ((index + 1) as i64).into())])
        } else {
            chapter.title.clone()
        };
        file_stem(&format!("{:02} {title}", index + 1), None)
    });
    let folder_name = match &chapter_label {
        Some(label) => file_stem(label, Some(&project.name)),
        None => file_stem(&project.name, None),
    };
    let base = reserve_name(&mut existing_names(&destination)?, &folder_name, &[""]);
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let stage = work.join("clips");
    let folder = stage.join(&base);
    let configured_template = export_template(project, opts, request);
    let mut files = Vec::new();
    let mut made = Vec::new();
    let acx = project.settings.loudness == "acx";
    let mut parts = Vec::new();
    let mut duration = 0.0;
    let mut placer = Placer::new(project, SR);
    let mut reserved = std::collections::HashSet::from([export_name_key("recipe.json")]);
    let mut names = Vec::new();
    let budget = EXPORT_COMPONENT_BYTES - 1 - opts.format.len();
    for (i, b) in blocks.iter().enumerate() {
        let label = if b.note.trim().is_empty() { crate::speech::text::visible(&b.text).chars().take(40).collect::<String>() } else { b.note.trim_end_matches(".txt").to_string() };
        let chapter = project.chapters.iter().find(|c| c.blocks.iter().any(|x| x.id == b.id)).map(|c| c.title.as_str()).unwrap_or_default();
        let stem = if configured_template.is_none() {
            // Save All flattens the directory, so the basename needs the chapter as well.
            let number = format!("{:03}", i + 1);
            let label = file_stem(&label, None);
            match &chapter_label {
                Some(chapter) => {
                    let separator = format!(" - {number} ");
                    let available = budget - separator.len();
                    let chapter = filename_prefix(chapter, available - label.len().min(40));
                    format!("{chapter}{separator}{label}")
                }
                None => format!("{number} {label}"),
            }
        } else {
            fill_name(configured_template.unwrap_or_default(), &[("project", &project.name), ("chapter", chapter), ("n", &format!("{:03}", i + 1)), ("date", &today), ("speaker", &b.speaker), ("text", &label), ("block", &b.id)])
        };
        let name = format!("{}.{}", filename_prefix(&stem, budget), opts.format);
        if !reserved.insert(export_name_key(&name)) {
            return Err(t!("speech-name-template-same", template = configured_template.unwrap_or_default().to_string(), count = blocks.len() as i64));
        }
        names.push(name);
    }
    if !subfolder.is_empty() {
        for name in &names {
            let mut path = subfolder.to_vec();
            path.push(base.clone());
            path.push(name.clone());
            crate::speech::naming::export_id(&path)?;
        }
        let mut recipe = subfolder.to_vec();
        recipe.push(base.clone());
        recipe.push("recipe.json".into());
        crate::speech::naming::export_id(&recipe)?;
    }
    let mut clip_folder = subfolder.to_vec();
    clip_folder.push(base.clone());
    let mut sources = export_sources::Report::default();
    let mut checksums = String::new();
    let source_name = "clips.sources.json";
    let manifest_name = "clips.sha256";
    let public_sidecar = |name: &str| {
        if subfolder.is_empty() {
            Ok(format!("{base}/{name}"))
        } else {
            public_export_id(&clip_folder, name)
        }
    };
    let public_sources = public_sidecar(source_name)?;
    let public_manifest = public_sidecar(manifest_name)?;
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    for i in indices.clone() {
        let b = blocks[i];
        let name = &names[i];
        progress(json!({ "type": "progress", "stage": "speech_export", "export_id": inputs.id, "msg": t!("speech-export-block", n = (i + 1) as i64, total = blocks.len() as i64), "pct": (i * 100 / blocks.len()) as i64 }));
        crate::jobs::check_cancelled()?;
        let take = selected_take(b)?;
        let samples = takes.samples(b, take, work, codec.decode)?;
        verify_target_audio(project, b, take, &snapshot_path(work, b, take), &samples)?;
        let mut samples = if acx {
            render_samples(&mut placer, b, take, samples)?.samples
        } else {
            let (_, samples) = trimmed_take(take, samples);
            let samples = if tidy_export(project, b, take) {
                if crate::text::markup::has_explicit_pause(&b.text) {
                    crate::audio::trim::tidy_keeping_pauses(&samples, SR).samples
                } else {
                    crate::audio::trim::tidy(&samples, SR).samples
                }
            } else {
                samples
            };
            let mut samples = match project.fx_of(b) {
                Some(fx) => crate::voices::fx::apply(&samples, SR, fx)?,
                None => samples,
            };
            b.mix.apply(&mut samples, SR);
            samples
        };
        let audible = samples.iter().any(|s| *s != 0.0);
        sources.output(i + 1, audible.then_some(b).into_iter(), kept)?;
        if acx {
            crate::speech::acx::master(&mut samples, SR, peak_for(&opts.format, crate::speech::acx::PEAK_MAX))?;
        } else if let Some((target, tp, _)) = loudness(&project.settings.loudness) {
            crate::audio::loudness::level(&mut samples, SR, target, peak_for(&opts.format, tp), true)?;
        }
        let text = crate::speech::text::visible(&b.text);
        let source = project.chapters.iter().enumerate().find(|(_, c)| c.blocks.iter().any(|x| x.id == b.id));
        let title = match source {
            Some((index, chapter)) => format!("{:02} {} - {text}", index + 1, chapter.title),
            None => text,
        };
        let meta = crate::audio::media::AudioMeta { title, artist: project.voice_of(b).unwrap_or_default(), album: project.name.clone(), ..Default::default() };
        let target = folder.join(&name);
        (codec.encode)(&samples, &target, work, opts, acx, &meta)?;
        crate::jobs::check_cancelled()?;
        check_staged_audio(&target)?;
        let file = if subfolder.is_empty() {
            format!("{base}/{name}")
        } else {
            let mut path = subfolder.to_vec();
            path.push(base.clone());
            path.push(name.clone());
            crate::speech::naming::export_id(&path)?
        };
        let mut how = recipe_block(b, take);
        let (report, length) = if acx {
            let (report, length) = verify_acx(codec, &target, work, samples.len(), None)?;
            how["start"] = json!(crate::speech::acx::HEAD);
            (Some(report), length)
        } else {
            (None, samples.len() as f64 / SR as f64)
        };
        duration += length;
        parts.push(json!({ "file": file, "part_number": i + 1, "duration": length, "acx": report,
            "path": destination.join(&base).join(name).to_string_lossy(),
            "chapter": source.map(|(_, c)| &c.id),
            "chapter_number": source.map(|(index, _)| index + 1), "chapter_title": source.map(|(_, c)| &c.title) }));
        if let Some((index, chapter)) = source {
            how["chapter"] = json!(chapter.id);
            how["chapter_number"] = json!(index + 1);
            how["chapter_title"] = json!(chapter.title);
        }
        how["file"] = json!(name);
        made.push(how);
        files.push(file);
        checksums.push_str(&sha256_manifest(&folder, std::slice::from_ref(name))?);
        if i + 1 < indices.end {
            inputs.check(false)?;
            if i == indices.start {
                crate::speech::storage::with_project_lock(&p.workspace, pid, || publish_export(&stage, &exports_root, subfolder, std::slice::from_ref(&base)))?;
                std::fs::create_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
            } else {
                crate::speech::storage::with_project_lock(&p.workspace, pid, || publish_export(&folder, &exports_root, &clip_folder, std::slice::from_ref(name)))?;
            }
            inputs.ready(progress, i, blocks.len(), &parts[parts.len() - 1])?;
        }
    }
    let body = json!({
        "made_with": format!("Speech Studio {}", crate::app::service::app_version()),
        "project": project.name,
        "export": { "format": opts.format, "quality": opts.quality, "chapter": selected.map(|(_, c)| &c.id), "per_block": true,
            "chapter_number": selected.map(|(index, _)| index + 1), "chapter_title": selected.map(|(_, c)| &c.title) },
        "settings": project.settings,
        "blocks": made,
    });
    let recipe = folder.join("recipe.json");
    std::fs::write(&recipe, serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", recipe.display()))?;
    sources.write(&folder, source_name)?;
    let mut batch = vec!["recipe.json".into(), source_name.into()];
    checksums.push_str(&sha256_manifest(&folder, &batch)?);
    std::fs::write(folder.join(manifest_name), checksums).map_err(|e| format!("{manifest_name}: {e}"))?;
    batch.extend([manifest_name.into(), names[indices.end - 1].clone()]);
    inputs.check(true)?;
    crate::speech::storage::with_project_lock(&p.workspace, pid, || {
        if indices.len() == 1 {
            publish_export(&stage, &exports_root, subfolder, std::slice::from_ref(&base))
        } else {
            publish_export(&folder, &exports_root, &clip_folder, &batch)
        }
    })?;
    inputs.ready(progress, indices.end - 1, blocks.len(), &parts[parts.len() - 1])?;
    let public_recipe = if subfolder.is_empty() {
        format!("{base}/recipe.json")
    } else {
        let mut path = subfolder.to_vec();
        path.push(base.clone());
        path.push("recipe.json".into());
        crate::speech::naming::export_id(&path)?
    };
    let mut result = json!({ "export_id": inputs.id, "files": files, "recipe": public_recipe, "folder": destination.join(&base).to_string_lossy() });
    result["sources_file"] = json!(public_sources);
    result["manifest"] = json!(public_manifest);
    if acx {
        result["duration"] = json!(duration);
        result["acx"] = if parts.len() == 1 { parts[0]["acx"].clone() } else { Value::Null };
        result["parts"] = Value::Array(parts);
    }
    Ok(result)
}

fn player_terms<'a>(tokens: impl Iterator<Item = (usize, &'a str)>, lang: &str) -> (Vec<String>, Vec<usize>) {
    let mut raw = Vec::new();
    let mut owners = Vec::new();
    for (index, token) in tokens {
        raw.extend(crate::audio::qc::normalize_in(token, lang));
        owners.resize(raw.len(), index);
    }
    (raw, owners)
}

// Normalize an expression at a time, keeping its exact source range. A diff
// of two whole transcripts cannot recover the boundary between adjacent numbers.
fn player_units(
    raw: &[String], owners: &[usize], lang: &str, opposite: &[String],
) -> Result<(Vec<String>, Vec<std::ops::Range<usize>>), String> {
    use crate::audio::qc;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let targets: Vec<_> = opposite.iter().map(String::as_str).filter(|s| digits(s)).collect();
    if raw == opposite || (targets.is_empty() && lang != "ru") {
        return Ok((raw.to_vec(), (0..raw.len()).map(|i| i..i + 1).collect()));
    }
    let mut units = Vec::new();
    let mut spans = Vec::new();
    if lang == "ru" {
        for (i, token) in raw.iter().enumerate() {
            if digits(token) {
                let spoken = qc::said_alike(token, "", lang)?.0;
                units.extend(qc::normalize_in(&spoken, lang));
            } else {
                units.push(token.clone());
            }
            spans.resize(units.len(), i..i + 1);
        }
        return Ok((units, spans));
    }
    let interpreter = text2num::get_interpreter_for(lang);
    let mut candidates = vec![Vec::new(); raw.len()];
    for (start, token) in raw.iter().enumerate() {
        if digits(token) {
            candidates[start].push((start + 1, token.clone()));
        } else {
            if lang == "zh" {
                // QC splits CJK into characters. Chinese ITN needs the
                // uninterrupted numeral, not a space between its characters.
                let numeral = |s: &str| matches!(s, "零" | "〇" | "一" | "二" | "两" | "三" | "四" | "五"
                    | "六" | "七" | "八" | "九" | "十" | "百" | "千" | "万" | "亿");
                if start > 0 && owners[start] == owners[start - 1] && numeral(&raw[start - 1]) {
                    continue;
                }
                let mut run = String::new();
                // Chinese ITN accumulates digits and large units in a u64.
                for (offset, term) in raw[start..].iter().take(19).enumerate() {
                    if !numeral(term) || (matches!(term.as_str(), "万" | "亿") && run.contains(term.as_str())) {
                        break;
                    }
                    run.push_str(term);
                    let next = start + offset + 1;
                    if next < raw.len() && owners[next] == owners[next - 1] && numeral(&raw[next]) {
                        continue;
                    }
                    let number = match run.as_str() {
                        "〇" => "0".into(),
                        "两" => "2".into(),
                        single if offset == 0 => ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九", "十"]
                            .iter().position(|&digit| digit == single).map(|n| n.to_string()).unwrap_or_else(|| run.clone()),
                        _ => crate::text::itn::digits(&run, lang)?,
                    };
                    if targets.contains(&number.as_str()) {
                        candidates[start].push((next, number));
                    }
                }
            } else if let Some(parser) = &interpreter {
                // The player's threshold includes single digits, unlike ITN
                // for display. Only contract words matching a numeric target.
                let convert = |phrase: &str| text2num::replace_numbers_in_text(phrase, parser, 0.0);
                let mut phrase = String::new();
                for (offset, term) in raw[start..].iter().enumerate() {
                    if digits(term) {
                        break;
                    }
                    if offset > 0 {
                        phrase.push(' ');
                    }
                    phrase.push_str(term);
                    let number = convert(&phrase);
                    if !digits(&number) {
                        // A conjunction can occur inside one number.
                        if offset > 0 && raw.get(start + offset + 1).is_some_and(|next| {
                            digits(&convert(&format!("{phrase} {next}")))
                        }) {
                            continue;
                        }
                        break;
                    }
                    if targets.contains(&number.as_str()) {
                        candidates[start].push((start + offset + 1, number));
                    }
                }
            }
        }
    }

    // Match in transcript order. Maximize the number of distinct expressions,
    // then prefer complete single-owner matches over concatenating neighbours.
    let mut best = vec![vec![(0usize, 0usize); targets.len() + 1]; raw.len() + 1];
    let score = |start: usize, end: usize, (count, whole): (usize, usize)| {
        (count + 1, whole + usize::from(owners[start] == owners[end - 1]))
    };
    for i in (0..raw.len()).rev() {
        for j in (0..targets.len()).rev() {
            let mut value = best[i + 1][j].max(best[i][j + 1]);
            for (end, number) in &candidates[i] {
                if number.as_str() == targets[j] {
                    value = value.max(score(i, *end, best[*end][j + 1]));
                }
            }
            best[i][j] = value;
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < raw.len() {
        if j < targets.len() {
            if let Some((end, number)) = candidates[i].iter().find(|(end, number)| {
                number.as_str() == targets[j] && score(i, *end, best[*end][j + 1]) == best[i][j]
            }) {
                units.push(number.clone());
                spans.push(i..*end);
                i = *end;
                j += 1;
                continue;
            }
            if best[i][j + 1] == best[i][j] {
                j += 1;
                continue;
            }
        }
        units.push(raw[i].clone());
        spans.push(i..i + 1);
        i += 1;
    }
    Ok((units, spans))
}

fn player_positions(
    text: &str, take: &Take, language: &str, trimmed_words: bool, retained: &[usize],
) -> Result<Vec<Vec<usize>>, String> {
    let timed = &take.qc.as_ref().ok_or("missing timed words")?.timed;
    // Auto has no number interpreter. Compare Latin number forms in English
    // when the take has no recorded language, without changing the transcript.
    let lang = if language == "auto" || language.is_empty() { "en" } else { language };
    let (authored, displayed) = player_terms(text.split_whitespace().enumerate(), lang);
    let (recognized, recorded) = player_terms(timed.iter().enumerate().filter_map(|(i, (token, start, end))| {
        (start.is_finite() && end.is_finite() && *start >= 0.0 && export_sample(*end) > export_sample(*start))
            .then_some((i, token.as_str()))
    }), lang);
    let (written, written_spans) = player_units(&authored, &displayed, lang, &recognized)?;
    let (heard, heard_spans) = player_units(&recognized, &recorded, lang, &authored)?;
    let mut positions = vec![Vec::new(); timed.len()];
    let mut assign = |token: usize, word: usize| {
        if positions[word].last() != Some(&token) {
            positions[word].push(token);
        }
    };
    let mut link = |left: std::ops::Range<usize>, right: std::ops::Range<usize>| {
        // "twenty five" may contract to 25 on both sides. Its words still
        // have independent intervals, even when one was removed by a cut.
        if authored[left.clone()] == recognized[right.clone()] {
            for (i, j) in left.zip(right) {
                assign(displayed[i], recorded[j]);
            }
        } else {
            for j in right {
                for i in left.clone() {
                    assign(displayed[i], recorded[j]);
                }
            }
        }
    };
    // Original QC still includes discarded words. Rechecked QC does not;
    // use the cut margins to disambiguate identical surviving phrases.
    let mut head_share = 0.0;
    if let Some([from, to]) = take.cut.filter(|_| !trimmed_words) {
        let head = export_sample(from) as f64;
        let tail = export_sample(take.duration).saturating_sub(export_sample(to)) as f64;
        if head > 0.0 {
            head_share = head / (head + tail);
        }
    }
    let locate = |line: &[String], phrase: &[String]| {
        if phrase.is_empty() {
            return None;
        }
        let expected = (line.len().saturating_sub(phrase.len()) as f64 * head_share).round() as usize;
        line.windows(phrase.len()).enumerate()
            .filter(|(_, window)| *window == phrase)
            .min_by_key(|(index, _)| index.abs_diff(expected))
            .map(|(index, _)| index)
    };
    if let Some(start) = locate(&written, &heard) {
        for i in 0..heard.len() {
            link(written_spans[start + i].clone(), heard_spans[i].clone());
        }
    } else if let Some(start) = locate(&authored, &recognized) {
        // Rechecking only "twenty" of "twenty five" changes the numeric
        // value, but the original word still has an exact position.
        link(start..start + recognized.len(), 0..recognized.len());
    } else {
        let matches = |left: &[String], right: &[String]| {
            let (mut a, mut b) = (0usize, 0usize);
            crate::audio::qc::word_diff(left, right).into_iter().filter_map(move |edit| {
                let pair = (a, b);
                a += usize::from(edit.expected.is_some());
                b += usize::from(edit.heard.is_some());
                (edit.op == "same").then_some(pair)
            })
        };
        // A rechecked fragment of a number can have a different numeric
        // value. Recover its literal words only between aligned anchors.
        let normalized = written != authored || heard != recognized;
        let (mut left, mut right) = (0, 0);
        let anchors = matches(&written, &heard)
            .map(|(a, b)| (written_spans[a].clone(), heard_spans[b].clone()))
            .chain(std::iter::once((authored.len()..authored.len(), recognized.len()..recognized.len())));
        for (a, b) in anchors {
            if normalized && left < a.start && right < b.start {
                for (i, j) in matches(&authored[left..a.start], &recognized[right..b.start]) {
                    link(left + i..left + i + 1, right + j..right + j + 1);
                }
            }
            left = a.end;
            right = b.end;
            if !a.is_empty() {
                link(a, b);
            }
        }
    }
    Ok(retained.iter().map(|&i| std::mem::take(&mut positions[i])).collect())
}

fn part_player(title: &str, file: &str, mut blocks: Vec<Value>, clipped: &[Option<&[Vec<usize>]>]) -> Result<String, String> {
    let mut overlap = false;
    for (block, &positions) in blocks.iter_mut().zip(clipped) {
        let continuation = block["continuation"] == true;
        if !continuation && positions.is_none() {
            continue;
        }
        overlap = true;
        let words = block["words"].as_array().ok_or("missing timed words")?;
        let mut highlights: Vec<Value> = Vec::new();
        if let Some(positions) = positions {
            for (word, indices) in words.iter().zip(positions) {
                for &index in indices {
                    if highlights.len() <= index {
                        highlights.resize(index + 1, Value::Null);
                    }
                    if highlights[index].is_null() {
                        highlights[index] = json!([word["start"], word["end"]]);
                    } else {
                        highlights[index][1] = word["end"].clone();
                    }
                }
            }
        } else {
            let mut tokens = Vec::new();
            for word in words {
                let text = word["word"].as_str().ok_or("missing timed word")?;
                for token in text.split_whitespace() {
                    tokens.push(token);
                    highlights.push(json!([word["start"], word["end"]]));
                }
            }
            block["text"] = json!(tokens.join(" "));
        }
        block["highlights"] = json!(highlights);
    }
    let mut html = crate::speech::read_along::player_html(title, file, &Value::Array(blocks));
    if overlap {
        // Leave scrolling to the owning line. Continuations can light up simultaneously
        // but must not displace it from the shared player's single active-line slot.
        let end = html.rfind("</body>").ok_or("missing player body")?;
        html.insert_str(end, r#"<script>
{
  const tails = [];
  for (let i = lines.length - 1; i >= 0; i--) {
    const line = lines[i];
    if (!line.b.highlights) continue;
    if (line.b.continuation) lines.splice(i, 1);
    line.times = [];
    tails.push(line);
  }
  function highlightTails() {
    const t = audio.currentTime;
    for (const line of tails) {
      const active = t >= line.b.start && t < line.b.end;
      if (line.b.continuation) line.p.classList.toggle("lit", active);
      line.b.highlights.forEach((range, i) => {
        if (!range) return;
        const [start, end] = range;
        line.words[i].classList.toggle("on", active && t >= start && t < end);
      });
    }
    requestAnimationFrame(highlightTails);
  }
  requestAnimationFrame(highlightTails);
}
</script>
"#);
    }
    Ok(html)
}

fn srt_time(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// Synced text in LRC: a line per block at its start, word by word (enhanced LRC `<mm:ss.xx>`) where its take was timed.
#[cfg(test)]
fn lrc(timed: &[(f64, f64, String, String, Vec<(String, f64, f64)>)]) -> String {
    lrc_lines(timed.iter())
}

fn lrc_lines<'a>(timed: impl Iterator<Item = &'a (f64, f64, String, String, Vec<(String, f64, f64)>)>) -> String {
    let at = |s: f64| {
        let cs = (s.max(0.0) * 100.0).round() as u64;
        format!("{:02}:{:02}.{:02}", cs / 6000, cs / 100 % 60, cs % 100)
    };
    timed
        .map(|(a, _, _, text, words)| {
            if words.is_empty() {
                format!("[{}]{}", at(*a), text.replace('\n', " "))
            } else {
                let synced = words.iter().map(|(word, s, _)| {
                    format!("<{}>{word}", at(*s))
                }).collect::<Vec<_>>().join(" ");
                format!("[{}]{synced}", at(*a))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
fn srt(cues: &[(f64, f64, String, String)]) -> String {
    let frames = cues.iter().map(|cue| export_sample(cue.1)).max().unwrap_or(0);
    part_srt(cues, |time| time, frames).unwrap()
}

// SRT/VTT use milliseconds, ASS uses centiseconds. Only quantize the
// subtitle copy; reserve a full tick even for the last cue in the part.
fn subtitle_interval(start: f64, end: f64, frames: usize, ticks: usize) -> Result<(f64, f64), String> {
    let step = SR as usize / ticks;
    let limit = frames / step;
    if limit == 0 {
        let ms = 1000 / ticks;
        return Err(match crate::i18n::language().language.as_str() {
            "ru" => format!("Часть короче минимального интервала субтитров ({ms} мс)"),
            "es" => format!("La parte es más corta que el intervalo mínimo de subtítulos ({ms} ms)"),
            "fr" => format!("La partie est plus courte que la durée minimale d’un sous-titre ({ms} ms)"),
            "pt" => format!("A parte é mais curta que o intervalo mínimo das legendas ({ms} ms)"),
            "zh" => format!("分段时长短于字幕的最小时间间隔（{ms} 毫秒）"),
            "tr" => format!("Bölüm en kısa altyazı süresinden ({ms} ms) daha kısa"),
            _ => format!("Part is shorter than the minimum subtitle interval ({ms} ms)"),
        });
    }
    let nearest = |frame: usize| ((frame + step / 2) / step).min(limit);
    let (start, end) = (export_sample(start), export_sample(end));
    let (mut first, mut last) = (nearest(start), nearest(end));
    if first >= last {
        // Use the tick containing the cue, not one after the interruption.
        first = ((start + end) / (2 * step)).min(limit - 1);
        last = first + 1;
    }
    Ok((first as f64 / ticks as f64, last as f64 / ticks as f64))
}

fn part_srt(cues: &[(f64, f64, String, String)], local: impl Fn(f64) -> f64, frames: usize) -> Result<String, String> {
    let many = cues.iter().map(|c| &c.2).collect::<std::collections::BTreeSet<_>>().len() > 1;
    let lines = cues.iter()
        .enumerate()
        .map(|(i, (a, z, who, text))| {
            let next = cues.get(i + 1).map(|c| c.0);
            let z = match next {
                Some(n) if *a < n && n < *z && export_sample(*z - n) <= export_sample(SUBTITLE_OVERLAP_TRIM) => n,
                _ => *z,
            };
            let line = if many { format!("{who}: {text}") } else { text.clone() };
            let (start, end) = subtitle_interval(local(*a), local(z), frames, 1000)?;
            Ok(format!("{}\n{} --> {}\n{line}\n", i + 1, srt_time(start), srt_time(end)))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(lines.join("\n"))
}

/// Перекрытие соседних субтитров не длиннее этого — следствие сдвига реплики в паузу, а не перебивания: конец
/// предыдущей подрезается до начала следующей, чтобы плеер не показывал две строки.
const SUBTITLE_OVERLAP_TRIM: f64 = 0.5;

/// A file name by a template: each `{key}` takes its value, the result made safe for file systems as `file_stem`.
pub fn fill_name(template: &str, values: &[(&str, &str)]) -> String {
    fill_export_name(template, values, "")
}

fn fill_export_name(template: &str, values: &[(&str, &str)], suffix: &str) -> String {
    let sequence = values.iter().find(|(key, _)| *key == "n")
        .and_then(|(_, value)| value.parse::<usize>().ok());
    // Shorten descriptions, not the ordinal or part label, even if the template
    // puts them last. Share the remaining space between project and chapter.
    let mut pieces = Vec::new();
    let mut push = |value: &str, fixed: bool| {
        if !value.is_empty() {
            let text: String = value.chars().take(100).collect();
            pieces.push((text.chars().count(), text, fixed));
        }
    };
    let mut rest = template;
    while let Some((head, tail)) = rest.split_once('{') {
        let Some((key, next)) = tail.split_once('}') else { break };
        push(head, false);
        if let Some((_, value)) = values.iter().find(|(name, _)| *name == key) {
            push(value, key == "n");
        } else if let Some((width, number)) = sequence_width(key).zip(sequence) {
            push(&format!("{number:0width$}"), true);
        } else {
            push(&format!("{{{key}}}"), false);
        }
        rest = next;
    }
    push(rest, false);
    push(suffix, true);
    let budget = EXPORT_COMPONENT_BYTES - ".flac.recipe.json".len() - format!(" ({})", usize::MAX).len();
    let mut chars = pieces.iter().map(|p| p.0).sum::<usize>();
    let mut bytes = pieces.iter().map(|p| p.1.len()).sum::<usize>();
    while chars > 100 || bytes > budget {
        let Some((length, text, _)) = pieces.iter_mut().filter(|p| !p.2 && p.0 > 0)
            .max_by_key(|p| if bytes > budget { p.1.len() } else { p.0 }) else { break };
        if let Some(ch) = text.pop() {
            *length -= 1;
            chars -= 1;
            bytes -= ch.len_utf8();
        }
    }
    let filled = pieces.into_iter().map(|(_, piece, _)| piece).collect::<String>();
    file_stem(&filled, None)
}

/// Имя файла экспорта по проекту и главе: без символов, которых не любят файловые системы.
pub fn file_stem(project: &str, chapter: Option<&str>) -> String {
    let raw = match chapter.filter(|c| !c.trim().is_empty()) {
        Some(c) => format!("{project} - {c}"),
        None => project.to_string(),
    };
    let clean: String = raw.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { ' ' } else { c }).collect();
    let mut clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    // Desktop save/reveal reject any "..", including inside a basename.
    let mut previous_dot = false;
    clean.retain(|c| {
        let keep = c != '.' || !previous_dot;
        previous_dot = c == '.';
        keep
    });
    let clean: String = clean.chars().take(100).collect();
    let clean = clean.trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        "speech".into()
    } else if crate::speech::naming::is_windows_reserved_name(clean) || clean.starts_with("@export-") {
        format!("_{clean}")
    } else {
        clean.to_string()
    }
}

#[cfg(test)]
mod export {
    use super::*;
    use crate::audio::wavio::{read_mono_f32, write_mono_f32};
    use std::fs;

    pub(super) const PCM: ExportCodec = ExportCodec {
        frame_slack: codec_frame_slack,
        decode: |src, _, _| read_mono_f32(src),
        encode: |audio, target, _, _, _, _| write_mono_f32(target, audio, SR),
        mix_tracks: |_, _, _, _, _, _, _| panic!("unexpected auxiliary track"),
        encode_stem: |samples| {
            let mut bytes = float_stem_header(samples.len() as u64);
            for value in samples {
                bytes.extend(value.to_le_bytes());
                bytes.extend(value.to_le_bytes());
            }
            Ok(bytes)
        },
    };

    const ATOMIC_PCM: ExportCodec = ExportCodec {
        encode: |audio, target, work, _, _, _| encode_staged(target, work, |short| {
            dub_core::atomic::write_with(short, |tmp| {
                assert_eq!(tmp.extension(), target.extension());
                assert!(tmp.file_name().unwrap().as_encoded_bytes().len() <= EXPORT_COMPONENT_BYTES);
                assert!(tmp.file_name().unwrap().to_string_lossy().contains(".dubtmp-"));
                write_mono_f32(tmp, audio, SR)
            })
        }),
        ..PCM
    };

    // The two synthetic encoders below simulate a format with up to one 100 ms trailing packet.
    const TEST_PACKET: usize = SR as usize / 10;
    const PACKET_PCM: ExportCodec = ExportCodec { frame_slack: |_| (0, TEST_PACKET), ..PCM };

    pub(super) fn options() -> ExportOpts {
        ExportOpts { format: "wav".into(), chapter: None, per_block: false, part_minutes: None, per_chapter: false,
            stems: false, allow_duration: false, allow_unvoiced: false, quality: Default::default() }
    }

    pub(super) fn book(root: &Path, script: &str, pending: &[usize]) -> (SpeechPaths, String, SpeechProject) {
        let p = SpeechPaths { repo_root: root.into(), workspace: root.join("ws"), voices_dir: root.join("voices"), models_root: root.join("models") };
        let pid = sp::new_id();
        let mut project = sp::from_marked_text("Book", script, "N");
        project.settings.loudness = "off".into();
        project.settings.tidy_pauses = false;
        project.settings.level_pieces = false;
        project.settings.breaths = false;
        project.settings.room_tone = false;
        project.settings.continuation = false;
        project.settings.pause_same_ms = 0;
        let keys = keys_checked(&p, &project).unwrap();
        let dir = takes_dir(&p, &pid);
        fs::create_dir_all(&dir).unwrap();
        for (i, b) in project.chapters.iter_mut().flat_map(|c| &mut c.blocks).enumerate() {
            if pending.contains(&i) {
                continue;
            }
            let file = format!("{}.wav", b.id);
            let gain = if i % 2 == 0 { 0.04 } else { 0.7 };
            let samples: Vec<_> = (0..SR).map(|n| gain * (n as f32 * 0.12).sin()).collect();
            write_mono_f32(&dir.join(&file), &samples, SR).unwrap();
            let bytes = fs::metadata(dir.join(&file)).unwrap().len();
            b.active = Some(1);
            b.takes.push(Take { n: 1, file, bytes, key: keys[&b.id].clone(), duration: 1.0, text: b.text.clone(),
                qc: Some(crate::audio::qc::Check { timed: vec![(b.text.clone(), 0.1, 0.5)], ..Default::default() }),
                ..Default::default() });
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        (p, pid, project)
    }

    fn sidecar(output: &Value, key: &str) -> String {
        let file = Path::new(output["path"].as_str().unwrap());
        fs::read_to_string(file.parent().unwrap().join(output[key].as_str().unwrap())).unwrap()
    }

    fn player_data(html: &str) -> Value {
        let raw = html.split_once(r#"<script type="application/json" id="data">"#).unwrap().1.split_once("</script>").unwrap().0;
        serde_json::from_str(raw).unwrap()
    }

    fn place_book(p: &SpeechPaths, pid: &str, project: &mut SpeechProject, starts: &[f64]) {
        project.settings.timeline = true;
        assert_eq!(project.blocks().count(), starts.len());
        for (block, &start) in project.chapters.iter_mut().flat_map(|c| &mut c.blocks).zip(starts) {
            block.start = Some(start);
            block.end = Some(start + 1.0);
        }
        let keys = keys_checked(p, project).unwrap();
        for block in project.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
            block.takes[0].key = keys[&block.id].clone();
        }
        crate::speech::save(&p.workspace, pid, project).unwrap();
    }

    #[test]
    fn synthetic_book_skips_unvoiced() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro\nPending.\n\nUnspoken.\n# Intro\nHello.\n\nGoodbye.", &[0, 1]);
        let second = &project.chapters[1];
        assert_ne!(project.chapters[0].id, second.id);
        assert_eq!(export_check(&p, &pid, &project).len(), 2);
        assert!(export_with(&p, &pid, &options(), &|_| panic!("not ready"), &PCM).is_err());
        for acx in [false, true] {
            project.settings.loudness = if acx { "acx" } else { "off" }.into();
            project.settings.export_name = "{n3} {chapter}".into();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            for whole in [true, false] {
                let opts = ExportOpts { chapter: (!whole).then(|| second.id.clone()), allow_unvoiced: whole, ..options() };
                let output = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
                assert_eq!(output["skipped"], if whole { 2 } else { 0 });
                assert_eq!(output["chapter_number"], 2);
                assert_eq!(output["chapter_title"], "Intro");
                let html = sidecar(&output, "player");
                assert!(html.contains("<title>02 Intro</title>"));
                assert!(html.contains("<h1>02 Intro</h1>"));
                assert!(output["file"].as_str().unwrap().starts_with("002 Intro"));
                let head = if acx { 0.8 } else { 0.0 };
                assert_eq!(output["marks"].as_array().unwrap().len(), 2);
                assert_eq!(output["marks"][0]["block"], second.blocks[0].id);
                assert_eq!(output["marks"][1]["block"], second.blocks[1].id);
                assert_eq!(output["marks"][0]["start"], head);
                assert_eq!(output["marks"][1]["start"], head + 1.0);
                let subs = sidecar(&output, "subtitles");
                assert_eq!(subs.matches("-->").count(), 2);
                assert_eq!(subs.matches("Hello.").count(), 1);
                assert_eq!(subs.matches("Goodbye.").count(), 1);
                assert!(!subs.contains("Pending") && !subs.contains("Unspoken"));
                let (samples, _) = read_mono_f32(Path::new(output["path"].as_str().unwrap())).unwrap();
                assert_eq!(samples.len(), if acx { 115200 } else { 48000 });
                if acx {
                    assert!(subs.contains("00:00:00,800 -->"));
                    assert_eq!(output["acx"]["passed"], true);
                } else {
                    for (i, block) in second.blocks.iter().enumerate() {
                        let audio = read_mono_f32(&takes_dir(&p, &pid).join(&block.takes[0].file)).unwrap().0;
                        assert_eq!(&samples[i * SR as usize..(i + 1) * SR as usize], audio.as_slice());
                    }
                }
            }
        }
        let (p, pid, project) = book(root.path(), "# Intro\nStart.\n\nOmitted.\n\nEnd.", &[1]);
        let output = export_with(&p, &pid, &ExportOpts { allow_unvoiced: true, ..options() }, &|_| {}, &PCM).unwrap();
        let blocks = &project.chapters[0].blocks;
        assert_eq!(output["skipped"], 1);
        assert_eq!(output["duration"], 2.0);
        assert_eq!(output["marks"], json!([
            {"block":blocks[0].id,"start":0.0,"end":1.0}, {"block":blocks[2].id,"start":1.0,"end":2.0}
        ]));
        assert!(!sidecar(&output, "subtitles").contains("Omitted"));
    }

    #[test]
    #[cfg(any(windows, unix))]
    fn only_a_missing_take_is_skippable_in_preflight_and_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, project) = book(root.path(), "# A\nOther.\n# B\nLocked.\n\nReady.", &[]);
        let chapter = &project.chapters[1];
        let block = &chapter.blocks[0];
        let src = takes_dir(&p, &pid).join(&block.takes[0].file);
        let opts = ExportOpts { chapter: Some(chapter.id.clone()), allow_unvoiced: true, ..options() };
        let check = |chapter: Option<&str>| export_selection(&p, &pid, &project, chapter).map(|(_, problems)| problems);
        assert!(check(Some(&chapter.id)).unwrap().is_empty());
        #[cfg(windows)]
        let lock = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::File::options().read(true).share_mode(0).open(&src).unwrap()
        };
        #[cfg(unix)]
        {
            fs::remove_file(&src).unwrap();
            std::os::unix::fs::symlink(src.file_name().unwrap(), &src).unwrap();
        }
        let failure = check(Some(&chapter.id)).unwrap_err();
        assert_eq!(check(None).unwrap_err(), failure);
        assert!(check(Some(&project.chapters[0].id)).unwrap().is_empty());
        let error = export_with(&p, &pid, &opts, &|_| panic!("inaccessible take reached rendering"), &PCM).unwrap_err();
        assert!(error.contains(&block.takes[0].file));
        assert_eq!(failure, error);
        #[cfg(windows)]
        drop(lock);
        fs::remove_file(&src).unwrap();
        assert_eq!(check(Some(&chapter.id)).unwrap(), vec![json!({"block": block.id, "state": "missing"})]);
        let output = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
        assert_eq!(output["skipped"], 1);
        assert_eq!(output["marks"][0]["block"], chapter.blocks[1].id);
    }

    #[test]
    fn changed_source_stops_publication_even_with_a_private_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro\nPending.\n# Intro\nOriginal.", &[0]);
        let chapter = project.chapters[1].id.clone();
        let b = &mut project.chapters[1].blocks[0];
        let src = takes_dir(&p, &pid).join(&b.takes[0].file);
        let original = read_mono_f32(&src).unwrap().0;
        let changed = vec![0.0; original.len()];
        let second = Take { n: 2, file: "second.wav".into(), ..b.takes[0].clone() };
        write_mono_f32(&takes_dir(&p, &pid).join(&second.file), &changed, SR).unwrap();
        b.takes.push(second);
        b.active = Some(2);
        let opts = ExportOpts { chapter: Some(chapter), ..options() };
        let error = export_with(&p, &pid, &opts, &|ev| {
            if ev["pct"] == 0 {
                write_mono_f32(&src, &changed, SR).unwrap();
                crate::speech::save(&p.workspace, &pid, &project).unwrap();
            }
        }, &PCM).unwrap_err();
        assert!(error.contains("source changed"), "{error}");
        assert!(!p.workspace.join(&pid).join("exports/02 Book - Intro.wav").exists());
        assert_eq!(read_mono_f32(&src).unwrap().0, changed);
        fs::write(takes_dir(&p, &pid).join("second.wav"), b"modified").unwrap();
        for allow_duration in [true, false] {
            for allow_unvoiced in [true, false] {
                let options = ExportOpts { chapter: opts.chapter.clone(), allow_duration, allow_unvoiced, ..options() };
                assert!(export(&p, &pid, &options, &|_| panic!("modified")).is_err());
            }
        }
    }

    #[test]
    fn acx_parts_use_their_own_file_clock_and_decoded_signal() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro.part\nFirst.\n# Intro\nSecond.\n# Intro\nThird.\n# intro\nFourth.", &[]);
        project.settings.loudness = "acx".into();
        project.settings.export_name = "{chapter}".into();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let opts = ExportOpts { per_chapter: true, ..options() };
        let codec = ExportCodec {
            encode: |audio, target, _, _, _, meta| {
                let mut pcm = audio.to_vec();
                if target.ends_with("Intro (2).wav") {
                    pcm.iter_mut().for_each(|s| *s *= 0.1);
                    pcm.extend_from_within(..TEST_PACKET);
                }
                let expected = match target.file_name().unwrap().to_str().unwrap() {
                    "Intro.part.wav" => "01 Intro.part",
                    "Intro.wav" => "02 Intro",
                    "Intro (2).wav" => "03 Intro",
                    "intro (3).wav" => "04 intro",
                    other => panic!("unexpected file {other}"),
                };
                assert_eq!(meta.title, expected);
                write_mono_f32(target, &pcm, SR)
            },
            ..PACKET_PCM
        };
        let output = export_with(&p, &pid, &opts, &|_| {}, &codec).unwrap();
        assert!(output["acx"].is_null());
        let parts = output["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 4);
        for (k, name) in ["Intro.part", "Intro", "Intro (2)", "intro (3)"].iter().enumerate() {
            let part = &parts[k];
            let global = output["marks"][k]["start"].as_f64().unwrap();
            assert!((global - [0.8, 6.6, 12.4, 18.3][k]).abs() < 1e-6);
            assert_eq!(part["file"], format!("{name}.wav"));
            assert_eq!(part["chapter_number"], k + 1);
            let title = format!("{:02} {}", k + 1, project.chapters[k].title);
            let html = sidecar(part, "player");
            assert!(html.contains(&format!("<title>{title}</title>")));
            assert!(html.contains(&format!("<h1>{title}</h1>")));
            assert_eq!(part["acx"]["passed"], k != 2, "{part}");
            assert_eq!(part["duration"], [5.8, 5.8, 5.9, 3.8][k]);
            assert_eq!(part["marks"].as_array().unwrap().len(), 1);
            assert_eq!(part["marks"][0]["start"], 0.8);
            assert!(sidecar(part, "subtitles").starts_with("1\n00:00:00,800 -->"));
            assert!(sidecar(part, "table").contains("00:00:00.800"));
            let timings: Value = serde_json::from_str(&sidecar(part, "timings")).unwrap();
            assert!((timings["blocks"][0]["words"][0]["start"].as_f64().unwrap() - 0.9).abs() < 1e-6);
            let recipe: Value = serde_json::from_str(&sidecar(part, "recipe")).unwrap();
            assert_eq!(recipe["blocks"][0]["start"], 0.8);
            assert_eq!(recipe["blocks"][0]["block"], project.chapters[k].blocks[0].id);
        }
        for index in [0, 2, 3] {
            let block = &mut project.chapters[index].blocks[0];
            block.active = None;
            block.takes.clear();
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        assert!(export_with(&p, &pid, &opts, &|_| panic!("unvoiced chapters"), &PCM).is_err());
        let partial = ExportOpts { allow_unvoiced: true, ..opts };
        let second = export_with(&p, &pid, &partial, &|_| {}, &PCM).unwrap();
        assert_eq!(second["skipped"], 3);
        assert_eq!(second["chapter_number"], 2);
        assert_eq!(second["file"], "Intro (4).wav");
        assert!(sidecar(&second, "subtitles").starts_with("1\n00:00:00,800 -->"));
        assert_eq!(second["acx"]["passed"], true);
        project.settings.timeline = true;
        project.chapters[1].blocks[0].start = Some(0.5);
        project.chapters[1].blocks[0].end = Some(1.5);
        let keys = keys_checked(&p, &project).unwrap();
        let b = &mut project.chapters[1].blocks[0];
        b.takes[0].key = keys[&b.id].clone();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let single = ExportOpts { chapter: Some(project.chapters[1].id.clone()), ..options() };
        let output = export_with(&p, &pid, &single, &|_| {}, &PCM).unwrap();
        assert_eq!(output["chapter_number"], 2);
        assert_eq!(output["marks"][0]["start"], 1.3);
        assert!(sidecar(&output, "subtitles").contains("00:00:01,300 -->"));
    }

    #[test]
    fn verification_reads_native_float_samples_below_pcm16_precision() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("quiet.wav");
        let samples = [1.0e-6_f32, -2.0e-6, 0.0, 0.125];
        write_mono_f32(&file, &samples, 44_100).unwrap();
        let (decoded, rate) = decode_export(&file, root.path(), None).unwrap();
        assert_eq!(rate, 44_100);
        assert_eq!(decoded, samples);
    }

    #[test]
    fn acx_stems_follow_uncapped_speech_gain_and_limiter_in_either_order() {
        let size = SR as usize;
        let head = (crate::speech::acx::HEAD * SR as f64) as usize;
        for levels in [[0.2_f32, 0.00002], [0.00002, 0.2]] {
            let mut left = Vec::new();
            let mut right = Vec::new();
            for level in levels {
                for i in 0..size {
                    let wave = (i as f32 * 0.06).sin();
                    let impulse = if i == size / 2 { 20.0 } else { 0.0 };
                    left.push(level * (wave + impulse));
                    right.push(level * if i < 100 { -wave } else { wave * 0.5 });
                }
            }
            let mix: Vec<_> = left.iter().zip(&right).map(|(a, b)| a + b).collect();
            let mut stems = std::collections::BTreeMap::from([("A".into(), left), ("B".into(), right)]);
            for (part, level) in levels.into_iter().enumerate() {
                let from = part * size;
                let source = &mix[from..from + size];
                let mastered = master_part(source, from, &mut stems, "mp3").unwrap();
                let mut reference = source.to_vec();
                crate::speech::acx::master(&mut reference, SR, -4.0).unwrap();
                assert_eq!(mastered, reference);
                let speech = &mastered[head..head + size];
                let gain = |i: usize| speech[i] / source[i];
                assert!(gain(size / 2) < gain(1500) * 0.5);
                if level < 1e-4 {
                    assert!(gain(1500) > 100.0);
                }
                for (i, sample) in speech.iter().enumerate() {
                    let sum = stems["A"][from + i] + stems["B"][from + i];
                    if source[i] == 0.0 {
                        assert_eq!(sum, 0.0);
                    } else if sum.abs() > 1.1e-5 {
                        assert!((sum - sample).abs() < 1e-6, "{part}: {i}: {sum} vs {sample}");
                    }
                }
                assert!(speech[..100].iter().any(|s| *s != 0.0));
            }
        }
    }

    #[test]
    fn acx_zip_preserves_cancelling_stems_and_the_following_chapter_at_unity() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nFirst.\n\nSecond.\n# Two\nThird.\n# Three\nLast.", &[]);
        project.settings.loudness = "acx".into();
        project.settings.timeline = true;
        for (i, block) in project.chapters.iter_mut().flat_map(|c| &mut c.blocks).enumerate() {
            block.speaker = if i == 1 { "B" } else { "A" }.into();
            let start = i.saturating_sub(1) as f64;
            block.start = Some(start);
            block.end = Some(start + 1.0);
            let gain = [0.5f32, -0.49, 0.2, 0.3][i];
            let samples: Vec<_> = (0..SR).map(|n| gain * (n as f32 * 0.12).sin()).collect();
            write_mono_f32(&takes_dir(&p, &pid).join(&block.takes[0].file), &samples, SR).unwrap();
        }
        let keys = keys_checked(&p, &project).unwrap();
        for b in project.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
            b.takes[0].key = keys[&b.id].clone();
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let opts = ExportOpts { per_chapter: true, stems: true, ..options() };
        let _language = crate::i18n::test_language("en");
        let expected_zip = format!("Book - {}.zip", t!("speech-by-speaker"));
        let output = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
        assert_eq!(output["stems"], expected_zip);
        let exports = p.workspace.join(&pid).join("exports");
        let flac = exports.join(output["stems"].as_str().unwrap());
        let mut archive = zip::ZipArchive::new(fs::File::open(flac).unwrap()).unwrap();
        assert_eq!(archive.len(), 2);
        // The PCM codec keeps the production archive names but lets us inspect
        // the actual fitted samples passed to the integer encoder.
        let mut fitted = Vec::new();
        for name in ["01 A.flac", "02 B.flac"] {
            let mut reader = hound::WavReader::new(archive.by_name(name).unwrap()).unwrap();
            assert_eq!(reader.spec().channels, 2);
            assert_eq!(reader.spec().sample_rate, SR);
            let pcm = reader.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap();
            assert!(pcm.chunks_exact(2).all(|pair| pair[0] == pair[1] && pair[0].abs() < 1.0));
            fitted.push(pcm.into_iter().step_by(2).collect::<Vec<_>>());
        }
        let manifest = fs::read_to_string(exports.join(output["manifest"].as_str().unwrap())).unwrap();
        for key in ["stems", "stems_float"] {
            assert!(manifest.lines().any(|line| line.ends_with(output[key].as_str().unwrap())));
        }
        let path = exports.join(output["stems_float"].as_str().unwrap());
        let mut archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
        assert_eq!(archive.len(), 2);
        let mut tracks = Vec::new();
        for name in ["01 A.wav", "02 B.wav"] {
            let mut entry = archive.by_name(name).unwrap();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
            let mut reader = hound::WavReader::new(std::io::Cursor::new(bytes)).unwrap();
            assert_eq!(reader.spec().channels, 2);
            assert_eq!(reader.spec().sample_rate, SR);
            let pcm = reader.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap();
            assert!(pcm.chunks_exact(2).all(|pair| pair[0] == pair[1]));
            assert!(pcm.iter().any(|v| v.abs() > 1.0));
            tracks.push(pcm.into_iter().step_by(2).collect::<Vec<_>>());
        }
        let mut offset = 0;
        let head = (crate::speech::acx::HEAD * SR as f64) as usize;
        for part in output["parts"].as_array().unwrap() {
            let (mix, _) = read_mono_f32(Path::new(part["path"].as_str().unwrap())).unwrap();
            for track in &tracks {
                assert!(track[offset..offset + head].iter().all(|&s| s == 0.0));
                assert!(track[offset + head + SR as usize..offset + mix.len()].iter().all(|&s| s == 0.0));
            }
            let mut compared = 0;
            for i in head..head + SR as usize {
                let sum = tracks[0][offset + i] + tracks[1][offset + i];
                if sum.abs() > 2e-5 {
                    assert!((sum - mix[i]).abs() < 1e-5, "frame {i}: {sum} vs {}", mix[i]);
                    compared += 1;
                }
            }
            assert!(compared > SR / 2);
            offset += mix.len();
        }
        assert!(tracks.iter().all(|t| t.len() == offset));
        assert!(fitted.iter().all(|t| t.len() == offset));
        for i in 0..offset {
            let before = tracks[0][i] + tracks[1][i];
            let after = fitted[0][i] + fitted[1][i];
            assert!((before - after).abs() < 1e-5, "frame {i}: {before} vs {after}");
            if tracks.iter().all(|track| track[i].abs() < 1.0) {
                assert_eq!((fitted[0][i], fitted[1][i]), (tracks[0][i], tracks[1][i]));
            }
        }

        // One extra 44.1 kHz frame per part is just over half a stem frame. Rounding
        // each part separately would put chapter three and the end one frame late.
        let fractional = ExportCodec {
            encode: |audio, target, _, _, _, _| {
                let frames = audio.len() * 44_100 / SR as usize;
                let pcm: Vec<_> = (0..=frames).map(|i| audio[(i * SR as usize / 44_100).min(audio.len() - 1)]).collect();
                write_mono_f32(target, &pcm, 44_100)
            },
            frame_slack: |_| (0, 1),
            ..PCM
        };
        let output = export_with(&p, &pid, &opts, &|_| {}, &fractional).unwrap();
        let path = p.workspace.join(&pid).join("exports").join(output["stems_float"].as_str().unwrap());
        let mut archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
        let mut reader = hound::WavReader::new(archive.by_name("01 A.wav").unwrap()).unwrap();
        let pcm = reader.samples::<f32>().step_by(2).collect::<Result<Vec<_>, _>>().unwrap();
        let at = |time: &Value| (time.as_f64().unwrap() * SR as f64).round() as usize;
        assert_eq!(pcm.len(), at(&output["duration"]));
        let last = at(&output["marks"][3]["start"]);
        assert_eq!(pcm[last], 0.0);
        assert!(pcm[last + 1].abs() > 0.001);
    }

    #[test]
    fn flac_range_fit_removes_only_cancellation_and_preserves_unrelated_samples() {
        let mut tracks = std::collections::BTreeMap::from([
            ("A".into(), vec![12.0, -1.3, 0.2, 0.0]),
            ("B".into(), vec![-11.5, 0.4, 0.0, 0.1]),
            ("C".into(), vec![0.0, 0.7, -0.1, 0.0]),
        ]);
        let original = tracks.clone();
        fit_cancelling_stems(&mut tracks);
        for i in 0..4 {
            assert!(tracks.values().all(|track| track[i].abs() < 1.0));
            let before = original.values().map(|track| track[i]).sum::<f32>();
            let after = tracks.values().map(|track| track[i]).sum::<f32>();
            assert!((before - after).abs() < 1e-6);
        }
        for (key, track) in &tracks {
            assert_eq!(&track[2..], &original[key][2..]);
        }
    }

    #[test]
    fn float_stems_beyond_riff_capacity_declare_the_full_frame_count() {
        let frames = 10 * 3600 * SR as u64;
        let header = float_stem_header(frames);
        assert_eq!(&header[..4], b"RF64");
        assert_eq!(&header[8..16], b"WAVEds64");
        assert_eq!(&header[20..28], &(frames * 8 + header.len() as u64 - 8).to_le_bytes());
        assert_eq!(&header[28..36], &(frames * 8).to_le_bytes());
        assert_eq!(&header[36..44], &frames.to_le_bytes());
        assert!(header.ends_with(b"data\xff\xff\xff\xff"));
    }

    #[test]
    fn acx_mp3_writes_gapless_metadata_to_each_seekable_part() {
        let root = tempfile::tempdir().unwrap();
        let pcm = root.path().join("master.f32le");
        for name in ["02 Intro (1).mp3", "02 Intro (2).mp3"] {
            let target = root.path().join(name);
            let command = acx_mp3_encoder(&pcm, &target);
            let args: Vec<_> = command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
            assert_eq!(command.get_args().last(), Some(target.as_os_str()));
            for pair in [["-c:a", "libmp3lame"], ["-write_xing", "1"], ["-b:a", "192k"], ["-ar", "44100"],
                ["-af", "pan=stereo|c0=c0|c1=c0"]] {
                assert!(args.windows(2).any(|args| args == pair), "{pair:?}");
            }
        }
    }

    #[test]
    fn verification_messages_preserve_the_file_and_measurements_in_every_language() {
        let mut messages = std::collections::HashSet::new();
        let path = Path::new("02 Intro.mp3");
        let segment = Path::new("part-00000007.wav");
        for language in crate::i18n::LANGUAGES {
            let message = frame_count_error(language, path, 89832, 44100, &(90000..=91023));
            for parameter in ["02 Intro.mp3", "89832", "44100", "90000", "91023"] {
                assert!(message.contains(parameter), "{message}");
            }
            assert!(messages.insert(message), "{language}");
            for unexpected in [false, true] {
                let message = pcm_segment_error(language, segment, unexpected);
                assert!(message.contains("part-00000007.wav") && message.contains("PCM"));
                assert!(messages.insert(message), "{language}");
            }
        }
    }

    #[test]
    fn verification_requires_the_full_padded_signal_and_a_clean_decode() {
        assert!(check_export_ffmpeg(Some(0), b"damaged frame").is_err());
        assert!(check_export_ffmpeg(Some(1), b"").is_err());
        assert!(check_export_ffmpeg(Some(0), b"").is_ok());
        let root = tempfile::tempdir().unwrap();
        let rate = 44_100;
        let padded = SR as usize + 1 + crate::speech::acx::padding(SR);
        let expected = (padded * rate as usize).div_ceil(SR as usize);
        let mut audio = vec![0.01_f32; expected];
        let measure = |name: &str, samples: &[f32]| {
            let file = root.path().join(name);
            write_mono_f32(&file, samples, rate).unwrap();
            verify_acx(&PCM, &file, root.path(), padded, None)
        };
        for file in ["book.wav", "book.mp3", "book.flac", "book.ogg", "book.m4a", "book.m4b"] {
            let (_, duration) = measure(file, &audio).unwrap();
            assert_eq!(duration, expected as f64 / rate as f64);
            let measured = expected - 1152;
            let error = measure(file, &audio[..measured]).unwrap_err();
            let range = decoded_frame_range(&PCM, Path::new(file), padded, rate);
            assert!(error.contains(file) && error.contains(&rate.to_string()) && error.contains(&measured.to_string()), "{error}");
            assert!(error.contains(&range.start().to_string()) && error.contains(&range.end().to_string()), "{error}");
            assert!(measure(file, &audio[..expected - rate as usize]).is_err());
        }
        audio.drain(50_000..51_152);
        assert!(measure("book.mp3", &audio).is_err());
        audio.resize(expected + 1023, 0.01);
        assert!(measure("book.m4a", &audio).is_ok());
        assert!(measure("book.wav", &audio).is_err());
        assert!(measure("book.mp3", &audio).is_err());
        audio.push(0.01);
        assert!(measure("book.m4b", &audio).is_err());
    }

    #[test]
    fn verification_joins_native_pcm_segments_without_restarting_the_clock() {
        let root = tempfile::tempdir().unwrap();
        let rate = 44_100_u32;
        let mut signal: Vec<_> = (0..rate).map(|i| (i as f32 * 0.05).sin() * 0.1).collect();
        crate::speech::acx::master(&mut signal, rate, -4.0).unwrap();
        let codec = ExportCodec {
            decode: |_, work, _| read_verification_segments(work),
            ..PCM
        };
        let chunks = signal.chunks(12_345);
        let count = chunks.len();
        for (i, chunk) in chunks.enumerate().rev() {
            let path = root.path().join(format!("part-{i:08}.wav"));
            crate::audio::wavio::write_dual_mono_f32(&path, chunk, rate).unwrap();
        }
        let (joined, sr) = read_verification_segments(root.path()).unwrap();
        assert_eq!(sr, rate);
        assert_eq!(joined, signal);
        let five_hours = 5 * 3600 * SR as usize + crate::speech::acx::padding(SR);
        let expected = decoded_frame_range(&codec, Path::new("chapter.mp3"), five_hours, rate);
        let frames = 60 * 300 * rate as u128 + crate::speech::acx::padding(rate) as u128;
        assert!(frames * 8 > u32::MAX as u128);
        assert_eq!(expected, frames..=frames);
        let (report, duration) = verify_acx(&codec, Path::new("chapter.mp3"), root.path(),
            SR as usize + crate::speech::acx::padding(SR), None).unwrap();
        assert_eq!(duration, 3.8);
        assert_eq!(report, crate::speech::acx::report(&signal, rate).unwrap());
        let middle = root.path().join(format!("part-{:08}.wav", count / 2));
        write_mono_f32(&middle, &[0.1], 48_000).unwrap();
        let invalid = read_verification_segments(root.path()).unwrap_err();
        assert!(invalid.contains(&middle.display().to_string()), "{invalid}");
        fs::remove_file(middle).unwrap();
        let unexpected = read_verification_segments(root.path()).unwrap_err();
        assert!(unexpected.contains(&format!("part-{:08}.wav", count / 2 + 1)), "{unexpected}");
    }

    #[test]
    fn acx_verification_preserves_mono_levels_and_dual_mono_channels() {
        let root = tempfile::tempdir().unwrap();
        let mono = root.path().join("mono.wav");
        let stereo = root.path().join("stereo.wav");
        for src in ["book.mp3", "book.flac"] {
            let command = verification_decoder(Path::new(src), root.path());
            assert!(command.get_args().any(|arg| arg == "-xerror"));
            assert!(command.get_args().any(|arg| arg == "explode"));
            assert!(command.get_args().any(|arg| arg == "pcm_f32le"));
            assert!(!command.get_args().any(|arg| arg == "-ac" || arg == "-ar" || arg == "-af"));
            let args: Vec<_> = command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
            assert!(args.windows(2).any(|pair| pair == ["-f", "segment"]));
            let seconds: u64 = args[args.iter().position(|arg| arg == "-segment_time").unwrap() + 1].parse().unwrap();
            assert!(seconds > 0 && seconds * 48_000 * 2 * 4 < u32::MAX as u64);
            assert!(5_u64 * 3600 * 44_100 * 2 * 4 > u32::MAX as u64);
        }
        let codec = ExportCodec { decode: decode_export, ..PCM };
        let rate = 44_100;
        let head = rate * 4 / 5;
        for gain in [1.0_f32, 1.3] {
            // The floor is below half a PCM16 step but above ACX's digital-zero threshold.
            let mut audio = vec![8.0e-6_f32; head + 4 * rate];
            for i in 0..2 * rate {
                let level = if i < rate / 20 { 0.60 } else { 0.24 };
                let phase = std::f64::consts::TAU * 440.0 * i as f64 / rate as f64;
                audio[head + i] = gain * level * phase.sin() as f32;
            }
            write_mono_f32(&mono, &audio, rate as u32).unwrap();
            crate::audio::wavio::write_dual_mono_f32(&stereo, &audio, rate as u32).unwrap();
            let measure = |path: &Path| verify_acx(&codec, path, root.path(),
                2 * SR as usize + crate::speech::acx::padding(SR), None).unwrap();
            let (single, duration) = measure(&mono);
            let (dual, dual_duration) = measure(&stereo);
            assert_eq!(duration, 4.8);
            assert_eq!(duration, dual_duration);
            assert_eq!(single.passed, gain == 1.0);
            assert_eq!(dual.passed, single.passed);
            assert_eq!(dual.checks.len(), single.checks.len());
            for (a, b) in single.checks.iter().zip(&dual.checks) {
                assert_eq!(a.name, b.name);
                assert!((a.value - b.value).abs() < 1e-6, "{}", a.name);
                assert_eq!(a.passed, b.passed);
                if matches!(a.name, "rms" | "peak") {
                    assert_eq!(a.passed, gain == 1.0, "{}: {}", a.name, a.value);
                }
                if a.name == "noise_floor" {
                    assert!(a.passed && (-103.0..-101.0).contains(&a.value));
                }
            }
        }
    }

    #[test]
    fn safe_dot_runs_are_reserved_with_their_sidecars_before_publication() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro.part\nFirst.\n# Intro..part\nSecond.\n# intro...PART\nThird.", &[]);
        project.settings.export_name = "{chapter}".into();
        project.settings.clip_name = "{n} {chapter}".into();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let dir = p.workspace.join(&pid).join("exports");
        fs::create_dir(&dir).unwrap();
        let previous = dir.join("INTRO.part (2).SRT");
        fs::write(&previous, b"previous").unwrap();
        let opts = ExportOpts { per_chapter: true, ..options() };
        let output = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
        for (i, stem) in ["Intro.part", "Intro.part (3)", "intro.PART (4)"].iter().enumerate() {
            let part = &output["parts"][i];
            assert_eq!(part["file"], format!("{stem}.wav"));
            assert_eq!(part["subtitles"], format!("{stem}.srt"));
            assert_eq!(part["recipe"], format!("{stem}.wav.recipe.json"));
            assert_eq!(part["chapter_title"], project.chapters[i].title);
            assert_eq!(part["chapter_number"], i + 1);
        }
        for entry in fs::read_dir(&dir).unwrap() {
            let name = entry.unwrap().file_name();
            assert!(crate::speech::naming::safe_file(name.to_str().unwrap()));
        }
        assert_eq!(fs::read(previous).unwrap(), b"previous");
        let opts = ExportOpts { per_block: true, ..options() };
        let clips = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
        assert_eq!(clips["files"], json!(["Book/001 Intro.part.wav", "Book/002 Intro.part.wav", "Book/003 intro.PART.wav"]));
        assert_eq!(file_stem("... .", None), "speech");
    }

    #[test]
    fn unicode_reservations_match_folder_copy_for_sidecars_chapters_and_clips() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Straße\nFirst.\n# STRASSE\nSecond.\n# Café\nThird.", &[]);
        project.settings.export_name = "{chapter}".into();
        project.settings.clip_name = "{chapter}".into();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let dir = p.workspace.join(&pid).join("exports");
        fs::create_dir(&dir).unwrap();
        let previous = dir.join("CAFE\u{301}.SRT");
        fs::write(&previous, b"previous").unwrap();
        let opts = ExportOpts { per_chapter: true, ..options() };
        let output = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
        assert_eq!(output["parts"][0]["file"], "Straße.wav");
        assert_eq!(output["parts"][1]["file"], "STRASSE (2).wav");
        assert_eq!(output["parts"][2]["file"], "Café (2).wav");
        assert_eq!(output["parts"][2]["subtitles"], "Café (2).srt");
        assert_eq!(fs::read(previous).unwrap(), b"previous");

        let _language = crate::i18n::test_language("en");
        let opts = ExportOpts { per_block: true, ..options() };
        let error = export_with(&p, &pid, &opts, &|_| panic!("duplicate clips must fail before rendering"), &PCM).unwrap_err();
        assert_eq!(error, t!("speech-name-template-same", template = project.settings.clip_name.clone(), count = 3_i64));
        assert!(!dir.join("Book").exists());
    }

    #[test]
    fn chapter_conflicts_localize_both_source_numbers_and_the_time() {
        let mut messages = std::collections::HashSet::new();
        for language in crate::i18n::LANGUAGES {
            let message = chapter_split_error(language, 17, 23, SR as usize / 4);
            assert!(message.contains("17") && message.contains("23") && message.contains("00:00:00,250"), "{message}");
            assert_eq!(message.contains("interleaved or simultaneous"), language == "en");
            assert!(messages.insert(message), "{language}");
        }
    }

    #[test]
    fn chapter_files_require_contiguous_cue_starts_not_project_order() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Alpha\nEarly.\n\nLate.\n# Beta\nEnd.\n\nMiddle.", &[]);
        let dir = p.workspace.join(&pid).join("exports");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("old.wav"), b"previous").unwrap();
        let opts = ExportOpts { per_chapter: true, ..options() };
        let no_encode = ExportCodec { encode: |_, _, _, _, _, _| panic!("invalid chapter intervals reached encoder"), ..PCM };
        for preset in ["off", "acx"] {
            project.settings.loudness = preset.into();
            for starts in [
                [0.0, 9.0, 10.0, 5.0],
                [5.0, 6.0, 5.0, 8.0],
                [0.0, 5.0, 5.0, 8.0],
                [0.0, 1.0, 0.0, 2.0],
            ] {
                place_book(&p, &pid, &mut project, &starts);
                let error = export_with(&p, &pid, &opts, &|_| {}, &no_encode).unwrap_err();
                assert!(error.contains("interleaved or simultaneous"), "{error}");
                assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
                assert_eq!(fs::read(dir.join("old.wav")).unwrap(), b"previous");
            }
        }

        // Whole chapters can move as units, and ties within one chapter are valid.
        place_book(&p, &pid, &mut project, &[4.0, 4.0, 2.0, 0.0]);
        let result = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
        let parts = result["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        for (part, chapter, order) in [(&parts[0], 1usize, [1usize, 0]), (&parts[1], 0, [0, 1])] {
            assert_eq!(part["chapter_number"], chapter + 1);
            let recipe: Value = serde_json::from_str(&sidecar(part, "recipe")).unwrap();
            for (i, index) in order.into_iter().enumerate() {
                let block = &project.chapters[chapter].blocks[index];
                assert_eq!(recipe["blocks"][i]["block"], block.id);
                assert_eq!(part["marks"][i]["block"], block.id);
                assert!(sidecar(part, "subtitles").contains(&block.text));
            }
        }
    }

    #[test]
    fn simultaneous_chapters_share_the_next_distinct_boundary_in_joined_files() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Alpha\nOne.\n# Beta\nTwo.\n# Gamma\nThree.", &[]);
        let codec = ExportCodec {
            encode: |audio, target, _, _, acx, meta| {
                let head = if acx { 0.8 } else { 0.0 };
                assert_eq!(meta.chapters.len(), 3);
                assert_eq!(meta.chapters[0], (head, head + 2.0, "Alpha".into()));
                assert_eq!(meta.chapters[1], (head, head + 2.0, "Beta".into()));
                assert_eq!(meta.chapters[2], (head + 2.0, head + 3.0, "Gamma".into()));
                write_mono_f32(target, audio, SR)
            },
            ..PCM
        };
        for (preset, fraction) in [("off", "000"), ("acx", "800")] {
            project.settings.loudness = preset.into();
            place_book(&p, &pid, &mut project, &[0.0, 0.0, 2.0]);
            let result = export_with(&p, &pid, &options(), &|_| {}, &codec).unwrap();
            assert_eq!(sidecar(&result, "chapters"), format!(
                "00:00:00.{fraction}\tAlpha\n00:00:00.{fraction}\tBeta\n00:00:02.{fraction}\tGamma\n"
            ));
            place_book(&p, &pid, &mut project, &[0.0, 0.0, 0.0]);
            let result = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
            assert_eq!(sidecar(&result, "chapters"), format!(
                "00:00:00.{fraction}\tAlpha\n00:00:00.{fraction}\tBeta\n00:00:00.{fraction}\tGamma\n"
            ));
        }
    }

    #[test]
    fn joined_csv_keeps_source_chapters_for_interleaved_and_simultaneous_cues() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Alpha\nEarly.\n\nLate.\n# Beta\nEnd.\n\nMiddle.", &[]);
        for starts in [[0.0, 9.0, 10.0, 5.0], [5.0, 9.0, 10.0, 5.0]] {
            place_book(&p, &pid, &mut project, &starts);
            let result = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
            let table = sidecar(&result, "table");
            let rows = csv::Reader::from_reader(table.as_bytes()).records().collect::<Result<Vec<_>, _>>().unwrap();
            assert_eq!(rows.len(), 4);
            for chapter in &project.chapters {
                for block in &chapter.blocks {
                    let row = rows.iter().find(|r| r.get(9) == Some(block.id.as_str())).unwrap();
                    assert_eq!(&row[3], chapter.title.as_str());
                    assert_eq!(&row[5], block.text.as_str());
                }
            }
        }
    }

    #[test]
    fn single_file_marks_follow_the_chronological_recipe_and_cues() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\nTen.\n\nZero.", &[]);
        for (preset, head) in [("off", 0.0), ("acx", 0.8)] {
            project.settings.loudness = preset.into();
            place_book(&p, &pid, &mut project, &[10.0, 0.0]);
            let output = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
            assert!(output["parts"].is_null());
            let recipe: Value = serde_json::from_str(&sidecar(&output, "recipe")).unwrap();
            let timings: Value = serde_json::from_str(&sidecar(&output, "timings")).unwrap();
            let table = sidecar(&output, "table");
            let rows = csv::Reader::from_reader(table.as_bytes()).records().collect::<Result<Vec<_>, _>>().unwrap();
            assert_eq!(output["marks"].as_array().unwrap().len(), 2);
            for (i, block) in project.chapters[0].blocks.iter().rev().enumerate() {
                let mark = &output["marks"][i];
                assert_eq!(mark["block"], block.id);
                assert_eq!(mark["start"], head + 10.0 * i as f64);
                assert_eq!(mark["block"], recipe["blocks"][i]["block"]);
                assert_eq!(mark["start"], recipe["blocks"][i]["start"]);
                assert_eq!(mark["start"], timings["blocks"][i]["start"]);
                assert_eq!(mark["end"], timings["blocks"][i]["end"]);
                assert_eq!(&rows[i][9], block.id.as_str());
            }
        }
    }

    #[test]
    fn auxiliary_clips_share_one_stem_in_the_archive_language() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\nFirst.", &[]);
        project.settings.loudness = "acx".into();
        let media = crate::speech::tracks::media_dir(&p.workspace, &pid);
        fs::create_dir_all(&media).unwrap();
        write_mono_f32(&media.join("pulse.wav"), &[0.0; 12000], SR).unwrap();
        project.tracks.push(sp::Track {
            id: sp::new_id(), name: "Pulse".into(),
            clips: [0.0, 0.5].map(|start| sp::TrackClip {
                id: sp::new_id(), file: "pulse.wav".into(), duration: 0.5, start, ..Default::default()
            }).into(),
            ..Default::default()
        });
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let expected_zip = format!("Book - {}.zip", t!("speech-by-speaker"));
        let prefix = t!("tracks-stem");
        let codec = ExportCodec {
            mix_tracks: |_, _, project, _, mix, _, stems| {
                let stems = stems.unwrap();
                let track = &project.tracks[0];
                assert_eq!(crate::i18n::language().to_string(), "ru");
                for _ in &track.clips {
                    let name = format!("{} {}", t!("tracks-stem"), track.name);
                    stems.entry(name).or_default().resize(mix.len(), 0.0);
                    crate::i18n::set_language("fr").unwrap();
                }
                Ok(())
            },
            ..PCM
        };
        let opts = ExportOpts { stems: true, ..options() };
        let output = export_with(&p, &pid, &opts, &|event| {
            if event["pct"] == 0 {
                crate::i18n::set_language("ru").unwrap();
            }
        }, &codec).unwrap();
        assert_ne!(t!("tracks-stem"), prefix);
        assert_eq!(output["stems"], expected_zip);
        let path = p.workspace.join(&pid).join("exports").join(expected_zip);
        let archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
        assert_eq!(archive.len(), 2);
        let names = archive.file_names().collect::<Result<Vec<_>, _>>().unwrap();
        let suffix = format!(" {prefix} Pulse.flac");
        assert!(names.iter().any(|name| name.ends_with(&suffix)), "{names:?}");
    }

    #[test]
    fn auxiliary_clip_and_speech_share_a_fractional_chapter_boundary() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\nFirst.\n# B\nSecond.", &[]);
        project.chapters[0].blocks[0].takes[0].cut = Some([0.0, 0.58]);
        let media = crate::speech::tracks::media_dir(&p.workspace, &pid);
        fs::create_dir_all(&media).unwrap();
        let mut pulse = vec![0.0; SR as usize];
        pulse[13919] = -0.5;
        pulse[13920] = 0.75;
        write_mono_f32(&media.join("pulse.wav"), &pulse, SR).unwrap();
        project.tracks.push(sp::Track {
            id: sp::new_id(), name: "Pulse".into(), clips: vec![sp::TrackClip {
                id: sp::new_id(), file: "pulse.wav".into(), duration: 1.0,
                start: 0.58, cut: Some([0.58, 0.59]), ..Default::default()
            }], ..Default::default()
        });
        place_book(&p, &pid, &mut project, &[0.0, 0.58]);
        let opts = ExportOpts { per_chapter: true, ..options() };
        let codec = ExportCodec {
            mix_tracks: |workspace, pid, project, sr, mix, _, stems| {
                assert!(stems.is_none());
                let clip = &project.tracks[0].clips[0];
                let path = crate::speech::tracks::media_dir(workspace, pid).join(&clip.file);
                let (pulse, rate) = read_mono_f32(&path)?;
                assert_eq!(rate, sr);
                // Mirror the track mixer's truncating input clock, not export_sample.
                let frame = |seconds: f64| (seconds * sr as f64) as usize;
                let [from, to] = clip.kept().map(frame);
                let at = frame(clip.start);
                assert_eq!((from, to, at), (13920, 14160, 13920));
                for (dst, sample) in mix[at..at + to - from].iter_mut().zip(&pulse[from..to]) {
                    *dst += *sample;
                }
                Ok(())
            },
            ..PCM
        };
        let output = export_with(&p, &pid, &opts, &|_| {}, &codec).unwrap();
        let audio = |i: usize| read_mono_f32(Path::new(output["parts"][i]["path"].as_str().unwrap())).unwrap().0;
        let first = audio(0);
        assert_eq!(first.len(), 13920);
        assert!(first.iter().all(|sample| sample.abs() < 0.05));
        assert!((audio(1)[0] - 0.75).abs() < 0.001);
        assert_eq!(output["marks"][1]["start"], 0.58);
        assert_eq!(crate::speech::load(&p.workspace, &pid).unwrap().tracks, project.tracks);
    }

    #[test]
    fn srt_classifies_the_source_overlap_before_clipping_to_the_part() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nFirst.\n\nSecond.\n# Two\nThird.", &[]);
        let opts = ExportOpts { per_chapter: true, ..options() };
        let take = &mut project.chapters[0].blocks[0].takes[0];
        let path = takes_dir(&p, &pid).join(&take.file);
        let mut samples = read_mono_f32(&path).unwrap().0;
        samples.extend_from_within(..);
        write_mono_f32(&path, &samples, SR).unwrap();
        take.bytes = fs::metadata(&path).unwrap().len();
        take.duration = 2.0;
        take.qc.as_mut().unwrap().timed = vec![("last".into(), 0.85, 1.0)];
        for (preset, head) in [("off", 0.0), ("acx", 0.8)] {
            project.settings.loudness = preset.into();
            for (delay, length, next, expected) in [
                (0.0, 2.0, 0.8, 1.0),
                (0.5, 2.0, 0.8, 1.0),
                (0.0, 1.2, 0.8, 0.8),
                (0.5, 1.3, 0.8, 0.8),
                (0.0, 0.8, 0.8, 0.8),
                (0.0, 2.0, 0.0, 1.0),
            ] {
                project.chapters[0].blocks[0].takes[0].cut = Some([0.0, length]);
                place_book(&p, &pid, &mut project, &[delay, delay + next, delay + 1.0]);
                let output = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
                let part = &output["parts"][0];
                let srt = sidecar(part, "subtitles");
                let start = head + delay;
                let interval = format!("{} --> {}", srt_time(start), srt_time(start + expected));
                assert_eq!(srt.lines().nth(1), Some(interval.as_str()), "{srt}");
                let timings: Value = serde_json::from_str(&sidecar(part, "timings")).unwrap();
                let first = &timings["blocks"][0];
                assert_eq!(first["end"], part["marks"][0]["end"]);
                assert_eq!(first["end"], head + (delay + length.min(1.0)));
                if length == 2.0 {
                    assert_eq!(first["words"][0]["end"], first["end"]);
                }
            }
        }
    }

    #[test]
    fn chronological_parts_keep_subtitles_recipes_tables_and_marks_together() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\nTen.\n\nZero.\n\nFifty.\n\nLast.", &[]);
        let opts = ExportOpts { part_minutes: Some(1), ..options() };
        for (preset, head) in [("off", 0.0), ("acx", 0.8)] {
            project.settings.loudness = preset.into();
            place_book(&p, &pid, &mut project, &[10.0, 0.0, 50.0, 61.0]);
            let result = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
            let parts = result["parts"].as_array().unwrap();
            assert_eq!(parts.len(), 2);
            for (part, order, gap) in [(&parts[0], [1usize, 0], 10.0), (&parts[1], [2, 3], 11.0)] {
                let blocks = &project.chapters[0].blocks;
                let recipe: Value = serde_json::from_str(&sidecar(part, "recipe")).unwrap();
                let timings: Value = serde_json::from_str(&sidecar(part, "timings")).unwrap();
                let player = player_data(&sidecar(part, "player"));
                for file in part["subtitle_files"].as_array().unwrap() {
                    let text = fs::read_to_string(p.workspace.join(&pid).join("exports").join(file.as_str().unwrap())).unwrap();
                    assert!(text.find(&blocks[order[0]].text).unwrap() < text.find(&blocks[order[1]].text).unwrap(), "{text}");
                }
                let table = sidecar(part, "table");
                let rows = csv::Reader::from_reader(table.as_bytes()).records().collect::<Result<Vec<_>, _>>().unwrap();
                for (i, index) in order.into_iter().enumerate() {
                    let block = &blocks[index];
                    let start = head + i as f64 * gap;
                    assert_eq!(part["marks"][i]["block"], block.id);
                    assert_eq!(part["marks"][i]["start"], start);
                    assert_eq!(recipe["blocks"][i]["block"], block.id);
                    assert_eq!(recipe["blocks"][i]["start"], start);
                    assert_eq!(&rows[i][9], block.id.as_str());
                    assert_eq!(&rows[i][5], block.text.as_str());
                    assert_eq!(timings["blocks"][i]["text"], block.text);
                    assert_eq!(player["blocks"][i]["start"], start);
                    assert!(sidecar(part, "subtitles").contains(&format!("{} -->", srt_time(start))));
                }
            }
        }
    }

    #[test]
    fn timed_parts_use_the_first_audible_position_not_project_order() {
        assert_eq!(part_cuts(62.0, 60.0, &[0.0], &[50.0, 0.0, 61.0]), vec![50.0]);
        assert_eq!(part_cuts(151.0, 60.0, &[10.0], &[150.0, 10.0, 10.0, 75.0]), vec![75.0, 150.0]);
        assert!(part_cuts(80.0, 60.0, &[25.0], &[25.0, 25.0]).is_empty());
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\nMiddle.\n\nFirst.\n\nLast.", &[]);
        project.settings.timeline = true;
        for (block, start) in project.chapters[0].blocks.iter_mut().zip([50.0, 0.0, 61.0]) {
            block.start = Some(start);
            block.end = Some(start + 1.0);
        }
        let keys = keys_checked(&p, &project).unwrap();
        for block in &mut project.chapters[0].blocks {
            block.takes[0].key = keys[&block.id].clone();
        }
        for (preset, padding) in [("off", 0.0), ("acx", 2.8)] {
            project.settings.loudness = preset.into();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let opts = ExportOpts { part_minutes: Some(1), ..options() };
            let output = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
            let parts = output["parts"].as_array().unwrap();
            assert_eq!(parts.len(), 2);
            assert_eq!(parts[0]["duration"], 50.0 + padding);
            assert_eq!(parts[1]["duration"], 12.0 + padding);
            assert!(sidecar(&parts[0], "subtitles").contains("First."));
            assert!(sidecar(&parts[1], "subtitles").contains("Middle."));
        }
    }

    #[test]
    fn long_names_keep_the_source_ordinal_title_and_part_before_collision_suffixes() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro\nFirst.\n# Intro\nSecond.", &[]);
        project.name = "P".repeat(100);
        project.chapters[1].title = format!("Intro.part {}", "章".repeat(100));
        let opts = ExportOpts { chapter: Some(project.chapters[1].id.clone()), ..options() };
        for (template, number) in [("", "02"), ("{chapter} {n}", "02"), ("{chapter} {n3}", "002")] {
            project.settings.export_name = template.to_owned();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            for suffix in ["", " (2)"] {
                let output = export_with(&p, &pid, &opts, &|_| {}, &ATOMIC_PCM).unwrap();
                let file = output["file"].as_str().unwrap();
                assert!(file.contains("Intro.part"), "{file}");
                if template.is_empty() {
                    assert!(file.starts_with("02 P") && file.ends_with(&format!("{suffix}.wav")), "{file}");
                } else {
                    assert!(file.ends_with(&format!(" {number}{suffix}.wav")), "{file}");
                }
                assert!(output["recipe"].as_str().unwrap().len() <= EXPORT_COMPONENT_BYTES);
            }
        }
        let title = &project.chapters[1].title;
        let name = fill_export_name("{project} {chapter} {n3}", &[("project", &project.name), ("chapter", title), ("n", "02")], " (Part 7)");
        assert!(name.contains("Intro.part") && name.ends_with(" 002 (Part 7)"), "{name}");
        project.settings.export_name = "{project}".into();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let all = ExportOpts { per_chapter: true, ..options() };
        assert!(export_with(&p, &pid, &all, &|_| {}, &ATOMIC_PCM).is_err());
    }

    #[test]
    fn failed_atomic_encoding_leaves_no_staged_or_temporary_output() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join(format!("{}.wav", "Ж".repeat(125)));
        let result = encode_staged(&target, root.path(), |short| {
            dub_core::atomic::write_with(short, |tmp| {
                write_mono_f32(tmp, &[0.1; 256], SR)?;
                Err("encoder stopped".to_owned())
            })
        });
        assert!(result.unwrap_err().contains("encoder stopped"));
        assert!(!target.exists());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn acx_timed_chapter_reserves_padding_and_numbers_subdivisions() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro\nUnavailable.\n# Intro\nSilent.\n\nSpoken.", &[0]);
        project.settings.loudness = "acx".into();
        project.settings.export_name = "{n} {chapter}".into();
        let chapter = project.chapters[1].id.clone();
        let silent = &mut project.chapters[1].blocks[0].takes[0];
        let path = takes_dir(&p, &pid).join(&silent.file);
        write_mono_f32(&path, &vec![0.0; 57 * SR as usize], SR).unwrap();
        silent.bytes = fs::metadata(path).unwrap().len();
        silent.duration = 57.0;
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let opts = ExportOpts { chapter: Some(chapter), part_minutes: Some(1), ..options() };
        for (label, switch_at, next_language) in [("part", 0, "ru"), ("часть", 94, "en")] {
            let labels = [1_i64, 2].map(|n| t!("speech-part-n", n = n));
            let output = export_with(&p, &pid, &opts, &|event| {
                if event["pct"] == switch_at {
                    crate::i18n::set_language(next_language).unwrap();
                }
            }, &PCM).unwrap();
            assert_eq!(crate::i18n::language().to_string(), next_language);
            let parts = output["parts"].as_array().unwrap();
            assert_eq!(parts.len(), 2);
            assert!(output["acx"].is_null());
            for (k, part) in parts.iter().enumerate() {
                assert_eq!(part["chapter_number"], 2);
                assert_eq!(part["part_number"], k + 1);
                let title = format!("02 Intro ({label} {})", k + 1);
                assert_eq!(title, format!("02 Intro ({})", labels[k]));
                let file = format!("{title}.wav");
                assert_eq!(part["file"], file);
                let player = sidecar(part, "player");
                assert!(player.contains(&format!("<h1>{title}</h1>")));
                assert!(player.contains(&format!(r#""file":"{file}""#)));
                assert_eq!(part["duration"], [59.8, 3.8][k]);
                assert_eq!(part["acx"]["passed"], k == 1);
                assert_eq!(part["acx"]["checks"][0]["name"], "rms");
                assert_eq!(part["acx"]["checks"][0]["passed"], k == 1);
                let timings: Value = serde_json::from_str(&sidecar(part, "timings")).unwrap();
                assert_eq!(timings["file"], file);
                let recipe: Value = serde_json::from_str(&sidecar(part, "recipe")).unwrap();
                assert_eq!(recipe["file"], file);
                assert_eq!(recipe["export"]["part"], k + 1);
                assert_eq!(recipe["export"]["chapter_number"], 2);
            }
        }
    }

    #[test]
    fn clips_keep_the_only_surviving_chapter_and_number_only_the_retained_blocks() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro\nPending.\n# Intro\nHello.\n\nOmitted.\n\nAgain.", &[0, 2]);
        let exports = p.workspace.join(&pid).join("exports");
        let chapter = &project.chapters[1];
        let codec = ExportCodec {
            encode: |audio, target, _, _, _, meta| {
                let text = match target.file_name().unwrap().to_str().unwrap() {
                    "02 Intro - 001 Hello.wav" => "Hello.",
                    "02 Intro - 002 Again.wav" => "Again.",
                    other => panic!("unexpected clip {other}"),
                };
                assert_eq!(meta.title, format!("02 Intro - {text}"));
                write_mono_f32(target, audio, SR)
            },
            ..PCM
        };
        for acx in [false, true] {
            project.settings.loudness = if acx { "acx" } else { "off" }.into();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            for whole in [true, false] {
                let opts = ExportOpts { per_block: true, chapter: (!whole).then(|| chapter.id.clone()),
                    allow_unvoiced: true, ..options() };
                let output = export_with(&p, &pid, &opts, &|_| {}, &codec).unwrap();
                assert_eq!(output["skipped"], if whole { 2 } else { 1 });
                assert_eq!(output["files"].as_array().unwrap().len(), 2);
                let recipe: Value = serde_json::from_slice(&fs::read(exports.join(output["recipe"].as_str().unwrap())).unwrap()).unwrap();
                assert_eq!(recipe["export"]["chapter"], chapter.id);
                assert_eq!(recipe["export"]["chapter_number"], 2);
                assert_eq!(recipe["export"]["chapter_title"], chapter.title);
                assert_eq!(output["parts"].is_array(), acx);
                for (i, original) in [0usize, 2].into_iter().enumerate() {
                    let path = output["files"][i].as_str().unwrap();
                    assert!(path.starts_with("02 Intro - Book"));
                    assert!(exports.join(path).is_file());
                    assert_eq!(recipe["blocks"][i]["block"], chapter.blocks[original].id);
                    assert_eq!(recipe["blocks"][i]["file"], path.split_once('/').unwrap().1);
                    if acx {
                        let part = &output["parts"][i];
                        assert_eq!(part["file"], path);
                        assert_eq!(part["chapter"], chapter.id);
                        assert_eq!(part["chapter_number"], 2);
                        assert_eq!(part["chapter_title"], chapter.title);
                        assert_eq!(part["part_number"], i + 1);
                        assert!(part["acx"]["passed"].is_boolean());
                    }
                }
            }
        }
    }

    #[test]
    fn default_clip_paths_distinguish_same_titled_chapters_and_keep_clip_ordinals() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro\nHello.\n# Intro\nHello.\n\nAgain.", &[]);
        let exports = p.workspace.join(&pid).join("exports");
        let clips = |chapter| {
            let opts = ExportOpts { per_block: true, chapter, ..options() };
            export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap()
        };
        for n in [2usize, 1] {
            let id = &project.chapters[n - 1].id;
            let result = clips(Some(id.clone()));
            let dir = format!("{n:02} Intro - Book");
            let first = format!("{n:02} Intro - 001 Hello.wav");
            assert_eq!(result["files"][0], format!("{dir}/{first}"));
            assert!(exports.join(&dir).join(&first).is_file());
            assert_eq!(result["recipe"], format!("{dir}/recipe.json"));
            let recipe: Value = serde_json::from_slice(&fs::read(exports.join(dir).join("recipe.json")).unwrap()).unwrap();
            assert_eq!(recipe["export"]["chapter"], id.as_str());
            assert_eq!(recipe["export"]["chapter_number"], n);
            assert_eq!(recipe["export"]["chapter_title"], "Intro");
            assert_eq!(recipe["blocks"][0]["file"], first);
            if n == 2 {
                assert_eq!(result["files"][1], "02 Intro - Book/02 Intro - 002 Again.wav");
            }
        }
        assert_eq!(clips(None)["files"][0], "Book/001 Hello.wav");
        project.settings.clip_name = "{n} {chapter}".into();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let custom = clips(Some(project.chapters[1].id.clone()));
        assert_eq!(custom["files"][0], "02 Intro - Book (2)/001 Intro.wav");
    }

    #[test]
    fn selected_clip_components_fit_utf8_limits_including_ordinals_and_extension() {
        let root = tempfile::tempdir().unwrap();
        let title = "Я".repeat(95);
        let text = "Г".repeat(40);
        let script = format!("# First\nPending.\n# {title}\n{text}.\n\n{text}.");
        let (p, pid, project) = book(root.path(), &script, &[0]);
        let opts = ExportOpts { chapter: Some(project.chapters[1].id.clone()), per_block: true, ..options() };
        let output = export_with(&p, &pid, &opts, &|_| {}, &ATOMIC_PCM).unwrap();
        for i in 0..2 {
            let path = output["files"][i].as_str().unwrap();
            let (folder, file) = path.split_once('/').unwrap();
            assert!(folder.len() <= 255 && file.len() <= 255);
            assert!(folder.starts_with(&format!("02 {title}")));
            assert!(file.starts_with(&format!("02 {title} - {:03} Г", i + 1)));
            assert!(file.ends_with(".wav"));
            assert!(p.workspace.join(&pid).join("exports").join(path).is_file());
        }
        let mut names = std::collections::HashSet::new();
        let long = "章".repeat(100);
        for suffix in ["", " (2)"] {
            let stem = reserve_name(&mut names, &long, &["wav", "wav.recipe.json"]);
            assert!(stem.ends_with(suffix));
            assert!(format!("{stem}.wav.recipe.json").len() <= 255);
        }
    }

    #[test]
    fn acx_clips_keep_the_untitled_chapter_language_from_before_planning() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro\nFirst.", &[]);
        project.settings.loudness = "acx".into();
        project.chapters[0].title.clear();
        let opts = ExportOpts { chapter: Some(project.chapters[0].id.clone()), per_block: true, ..options() };
        let work = tempfile::tempdir_in(p.workspace.join(&pid)).unwrap();
        let language = crate::i18n::language();
        let label = format!("01 {}", t!("speech-chapter-n", n = 1_i64));
        let (blocks, _) = plan_export(&p, &pid, &project, &opts, Some(work.path())).unwrap();
        crate::i18n::set_language("en").unwrap();
        let output = export_clips(&p, &pid, &project, &blocks, Some(0), &language, &opts, work.path(), &|_| {}, &PCM).unwrap();
        let file = format!("{label} - Book/{label} - 001 First.wav");
        assert_eq!(output["files"][0], file);
        assert_eq!(output["parts"][0]["file"], file);
    }

    #[test]
    fn acx_clips_report_decoded_files_including_silent_recordings() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro\nPending.\n# Intro\nFirst.\n\nSecond.\n\nThird.", &[0]);
        project.settings.loudness = "acx".into();
        let silent = &project.chapters[1].blocks[1].takes[0];
        write_mono_f32(&takes_dir(&p, &pid).join(&silent.file), &vec![0.0; SR as usize], SR).unwrap();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let opts = ExportOpts { chapter: Some(project.chapters[1].id.clone()), per_block: true, ..options() };
        let codec = ExportCodec {
            encode: |audio, target, _, _, acx, meta| {
                assert!(acx && meta.title.starts_with("02 Intro - "));
                assert_eq!(audio.len(), SR as usize + crate::speech::acx::padding(SR));
                let mut pcm = audio.to_vec();
                if meta.title.ends_with("Third.") {
                    pcm.iter_mut().for_each(|s| *s *= 0.1);
                    pcm.extend_from_within(..TEST_PACKET);
                }
                write_mono_f32(target, &pcm, SR)
            },
            ..PACKET_PCM
        };
        let output = export_with(&p, &pid, &opts, &|_| {}, &codec).unwrap();
        let parts = output["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 3);
        assert_eq!(output["files"][0], "02 Intro - Book/02 Intro - 001 First.wav");
        assert!(output["acx"].is_null());
        for (i, part) in parts.iter().enumerate() {
            assert_eq!(part["file"], output["files"][i]);
            assert_eq!(part["chapter_number"], 2);
            assert_eq!(part["part_number"], i + 1);
            assert_eq!(part["duration"], [3.8, 3.8, 3.9][i]);
            assert_eq!(part["acx"]["passed"], i == 0);
            assert_eq!(part["acx"]["checks"][0]["passed"], i == 0);
        }
        project.chapters[1].blocks.truncate(1);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let one = export_with(&p, &pid, &opts, &|_| {}, &codec).unwrap();
        assert_eq!(one["acx"], one["parts"][0]["acx"]);
        assert_eq!(one["acx"]["passed"], true);
    }

    #[test]
    fn enhanced_lrc_keeps_word_starts_when_recognition_tokenizes_differently() {
        let timed = vec![
            (0.0, 1.0, "A".into(), "你好世界".into(), vec![("你好".into(), 0.1, 0.4), ("世界".into(), 0.4, 0.8)]),
            (1.0, 2.0, "A".into(), "21".into(), vec![("twenty".into(), 1.1, 1.4), ("one".into(), 1.5, 1.9)]),
            (2.0, 3.0, "A".into(), "Wait, don't go!".into(), vec![("go".into(), 2.75, 2.9)]),
            (3.0, 4.0, "A".into(), "No timing.".into(), vec![]),
        ];
        assert_eq!(lrc(&timed), concat!(
            "[00:00.00]<00:00.10>你好 <00:00.40>世界\n",
            "[00:01.00]<00:01.10>twenty <00:01.50>one\n",
            "[00:02.00]<00:02.75>go\n",
            "[00:03.00]No timing."
        ));
    }

    #[test]
    fn approved_recording_drives_both_lyrics_even_after_an_equal_length_edit() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nred car", &[]);
        let block = &mut project.chapters[0].blocks[0];
        block.review = "approved".into();
        block.approved_take = Some(1);
        block.text = "blue car".into();
        block.takes[0].qc.as_mut().unwrap().timed = vec![("red".into(), 0.1, 0.3), ("car".into(), 0.4, 0.6)];
        let codec = ExportCodec {
            encode: |samples, path, _, _, acx, meta| {
                let lyrics = if acx { "[00:00.80]<00:00.90>red <00:01.20>car" } else { "[00:00.00]<00:00.10>red <00:00.40>car" };
                assert_eq!(meta.lyrics, lyrics);
                write_mono_f32(path, samples, SR)
            },
            ..PCM
        };
        for preset in ["off", "acx"] {
            project.settings.loudness = preset.into();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let output = export_with(&p, &pid, &options(), &|_| {}, &codec).unwrap();
            let timings: Value = serde_json::from_str(&sidecar(&output, "timings")).unwrap();
            assert_eq!(timings["blocks"][0]["text"], "blue car");
            assert_eq!(timings["blocks"][0]["words"][0]["word"], "red");
            let lrc = output["subtitle_files"][3].as_str().unwrap();
            let saved = fs::read_to_string(p.workspace.join(&pid).join("exports").join(lrc)).unwrap();
            assert!(saved.contains(">red ") && saved.ends_with(">car") && !saved.contains("blue"));
        }
    }

    #[test]
    fn simultaneous_or_earlier_interruptions_do_not_shorten_audible_events() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nFirst.\n\nSecond.", &[]);
        project.settings.timeline = true;
        project.chapters[0].blocks[1].cut_previous = true;
        for (first, second, expected_end) in [(0.0, 0.0, 1.0), (0.25, 0.0, 1.25), (0.0, 0.75, 0.75)] {
            for (block, start) in project.chapters[0].blocks.iter_mut().zip([first, second]) {
                block.start = Some(start);
                block.end = Some(start + 1.0);
            }
            let keys = keys_checked(&p, &project).unwrap();
            for b in &mut project.chapters[0].blocks {
                b.takes[0].key = keys[&b.id].clone();
            }
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            assert_eq!(timeline_for(&p, &pid, &project).unwrap()[0]["end"], expected_end);
            let output = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
            assert_eq!(output["marks"][0]["start"], first.min(second));
            let original = &output["marks"][usize::from(first > second)];
            assert_eq!(original["block"], project.chapters[0].blocks[0].id);
            assert_eq!(original["start"], first);
            assert_eq!(original["end"], expected_end);
            let timing: Value = serde_json::from_str(&sidecar(&output, "timings")).unwrap();
            for data in [timing, player_data(&sidecar(&output, "player"))] {
                let lines = data["blocks"].as_array().unwrap();
                assert_eq!(lines.len(), 2);
                let original = lines.iter().find(|b| b["text"] == "First.").unwrap();
                assert_eq!(original["start"], first);
                assert_eq!(original["end"], expected_end);
                assert_eq!(original["words"][0]["word"], "First.");
            }
        }
    }

    #[test]
    fn preview_and_export_apply_the_same_sub_millisecond_interruption() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nFirst.\n\nSecond.", &[]);
        project.chapters[0].blocks[1].cut_previous = true;
        place_book(&p, &pid, &mut project, &[1.0006, 1.001]);
        let preview = timeline_for(&p, &pid, &project).unwrap();
        let output = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
        let first = &output["marks"][0];
        assert_eq!(first["start"], 24014.0 / 24000.0);
        assert_eq!(first["end"], 1.001);
        assert_eq!(preview[0]["start"], preview[1]["start"]);
        assert_eq!(preview[0]["end"], first["end"]);
        assert_eq!(preview[1]["start"], first["end"]);
    }

    #[test]
    fn short_interruptions_keep_positive_subtitle_ticks_and_sample_accurate_marks() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nFirst.\n\nSecond.", &[]);
        project.chapters[0].blocks[1].cut_previous = true;
        for (preset, head, ms, cs) in [
            ("off", 0.0, "00:00:01,000 --> 00:00:01,001", "0:00:01.00,0:00:01.01"),
            ("acx", 0.8, "00:00:01,800 --> 00:00:01,801", "0:00:01.80,0:00:01.81"),
        ] {
            project.settings.loudness = preset.into();
            place_book(&p, &pid, &mut project, &[1.00049, 1.001]);
            let output = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
            let timing: Value = serde_json::from_str(&sidecar(&output, "timings")).unwrap();
            for first in [&output["marks"][0], &timing["blocks"][0]] {
                assert_eq!(first["start"], 24012.0 / 24000.0 + head);
                assert_eq!(first["end"], 1.001 + head);
            }
            let subtitle = |index: usize| {
                let path = p.workspace.join(&pid).join("exports").join(output["subtitle_files"][index].as_str().unwrap());
                fs::read_to_string(path).unwrap()
            };
            assert!(subtitle(0).contains(ms));
            assert!(subtitle(1).contains(&ms.replace(',', ".")));
            assert!(subtitle(2).contains(&format!("Dialogue: 0,{cs},Default,")));
        }
        let end = 24001.0 / 24000.0;
        assert_eq!(subtitle_interval(1.0, end, 24001, 1000).unwrap(), (0.999, 1.0));
        assert_eq!(subtitle_interval(1.0, end, 24001, 100).unwrap(), (0.99, 1.0));
    }

    #[test]
    fn subtitle_ticks_fit_the_part_or_fail_before_publication() {
        for (ticks, step) in [(1000, 24), (100, 240)] {
            for frames in [step - 1, step, step + 1] {
                let end = frames as f64 / SR as f64;
                let interval = subtitle_interval(0.0, end, frames, ticks);
                if frames < step {
                    assert!(interval.is_err());
                } else {
                    assert_eq!(interval.unwrap(), (0.0, 1.0 / ticks as f64));
                }
            }
        }
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nFirst.\n# Two\nSecond.", &[]);
        let exports = p.workspace.join(&pid).join("exports");
        fs::create_dir_all(&exports).unwrap();
        fs::write(exports.join("previous.wav"), b"old").unwrap();
        let opts = ExportOpts { per_chapter: true, ..options() };
        for (frames, extension) in [(23, ".srt:"), (24, ".ass:"), (25, ".ass:"), (120, ".ass:"), (239, ".ass:")] {
            place_book(&p, &pid, &mut project, &[0.0, frames as f64 / SR as f64]);
            let error = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap_err();
            assert!(error.contains(extension), "{error}");
            assert_eq!(fs::read_dir(&exports).unwrap().count(), 1);
            assert_eq!(fs::read(exports.join("previous.wav")).unwrap(), b"old");
        }
        for (preset, frames, interval) in [
            ("off", 240, "0:00:00.00,0:00:00.01"),
            ("off", 241, "0:00:00.00,0:00:00.01"),
            ("acx", 120, "0:00:00.80,0:00:00.81"),
        ] {
            project.settings.loudness = preset.into();
            let length = frames as f64 / SR as f64;
            place_book(&p, &pid, &mut project, &[0.0, length]);
            let output = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
            let first = &output["parts"][0];
            let ass = fs::read_to_string(exports.join(first["subtitle_files"][2].as_str().unwrap())).unwrap();
            assert!(ass.contains(interval), "{ass}");
            let head = if preset == "acx" { 0.8 } else { 0.0 };
            assert_eq!(first["marks"][0]["start"], head);
            assert_eq!(first["marks"][0]["end"], head + length);
            assert!(first["duration"].as_f64().unwrap() >= head + 0.01);
        }
    }

    #[test]
    fn trimmed_take_keeps_the_word_ending_on_its_last_sample() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nFirst.", &[]);
        let take = &mut project.chapters[0].blocks[0].takes[0];
        take.cut = Some([0.1, 0.4]);
        take.qc.as_mut().unwrap().timed = vec![("kept".into(), 0.15, 0.4)];
        place_book(&p, &pid, &mut project, &[0.0]);
        let result = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
        let timings: Value = serde_json::from_str(&sidecar(&result, "timings")).unwrap();
        let line = &timings["blocks"][0];
        assert_eq!(line["words"][0]["word"], "kept");
        assert_eq!(line["words"][0]["end"], 0.3);
        assert_eq!(line["end"], 0.3);
    }

    #[test]
    fn trim_and_recognition_quantize_absolute_endpoints_before_subtraction() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nFirst.", &[]);
        let codec = ExportCodec {
            encode: |audio, target, _, _, acx, meta| {
                let line = if acx { "[00:00.80]<00:00.80>heard" } else { "[00:00.00]<00:00.00>heard" };
                assert_eq!(meta.lyrics, line);
                write_mono_f32(target, audio, SR)
            },
            ..PCM
        };
        let frame = 1.0 / SR as f64;
        for acx in [false, true] {
            project.settings.loudness = if acx { "acx" } else { "off" }.into();
            let padding = if acx { crate::speech::acx::padding(SR) } else { 0 };
            for (from, to, length) in [
                (0.0, 0.58, 13920usize),
                (0.1 + 0.2, 0.58, 6720),
                (0.3 + 0.4 * frame, 0.58 - 0.4 * frame, 6720),
            ] {
                let take = &mut project.chapters[0].blocks[0].takes[0];
                take.cut = Some([from, to]);
                take.qc.as_mut().unwrap().timed = vec![
                    ("before".into(), from - frame, from + frame),
                    ("heard".into(), from, to),
                    ("after".into(), to, to + frame),
                ];
                place_book(&p, &pid, &mut project, &[0.0]);
                let output = export_with(&p, &pid, &options(), &|_| {}, &codec).unwrap();
                let path = Path::new(output["path"].as_str().unwrap());
                assert_eq!(read_mono_f32(path).unwrap().0.len(), length + padding);
                let timings: Value = serde_json::from_str(&sidecar(&output, "timings")).unwrap();
                let line = &timings["blocks"][0];
                assert_eq!(line["words"].as_array().unwrap().len(), 1);
                assert_eq!(line["words"][0]["word"], "heard");
                assert_eq!(line["words"][0]["start"], line["start"]);
                assert_eq!(line["words"][0]["end"], line["end"]);
                let lrc = path.parent().unwrap().join(output["subtitle_files"][3].as_str().unwrap());
                assert_eq!(fs::read_to_string(lrc).unwrap(), if acx { "[00:00.80]<00:00.80>heard" } else { "[00:00.00]<00:00.00>heard" });
                let opts = ExportOpts { per_block: true, ..options() };
                let clips = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
                let clip = path.parent().unwrap().join(clips["files"][0].as_str().unwrap());
                assert_eq!(read_mono_f32(&clip).unwrap().0.len(), length + padding);
            }
            let take = &mut project.chapters[0].blocks[0].takes[0];
            take.cut = Some([0.3, 0.58]);
            take.qc.as_mut().unwrap().timed = vec![("First.".into(), 0.4, 0.58 + frame)];
            place_book(&p, &pid, &mut project, &[0.0]);
            let outside = ExportCodec {
                encode: |audio, target, _, _, _, meta| {
                    assert!(meta.lyrics.is_empty());
                    write_mono_f32(target, audio, SR)
                },
                ..PCM
            };
            let output = export_with(&p, &pid, &options(), &|_| {}, &outside).unwrap();
            let lrc = p.workspace.join(&pid).join("exports").join(output["subtitle_files"][3].as_str().unwrap());
            assert!(fs::read(lrc).unwrap().is_empty());
            assert_eq!(player_data(&sidecar(&output, "player"))["blocks"][0]["highlights"], json!([]));
        }
    }

    #[test]
    fn interruption_keeps_the_last_complete_word_on_the_sample_clock() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nFirst.\n\nNext.", &[]);
        project.chapters[0].blocks[1].cut_previous = true;
        let codec = ExportCodec {
            encode: |audio, target, _, _, acx, meta| {
                let expected = if acx { "[00:00.90]<00:00.95>kept" } else { "[00:00.10]<00:00.15>kept" };
                assert_eq!(meta.lyrics.lines().next(), Some(expected));
                write_mono_f32(target, audio, SR)
            },
            ..PCM
        };
        for preset in ["off", "acx"] {
            project.settings.loudness = preset.into();
            let frame = 1.0 / SR as f64;
            for (cut, end, keep) in [(0.3, 0.2, true), (0.3, 0.2 + frame, false),
                (0.58, 0.48, true), (0.58, 0.48 + frame, false)] {
                let qc = project.chapters[0].blocks[0].takes[0].qc.as_mut().unwrap();
                qc.timed = vec![("kept".into(), 0.05, end)];
                place_book(&p, &pid, &mut project, &[0.1, cut]);
                let result = export_with(&p, &pid, &options(), &|_| {}, if keep { &codec } else { &PCM }).unwrap();
                assert_eq!(result["marks"][1]["start"], cut + if preset == "acx" { 0.8 } else { 0.0 });
                assert_eq!(result["marks"][0]["end"], result["marks"][1]["start"]);
                let lrc = p.workspace.join(&pid).join("exports").join(result["subtitle_files"][3].as_str().unwrap());
                let lyrics = fs::read_to_string(lrc).unwrap();
                assert_eq!(lyrics.contains(">kept"), keep);
                assert!(!lyrics.contains("First."));
                let timings: Value = serde_json::from_str(&sidecar(&result, "timings")).unwrap();
                let line = &timings["blocks"][0];
                assert_eq!(line["words"].as_array().unwrap().len(), usize::from(keep));
                if keep {
                    assert_eq!(line["words"][0]["end"], line["end"]);
                }
            }
        }
    }

    #[test]
    fn interruption_does_not_turn_filtered_recognition_into_untimed_lyrics() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nGone.\n\nNext.", &[]);
        project.chapters[0].blocks[1].cut_previous = true;
        let codec = ExportCodec {
            encode: |audio, target, _, _, _, meta| {
                assert!(!meta.lyrics.contains("Gone."), "{}", meta.lyrics);
                assert!(meta.lyrics.contains("Next."));
                write_mono_f32(target, audio, SR)
            },
            ..PCM
        };
        for preset in ["off", "acx"] {
            project.settings.loudness = preset.into();
            for early in [false, true] {
                let words = &mut project.chapters[0].blocks[0].takes[0].qc.as_mut().unwrap().timed;
                words.clear();
                if early {
                    words.push(("kept".into(), 0.1, 0.3));
                }
                words.push(("Gone.".into(), 0.6, 0.9));
                place_book(&p, &pid, &mut project, &[0.0, 0.5]);
                let result = export_with(&p, &pid, &options(), &|_| {}, &codec).unwrap();
                let path = p.workspace.join(&pid).join("exports").join(result["subtitle_files"][3].as_str().unwrap());
                let lyrics = fs::read_to_string(path).unwrap();
                assert!(!lyrics.contains("Gone."));
                assert_eq!(lyrics.contains(">kept"), early);
                assert_eq!(lyrics.lines().count(), 1 + usize::from(early));
                let data = player_data(&sidecar(&result, "player"));
                assert_eq!(data["blocks"][0]["text"], "Gone.");
                assert_eq!(data["blocks"][0]["words"].as_array().unwrap().len(), usize::from(early));
                assert_eq!(data["blocks"][0]["highlights"], json!([]));
            }
        }
    }

    #[test]
    fn lyrics_fall_back_only_for_untimed_takes_not_for_words_in_later_parts() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\nred car\n# B\nNext.", &[]);
        project.settings.timeline = true;
        for (chapter, start) in project.chapters.iter_mut().zip([0.0, 0.5]) {
            let b = &mut chapter.blocks[0];
            b.start = Some(start);
            b.end = Some(start + 1.0);
            b.review = "approved".into();
            b.approved_take = Some(1);
        }
        project.chapters[0].blocks[0].text = "blue car".into();
        let opts = ExportOpts { per_chapter: true, ..options() };
        for preset in ["off", "acx"] {
            project.settings.loudness = preset.into();
            for count in 0..=2 {
                let words = &mut project.chapters[0].blocks[0].takes[0].qc.as_mut().unwrap().timed;
                *words = vec![("red".into(), 0.6, 0.7), ("car".into(), 0.8, 0.9)];
                words.truncate(count);
                crate::speech::save(&p.workspace, &pid, &project).unwrap();
                let codec = ExportCodec {
                    encode: |audio, target, work, _, _, meta| {
                        if meta.title == "01 A" {
                            fs::write(work.join("first.lyrics"), &meta.lyrics).unwrap();
                        } else {
                            let first = fs::read_to_string(work.join("first.lyrics")).unwrap();
                            assert_eq!(first.is_empty(), meta.lyrics.contains(">red"));
                            assert!(first.is_empty() || first.ends_with("blue car"));
                            assert!(!meta.lyrics.contains("blue"));
                        }
                        write_mono_f32(target, audio, SR)
                    },
                    ..PCM
                };
                let output = export_with(&p, &pid, &opts, &|_| {}, &codec).unwrap();
                let lyrics = |i: usize| {
                    let file = output["parts"][i]["subtitle_files"][3].as_str().unwrap();
                    fs::read_to_string(p.workspace.join(&pid).join("exports").join(file)).unwrap()
                };
                assert_eq!(lyrics(0).is_empty(), count != 0);
                assert_eq!(lyrics(0).contains("blue car"), count == 0);
                assert_eq!(lyrics(1).matches(">red").count(), usize::from(count > 0));
                assert_eq!(lyrics(1).matches(">car").count(), usize::from(count > 1));
                assert!(!lyrics(1).contains("blue"));
            }
        }
    }

    #[test]
    fn trimmed_player_highlights_retained_words_at_their_authored_positions() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nOne two.", &[]);
        for (preset, head) in [("off", 0.0), ("acx", 0.8)] {
            project.settings.loudness = preset.into();
            for (authored, dropped, kept) in [
                ("One two.", Some("one"), "two"),
                ("Go, go!", Some("go"), "go"),
                ("One two.", None, "two"),
                ("Go, go!", None, "go"),
            ] {
                let block = &mut project.chapters[0].blocks[0];
                block.text = authored.into();
                let take = &mut block.takes[0];
                take.cut = Some([0.5, 1.0]);
                let words = &mut take.qc.as_mut().unwrap().timed;
                words.clear();
                if let Some(dropped) = dropped {
                    words.push((dropped.into(), 0.1, 0.4));
                }
                words.push((kept.into(), 0.5, 0.75));
                place_book(&p, &pid, &mut project, &[0.0]);
                let output = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
                let html = sidecar(&output, "player");
                let data = player_data(&html);
                let line = &data["blocks"][0];
                assert_eq!(line["text"], authored);
                assert_eq!(line["highlights"], json!([null, [head, head + 0.25]]));
                assert!(html.contains("if (!range) return;"));
                let timings: Value = serde_json::from_str(&sidecar(&output, "timings")).unwrap();
                assert_eq!(line["words"], timings["blocks"][0]["words"]);
                assert_eq!(line["words"].as_array().unwrap().len(), 1);
                assert_eq!(line["words"][0]["word"], kept);
                let path = p.workspace.join(&pid).join("exports").join(output["subtitle_files"][3].as_str().unwrap());
                assert!(fs::read_to_string(path).unwrap().ends_with(&format!(">{kept}")));
            }
        }
    }

    #[test]
    fn player_disambiguates_rechecked_repetitions_and_keeps_normalized_silence_trims() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nGo, go, go!", &[]);
        for preset in ["off", "acx"] {
            project.settings.loudness = preset.into();
            for (index, cut) in [[0.0, 0.3], [0.3, 0.7], [0.7, 1.0]].into_iter().enumerate() {
                let block = &mut project.chapters[0].blocks[0];
                block.text = "Go, go, go!".into();
                let take = &mut block.takes[0];
                take.cut = Some(cut);
                take.qc.as_mut().unwrap().timed = vec![("go".into(), cut[0], cut[1])];
                place_book(&p, &pid, &mut project, &[0.0]);
                let output = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
                let data = player_data(&sidecar(&output, "player"));
                let line = &data["blocks"][0];
                let highlights = line["highlights"].as_array().unwrap();
                assert_eq!(highlights.len(), index + 1);
                assert!(highlights[..index].iter().all(Value::is_null));
                assert_eq!(highlights[index], json!([line["words"][0]["start"], line["words"][0]["end"]]));
            }
            for cut in [[0.0, 0.8], [0.1, 1.0], [0.1, 0.8]] {
                let block = &mut project.chapters[0].blocks[0];
                block.text = "21".into();
                let take = &mut block.takes[0];
                take.cut = Some(cut);
                take.qc.as_mut().unwrap().timed = vec![("twenty-one".into(), 0.2, 0.7)];
                place_book(&p, &pid, &mut project, &[0.0]);
                let output = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
                let html = sidecar(&output, "player");
                let data = player_data(&html);
                let line = &data["blocks"][0];
                assert_eq!(line["text"], "21");
                assert_eq!(line["words"].as_array().unwrap().len(), 1);
                assert_eq!(line["words"][0]["word"], "twenty-one");
                assert!(line.get("highlights").is_none());
                assert!(!html.contains("line.times = [];"));
            }
        }
    }

    #[test]
    fn matching_spoken_number_words_retain_separate_highlights_across_cuts() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\nTwenty five of 30\n# B\nNext.", &[]);
        project.settings.lang = "en".into();
        for (preset, head) in [("off", 0.0), ("acx", 0.8)] {
            project.settings.loudness = preset.into();
            for (trim, interrupt, split, last) in [
                (Some([0.0, 0.25]), false, false, "30"),
                (Some([0.25, 0.5]), false, false, "thirty"),
                (None, true, false, "thirty"),
                (None, false, true, "30"),
            ] {
                let take = &mut project.chapters[0].blocks[0].takes[0];
                take.cut = trim;
                take.qc.as_mut().unwrap().timed = vec![
                    ("twenty".into(), 0.0, 0.25), ("five".into(), 0.25, 0.5),
                    ("of".into(), 0.5, 0.75), (last.into(), 0.75, 1.0),
                ];
                project.chapters[1].blocks[0].cut_previous = interrupt;
                place_book(&p, &pid, &mut project, &[0.0, 0.25]);
                let output = export_with(&p, &pid, &ExportOpts { per_chapter: split, ..options() }, &|_| {}, &PCM).unwrap();
                let part = if split { &output["parts"][0] } else { &output };
                let player = player_data(&sidecar(part, "player"));
                let line = &player["blocks"][0];
                assert_eq!(line["text"], "Twenty five of 30");
                let second = trim == Some([0.25, 0.5]);
                assert_eq!(line["highlights"], if second { json!([null, [head, head + 0.25]]) } else { json!([[head, head + 0.25]]) });
                assert_eq!(line["words"][0]["word"], if second { "five" } else { "twenty" });
                let timing: Value = serde_json::from_str(&sidecar(part, "timings")).unwrap();
                assert_eq!(line["words"], timing["blocks"][0]["words"]);
                if split {
                    let next = player_data(&sidecar(&output["parts"][1], "player"));
                    let tail = next["blocks"].as_array().unwrap().iter().find(|line| line["continuation"] == true).unwrap();
                    assert_eq!(tail["words"][0]["word"], "five");
                    assert_eq!(tail["highlights"][0], json!([head, head + 0.25]));
                }
            }
        }
    }

    #[test]
    fn rechecked_part_of_a_spoken_number_still_matches_the_individual_word() {
        for (cut, word, index) in [([0.0, 0.25], "twenty", 0), ([0.25, 0.5], "five", 1)] {
            let take = Take {
                duration: 1.0, cut: Some(cut),
                qc: Some(crate::audio::qc::Check { timed: vec![(word.into(), cut[0], cut[1])], ..Default::default() }),
                ..Default::default()
            };
            let result = player_positions("twenty five of 30", &take, "en", false, &[0]).unwrap();
            assert_eq!(result, vec![vec![index]]);
        }
    }

    #[test]
    fn adjacent_numbers_and_rechecked_fragments_keep_their_own_player_intervals() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\n21 22", &[]);
        for (preset, head) in [("off", 0.0), ("acx", 0.8)] {
            project.settings.loudness = preset.into();
            for (text, lang, cut, offset, words, highlights) in [
                ("21 22", "en", [0.0, 0.5], 0.0, vec!["twenty", "one", "twenty", "two"], json!([[head, head + 0.5]])),
                ("21 22", "en", [0.5, 1.0], 0.0, vec!["twenty", "one", "twenty", "two"], json!([null, [head, head + 0.5]])),
                ("twenty five of 30", "en", [0.25, 1.0], 0.25, vec!["five", "of", "thirty"],
                    json!([null, [head, head + 0.25], [head + 0.25, head + 0.5], [head + 0.5, head + 0.75]])),
                ("25 天", "zh", [0.0, 0.25], 0.0, vec!["二十五", "天"], json!([[head, head + 0.25]])),
                ("25 天", "zh", [0.0, 0.75], 0.0, vec!["二", "十", "五", "天"], json!([[head, head + 0.75]])),
                ("1 12", "zh", [0.0, 0.25], 0.0, vec!["一", "十二"], json!([[head, head + 0.25]])),
                ("1 12", "zh", [0.25, 0.5], 0.0, vec!["一", "十二"], json!([null, [head, head + 0.25]])),
                ("1 12", "zh", [0.0, 0.25], 0.0, vec!["二", "十二"], json!([])),
                ("一 十二", "zh", [0.25, 0.5], 0.0, vec!["1", "12"], json!([null, [head, head + 0.25]])),
            ] {
                let block = &mut project.chapters[0].blocks[0];
                block.text = text.into();
                let take = &mut block.takes[0];
                take.spoken_lang = Some(lang.into());
                take.text = text.into();
                take.cut = Some(cut);
                take.qc.as_mut().unwrap().timed = words.iter().enumerate().map(|(i, word)| {
                    let start = offset + i as f64 * 0.25;
                    (word.to_string(), start, start + 0.25)
                }).collect();
                place_book(&p, &pid, &mut project, &[0.0]);
                let output = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
                let player = player_data(&sidecar(&output, "player"));
                let line = &player["blocks"][0];
                assert_eq!(line["text"], text);
                assert_eq!(line["highlights"], highlights, "{text}: {cut:?}");
                let timing: Value = serde_json::from_str(&sidecar(&output, "timings")).unwrap();
                assert_eq!(line["words"], timing["blocks"][0]["words"]);
                let kept = &words[((cut[0] - offset) * 4.0) as usize..((cut[1] - offset) * 4.0) as usize];
                let actual: Vec<_> = line["words"].as_array().unwrap().iter().map(|word| word["word"].as_str().unwrap()).collect();
                assert_eq!(actual, kept);
            }
        }
    }

    #[test]
    fn player_links_only_the_matching_raw_words_between_numeric_anchors() {
        for (lang, text, words, expected) in [
            ("en", "twenty one twenty two", vec!["21", "22"], vec![vec![0, 1], vec![2, 3]]),
            ("en", "twenty five of 25", vec!["five", "of", "twenty", "five"], vec![vec![1], vec![2], vec![3], vec![3]]),
            ("zh", "21 22", vec!["二十一", "二十二"], vec![vec![0], vec![1]]),
            ("zh", "1 12", vec!["一", "十", "二"], vec![vec![0], vec![1], vec![1]]),
            ("zh", "12", vec!["一", "十二"], vec![vec![], vec![0]]),
            ("zh", "25 2", vec!["二", "十", "五", "二"], vec![vec![0], vec![0], vec![0], vec![1]]),
            ("zh", "5 天", vec!["二十五", "天"], vec![vec![], vec![1]]),
        ] {
            let timed = words.iter().enumerate().map(|(i, word)| {
                (word.to_string(), i as f64 * 0.25, (i + 1) as f64 * 0.25)
            }).collect();
            let take = Take {
                duration: 1.0,
                qc: Some(crate::audio::qc::Check { timed, ..Default::default() }),
                ..Default::default()
            };
            let indices = (0..words.len()).collect::<Vec<_>>();
            assert_eq!(player_positions(text, &take, lang, false, &indices).unwrap(), expected);
        }
    }

    #[test]
    fn player_compares_lone_digits_in_the_recording_language() {
        for (lang, word) in [("en", "seven"), ("es", "siete"), ("zh", "七"), ("ru", "семь")] {
            let take = Take {
                duration: 1.0, cut: Some([0.0, 0.5]),
                qc: Some(crate::audio::qc::Check {
                    timed: vec![(word.into(), 0.0, 0.5)], ..Default::default()
                }),
                ..Default::default()
            };
            assert_eq!(player_positions("7", &take, lang, false, &[0]).unwrap(), vec![vec![0]], "{lang}");
        }
    }

    #[test]
    fn clipped_single_digits_match_only_the_equivalent_spoken_word() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\n7 days", &[]);
        project.settings.lang = "en".into();
        for (preset, head) in [("off", 0.0), ("acx", 0.8)] {
            project.settings.loudness = preset.into();
            for (authored, spoken, rechecked, matches) in [
                ("7 days", "seven", false, true),
                ("7 days", "seven", true, true),
                ("seven days", "7", false, true),
                ("7 days", "six", false, false),
            ] {
                let block = &mut project.chapters[0].blocks[0];
                block.text = authored.into();
                let take = &mut block.takes[0];
                take.cut = Some([0.0, 0.5]);
                let timed = &mut take.qc.as_mut().unwrap().timed;
                *timed = vec![(spoken.into(), 0.0, 0.5)];
                if !rechecked {
                    timed.push(("days".into(), 0.5, 1.0));
                }
                place_book(&p, &pid, &mut project, &[0.0]);
                let output = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
                let player = player_data(&sidecar(&output, "player"));
                let line = &player["blocks"][0];
                assert_eq!(line["text"], authored);
                assert_eq!(line["highlights"], if matches { json!([[head, head + 0.5]]) } else { json!([]) });
                let timing: Value = serde_json::from_str(&sidecar(&output, "timings")).unwrap();
                assert_eq!(line["words"], timing["blocks"][0]["words"]);
                assert_eq!(line["words"][0]["word"], spoken);
                let path = p.workspace.join(&pid).join("exports").join(output["subtitle_files"][3].as_str().unwrap());
                let lyrics = fs::read_to_string(path).unwrap();
                assert!(lyrics.ends_with(&format!(">{spoken}")));
                assert!(!lyrics.contains("days"));
            }
        }
    }

    #[test]
    fn normalized_word_keeps_its_authored_position_through_trim_interruption_and_part_cut() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\n21 days\n# B\nNext.", &[]);
        project.settings.lang = "en".into();
        for (preset, head) in [("off", 0.0), ("acx", 0.8)] {
            project.settings.loudness = preset.into();
            for (trim, interrupt, split) in [(true, false, false), (false, true, false), (false, false, true)] {
                let take = &mut project.chapters[0].blocks[0].takes[0];
                take.cut = trim.then_some([0.0, 0.5]);
                take.qc.as_mut().unwrap().timed = vec![
                    ("twenty-one".into(), 0.1, 0.4), ("days".into(), 0.5, 0.9),
                ];
                project.chapters[1].blocks[0].cut_previous = interrupt;
                place_book(&p, &pid, &mut project, &[0.0, 0.5]);
                let opts = ExportOpts { per_chapter: split, ..options() };
                let output = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
                let part = if split { &output["parts"][0] } else { &output };
                let player = player_data(&sidecar(part, "player"));
                let line = &player["blocks"][0];
                assert_eq!(line["text"], "21 days");
                assert_eq!(line["highlights"], json!([[head + 0.1, head + 0.4]]));
                let timing: Value = serde_json::from_str(&sidecar(part, "timings")).unwrap();
                assert_eq!(line["words"], timing["blocks"][0]["words"]);
                assert_eq!(line["words"].as_array().unwrap().len(), 1);
                let path = p.workspace.join(&pid).join("exports").join(part["subtitle_files"][3].as_str().unwrap());
                let lyrics = fs::read_to_string(path).unwrap();
                assert!(lyrics.contains(if preset == "acx" { "<00:00.90>twenty-one" } else { "<00:00.10>twenty-one" }));
                assert!(!lyrics.contains("days"));
                if split {
                    let next = player_data(&sidecar(&output["parts"][1], "player"));
                    let tail = next["blocks"].as_array().unwrap().iter().find(|b| b["continuation"] == true).unwrap();
                    assert_eq!(tail["text"], "days");
                    assert_eq!(tail["highlights"], json!([[head, head + 0.4]]));
                }
            }
        }
    }

    #[test]
    fn rechecked_number_spans_do_not_highlight_a_removed_word_even_at_equal_counts() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\nGo 21", &[]);
        for (preset, head) in [("off", 0.0), ("acx", 0.8)] {
            project.settings.loudness = preset.into();
            for rechecked in [true, false] {
                let take = &mut project.chapters[0].blocks[0].takes[0];
                take.cut = Some([0.5, 1.0]);
                let timed = &mut take.qc.as_mut().unwrap().timed;
                timed.clear();
                if !rechecked {
                    timed.push(("go".into(), 0.0, 0.25));
                }
                timed.extend([("twenty".into(), 0.5, 0.75), ("one".into(), 0.75, 1.0)]);
                place_book(&p, &pid, &mut project, &[0.0]);
                let output = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
                let player = player_data(&sidecar(&output, "player"));
                let line = &player["blocks"][0];
                assert_eq!(line["text"], "Go 21");
                assert_eq!(line["highlights"], json!([null, [head, head + 0.5]]));
                let timing: Value = serde_json::from_str(&sidecar(&output, "timings")).unwrap();
                assert_eq!(line["words"], timing["blocks"][0]["words"]);
                assert_eq!(line["words"].as_array().unwrap().len(), 2);
                let path = p.workspace.join(&pid).join("exports").join(output["subtitle_files"][3].as_str().unwrap());
                assert_eq!(fs::read_to_string(path).unwrap(), if preset == "acx" {
                    "[00:00.80]<00:00.80>twenty <00:01.05>one"
                } else {
                    "[00:00.00]<00:00.00>twenty <00:00.25>one"
                });
            }
        }
    }

    #[test]
    fn split_player_never_guesses_the_carried_words_time_in_the_first_part() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\nOne, two!\n# B\nNext.", &[]);
        project.settings.timeline = true;
        for (chapter, start) in project.chapters.iter_mut().zip([0.0, 0.5]) {
            chapter.blocks[0].start = Some(start);
            chapter.blocks[0].end = Some(start + 1.0);
        }
        let keys = keys_checked(&p, &project).unwrap();
        for b in project.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
            b.takes[0].key = keys[&b.id].clone();
        }
        let opts = ExportOpts { per_chapter: true, ..options() };
        for (preset, head) in [("off", 0.0), ("acx", 0.8)] {
            project.settings.loudness = preset.into();
            for early in [true, false] {
                let words = &mut project.chapters[0].blocks[0].takes[0].qc.as_mut().unwrap().timed;
                words.clear();
                if early {
                    words.push(("one".into(), 0.1, 0.4));
                }
                words.push(("two".into(), 0.5, 0.75));
                crate::speech::save(&p.workspace, &pid, &project).unwrap();
                let output = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
                let first = sidecar(&output["parts"][0], "player");
                let lyrics = |index: usize| {
                    let file = output["parts"][index]["subtitle_files"][3].as_str().unwrap();
                    fs::read_to_string(p.workspace.join(&pid).join("exports").join(file)).unwrap()
                };
                assert_eq!(lyrics(0).is_empty(), !early);
                assert!(!lyrics(0).contains("two"));
                assert_eq!(lyrics(1).matches(">two").count(), 1);
                let data = player_data(&first);
                let cue = &data["blocks"][0];
                assert_eq!(cue["text"], "One, two!");
                assert!(first.contains("line.times = [];"));
                let highlights = cue["highlights"].as_array().unwrap();
                assert_eq!(highlights.len(), usize::from(early));
                if early {
                    assert_eq!(highlights[0], json!([head + 0.1, head + 0.4]));
                }
                let second = player_data(&sidecar(&output["parts"][1], "player"));
                let tail = second["blocks"].as_array().unwrap().iter().find(|b| b["continuation"] == true).unwrap();
                assert_eq!(tail["text"], "two");
                assert_eq!(tail["highlights"], json!([[head, head + 0.25]]));
            }
        }
    }

    #[test]
    fn overlapping_words_follow_audio_without_resetting_global_marks() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nStart.\n# Two\nNext.", &[]);
        project.settings.timeline = true;
        for (i, chapter) in project.chapters.iter_mut().enumerate() {
            let block = &mut chapter.blocks[0];
            let start = i as f64 * 0.5;
            block.start = Some(start);
            block.end = Some(start + 1.0);
        }
        let keys = keys_checked(&p, &project).unwrap();
        for chapter in &mut project.chapters {
            let block = &mut chapter.blocks[0];
            block.takes[0].key = keys[&block.id].clone();
        }
        project.chapters[0].blocks[0].takes[0].qc.as_mut().unwrap().timed.extend([
            ("boundary".into(), 0.5, 0.65), ("late".into(), 0.75, 0.95),
        ]);
        for acx in [false, true] {
            project.settings.loudness = if acx { "acx" } else { "off" }.into();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let opts = ExportOpts { per_chapter: true, ..options() };
            let output = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
            let parts = output["parts"].as_array().unwrap();
            assert_eq!(parts.len(), 2);
            assert_eq!(output["marks"].as_array().unwrap().len(), 2);
            let head = if acx { 0.8 } else { 0.0 };
            let offset = parts[0]["duration"].as_f64().unwrap();
            assert_eq!(parts[1]["marks"][0]["start"], head);
            assert!((output["marks"][1]["start"].as_f64().unwrap() - offset - head).abs() < 1e-6);
            assert!((output["marks"][0]["end"].as_f64().unwrap() - offset - head - 0.5).abs() < 1e-6);
            let timing: Value = serde_json::from_str(&sidecar(&parts[1], "timings")).unwrap();
            let html = sidecar(&parts[1], "player");
            let player = player_data(&html);
            let lines = player["blocks"].as_array().unwrap();
            assert_eq!(lines.len(), 2);
            let tail = lines.iter().find(|line| line["continuation"] == true).unwrap();
            assert_eq!(tail["text"], "boundary late");
            assert_eq!(tail["words"][0]["start"], head);
            assert_eq!(tail["words"][1]["start"], head + 0.25);
            assert!(lines.iter().any(|line| line["text"] == "Next." && line["start"] == head));
            assert!(!html.contains("Start."));
            assert!(html.contains("requestAnimationFrame(highlightTails)"));
            let words: Vec<_> = timing["blocks"].as_array().unwrap().iter()
                .flat_map(|b| b["words"].as_array().unwrap()).collect();
            for (word, start) in [("boundary", head), ("late", head + 0.25)] {
                assert!(!sidecar(&parts[0], "timings").contains(word));
                assert_eq!(words.iter().filter(|w| w["word"] == word).count(), 1);
                let event = words.iter().find(|w| w["word"] == word).unwrap();
                assert_eq!(event["start"], start);
                assert!(sidecar(&parts[1], "player").contains(word));
                let lrc = parts[1]["subtitle_files"][3].as_str().unwrap();
                let path = Path::new(parts[1]["path"].as_str().unwrap()).parent().unwrap().join(lrc);
                assert!(fs::read_to_string(path).unwrap().contains(word));
            }
        }
        let joined = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
        assert_eq!(sidecar(&joined, "chapters"), "00:00:00.800\tOne\n00:00:01.300\tTwo\n");

        // The first audible interval has no recognized starts of its own.
        project.chapters[0].blocks[0].takes[0].qc.as_mut().unwrap().timed.remove(0);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let opts = ExportOpts { per_chapter: true, ..options() };
        let split = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
        let first = &split["parts"][0];
        let timing: Value = serde_json::from_str(&sidecar(first, "timings")).unwrap();
        assert_eq!(timing["blocks"].as_array().unwrap().len(), 1);
        let line = &timing["blocks"][0];
        assert_eq!(line["text"], "Start.");
        assert_eq!(line["start"], 0.8);
        assert_eq!(line["end"], 1.3);
        assert_eq!(line["words"], json!([]));
        assert!(sidecar(first, "player").contains("Start."));
        assert!(sidecar(&split["parts"][1], "timings").contains("boundary"));

        for timed in [vec![], vec![("Start.".to_string(), 0.1, 0.5)]] {
            project.chapters[0].blocks[0].takes[0].qc.as_mut().unwrap().timed = timed;
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let split = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
            let first = &split["parts"][0];
            let second = &split["parts"][1];
            assert!(sidecar(first, "timings").contains("Start."));
            let timing: Value = serde_json::from_str(&sidecar(second, "timings")).unwrap();
            assert_eq!(timing["blocks"].as_array().unwrap().len(), 1);
            assert_eq!(timing["blocks"][0]["text"], "Next.");
            assert_eq!(timing["blocks"][0]["start"], 0.8);
            assert!(!sidecar(second, "player").contains("Start."));
            let lyrics = second["subtitle_files"][3].as_str().unwrap();
            let path = Path::new(second["path"].as_str().unwrap()).parent().unwrap().join(lyrics);
            let lrc = fs::read_to_string(path).unwrap();
            assert!(lrc.contains("Next.") && !lrc.contains("Start."));
        }

        let authored = "Wait, don't go!";
        project.chapters[0].blocks[0].text = authored.into();
        for preset in ["off", "acx"] {
            project.settings.loudness = preset.into();
            let keys = keys_checked(&p, &project).unwrap();
            let block = &mut project.chapters[0].blocks[0];
            block.takes[0].key = keys[&block.id].clone();
            block.takes[0].text = authored.into();
            for words in [
                vec![],
                vec![("wait".to_string(), 0.1, 0.3)],
                vec![("wrong".to_string(), 0.1, 0.7)],
                vec![("wrong".to_string(), 0.1, 0.3), ("carried".to_string(), 0.5, 0.8)],
            ] {
                let carries_word = words.len() == 2;
                project.chapters[0].blocks[0].takes[0].qc.as_mut().unwrap().timed = words;
                crate::speech::save(&p.workspace, &pid, &project).unwrap();
                let split = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
                let first = &split["parts"][0];
                let second = &split["parts"][1];
                let read = |part| serde_json::from_str::<Value>(&sidecar(part, "timings")).unwrap();
                let start = read(first);
                let end = read(second);
                assert_eq!(start["blocks"][0]["text"], authored);
                assert!(sidecar(first, "player").contains(authored));
                assert!(sidecar(first, "subtitles").contains(authored));
                assert!(sidecar(first, "table").contains(authored));
                assert!(!sidecar(second, "player").contains(authored));
                let events = end["blocks"].as_array().unwrap();
                assert_eq!(events.iter().filter(|b| b["text"] == "Next.").count(), 1);
                assert_eq!(events.len(), if carries_word { 2 } else { 1 });
                if carries_word {
                    let words = events.iter().find(|e| e["continuation"] == true).unwrap();
                    assert_eq!(words["text"], "");
                    assert_eq!(words["words"][0]["word"], "carried");
                    assert_eq!(words["words"][0]["start"], if preset == "acx" { 0.8 } else { 0.0 });
                    assert!(sidecar(second, "player").contains("carried"));
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn exclusive_windows_publication_uses_verbatim_paths_beyond_max_path() {
        let root = tempfile::tempdir().unwrap();
        let deep = root.path().join("a".repeat(120)).join("b".repeat(120)).join("workspace");
        fs::create_dir_all(&deep).unwrap();
        let source = deep.join("source.wav");
        let target = deep.join("chapter.wav");
        fs::write(&source, b"first").unwrap();
        let wide = extended_export_path(&target).unwrap();
        assert!(wide.len() > 260);
        assert!(String::from_utf16(&wide).unwrap().starts_with(r"\\?\"));
        move_exclusive(&source, &target).unwrap();
        fs::write(&source, b"second").unwrap();
        assert!(move_exclusive(&source, &target).is_err());
        assert_eq!(fs::read(target).unwrap(), b"first");
        assert_eq!(fs::read(source).unwrap(), b"second");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn linkless_publication_pins_the_renamed_file_and_never_replaces_a_competitor() {
        let root = tempfile::tempdir().unwrap();
        let mut slot = Some(reserve_rollback(root.path()).unwrap());
        let source = root.path().join("staged.wav");
        let target = root.path().join("Book.wav");
        let no_links = |_: &Path, _: &Path| Err(std::io::Error::from_raw_os_error(libc::EOPNOTSUPP));
        fs::write(&source, b"audio").unwrap();
        fs::write(&target, b"other").unwrap();
        assert!(publish_unix_file(source.clone(), &target, no_links).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"other");
        assert_eq!(fs::read(&source).unwrap(), b"audio");
        fs::remove_file(&target).unwrap();
        let pin = publish_unix_file(source.clone(), &target, no_links).unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read(&target).unwrap(), b"audio");
        rollback_file(&pin, &target, &mut slot).unwrap();
        assert!(!target.exists());
        fs::write(&source, b"audio").unwrap();
        let pin = publish_unix_file(source.clone(), &target, no_links).unwrap();
        fs::remove_file(&target).unwrap();
        fs::write(&target, b"replacement").unwrap();
        rollback_file(&pin, &target, &mut slot).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"replacement");
        let mut batch = Vec::new();
        for i in 0..300 {
            let path = root.path().join(format!("part-{i}"));
            fs::write(&source, b"audio").unwrap();
            let record = publish_unix_file(source.clone(), &path, no_links).unwrap();
            assert!(matches!(record, PublishedFile::Moved { .. }));
            batch.push((record, path));
        }
        let reserved = slot.as_ref().unwrap().path().to_owned();
        for (record, path) in batch.iter().rev() {
            rollback_file(record, path, &mut slot).unwrap();
            assert!(!path.exists());
            assert!(reserved.join("file").is_file());
        }
    }

    #[test]
    fn racing_file_and_clip_directory_creation_never_replace_the_competitor() {
        for directory in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let dest = root.path().join("exports");
            let stage = root.path().join("stage");
            fs::create_dir(&stage).unwrap();
            let name = if directory { "Book" } else { "Book.wav" };
            let write = |path: PathBuf, bytes: &[u8]| {
                if directory {
                    fs::create_dir(&path).unwrap();
                    fs::write(path.join("001.wav"), bytes).unwrap();
                } else {
                    fs::write(path, bytes).unwrap();
                }
            };
            write(stage.join(name), b"new");
            let result = publish_checked(&stage, &dest, &[name.to_owned()], |_| {
                write(dest.join(name), b"competitor");
                Ok(())
            });
            assert!(result.is_err());
            let path = if directory { "Book/001.wav" } else { name };
            assert_eq!(fs::read(dest.join(path)).unwrap(), b"competitor");
            assert_eq!(fs::read(stage.join(path)).unwrap(), b"new");
        }
    }

    #[test]
    fn publication_failure_and_cancellation_only_roll_back_owned_files() {
        for cancel in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let dest = root.path().join("exports");
            let stage = root.path().join("stage");
            fs::create_dir(&stage).unwrap();
            let files = ["Book.wav", "Book.srt", "Book.csv", "Book.sha256"].map(String::from);
            for name in &files {
                fs::write(stage.join(name), b"new").unwrap();
            }
            let result = publish_checked(&stage, &dest, &files, |i| {
                if i == 3 {
                    assert!(files[..3].iter().all(|name| dest.join(name).is_file()));
                    fs::rename(dest.join("Book.srt"), root.path().join("moved.srt")).unwrap();
                    fs::write(dest.join("Book.srt"), b"other").unwrap();
                    if cancel {
                        return Err("cancelled".into());
                    }
                    fs::write(dest.join("Book.sha256"), b"raced").unwrap();
                }
                Ok(())
            });
            let error = result.unwrap_err();
            assert!(!dest.join("Book.wav").exists(), "{error}");
            assert!(!dest.join("Book.csv").exists(), "{error}");
            assert_eq!(fs::read(dest.join("Book.srt")).unwrap(), b"other");
            assert_eq!(fs::read(root.path().join("moved.srt")).unwrap(), b"new");
            if cancel {
                assert_eq!(error, "cancelled");
                assert!(!dest.join("Book.sha256").exists());
            } else {
                assert_eq!(fs::read(dest.join("Book.sha256")).unwrap(), b"raced");
            }
        }
    }

    #[test]
    fn publication_stops_halfway_without_replacing_previous_artifacts() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("exports");
        let stage = root.path().join("stage");
        fs::create_dir(&stage).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("previous.wav"), b"previous").unwrap();
        let files = ["01.wav", "01.srt", "02.wav", "02.srt"].map(String::from);
        for name in &files {
            fs::write(stage.join(name), b"new").unwrap();
        }
        let error = publish_checked(&stage, &dest, &files, |i| {
            if i == 2 {
                assert!(files[..2].iter().all(|name| dest.join(name).is_file()));
                return Err(crate::jobs::CANCELLED.to_string());
            }
            Ok(())
        }).unwrap_err();
        assert_eq!(error, crate::jobs::CANCELLED);
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
        assert_eq!(fs::read(dest.join("previous.wav")).unwrap(), b"previous");
    }

    #[tokio::test]
    async fn cancellation_at_encoding_progress_or_after_encoding_precedes_verification() {
        use crate::jobs::{JobKind, JobMeta, JobQueue, CANCELLED};
        use std::time::Duration;
        use tokio::sync::oneshot;

        // Codec callbacks are function pointers; the gate belongs only to the
        // blocking job thread, not other exports running in parallel.
        thread_local! {
            static GATE: std::cell::RefCell<Option<(oneshot::Sender<bool>, std::sync::mpsc::Receiver<()>)>> =
                const { std::cell::RefCell::new(None) };
        }
        fn pause(encoded: bool) {
            let (ready, release) = GATE.with(|gate| gate.take().unwrap());
            ready.send(encoded).unwrap();
            release.recv_timeout(Duration::from_secs(10)).unwrap();
        }

        let queue = JobQueue::new();
        for after_encoding in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, mut project) = book(root.path(), "# A\nFirst.\n# B\nSecond.", &[]);
            project.settings.loudness = "acx".into();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let exports = p.workspace.join(&pid).join("exports");
            fs::create_dir_all(&exports).unwrap();
            fs::write(exports.join("previous.wav"), b"previous").unwrap();
            let (ready, reached) = oneshot::channel();
            let (resume, release) = std::sync::mpsc::channel();
            let (raw, observed) = oneshot::channel();
            let job = Box::new(move |_: crate::jobs::ProgressFn| {
                GATE.with(|gate| assert!(gate.replace(Some((ready, release))).is_none()));
                let codec = ExportCodec {
                    encode: |audio, target, _, _, _, _| {
                        write_mono_f32(target, audio, SR)?;
                        pause(true);
                        Ok(())
                    },
                    decode: |src, _, rate| {
                        assert!(rate.is_some(), "verification ran after cancellation");
                        read_mono_f32(src)
                    },
                    ..PCM
                };
                let opts = ExportOpts { per_chapter: true, ..options() };
                let result = export_with(&p, &pid, &opts, &|event| {
                    if !after_encoding && event["pct"] == 94 {
                        pause(false);
                    }
                }, &codec);
                raw.send(result.as_ref().err().cloned()).unwrap();
                result
            });
            let (id, delivered) = queue.enqueue_awaitable(JobMeta::new(JobKind::Export, None), job).await.unwrap();
            let encoded = tokio::time::timeout(Duration::from_secs(10), reached).await.unwrap().unwrap();
            assert_eq!(encoded, after_encoding);
            queue.cancel(&id).await.unwrap();
            resume.send(()).unwrap();
            assert_eq!(observed.await.unwrap().as_deref(), Some(CANCELLED));
            assert_eq!(delivered.await.unwrap().unwrap_err(), CANCELLED);
            assert_eq!(fs::read_dir(&exports).unwrap().count(), 1);
            assert_eq!(fs::read(exports.join("previous.wav")).unwrap(), b"previous");
        }
    }

    #[test]
    fn shared_take_decodes_once_and_each_published_part_is_readable_immediately() {
        thread_local! {
            static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
            static WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\nFirst.\n# B\nSecond.\n# C\nThird.\n# D\nFourth.", &[]);
        let shared = project.chapters[0].blocks[0].takes[0].file.clone();
        for chapter in &mut project.chapters {
            chapter.blocks[0].takes[0].file.clone_from(&shared);
        }
        project.chapters[0].blocks[0].pause_ms = Some(2500);
        let request = ExportRequest {
            scope: Some(ExportScope::Blocks(project.blocks().map(|b| b.id.clone()).collect())),
            ..Default::default()
        };
        for per_block in [false, true] {
            for format in ["wav", "mp3"] {
                READS.set(0);
                WRITES.set(0);
                let acx = format == "mp3";
                project.settings.loudness = if acx { "acx" } else { "off" }.into();
                let keys = keys_checked(&p, &project).unwrap();
                for chapter in &mut project.chapters {
                    let block = &mut chapter.blocks[0];
                    block.takes[0].key = keys[&block.id].clone();
                }
                crate::speech::save(&p.workspace, &pid, &project).unwrap();
                let opts = ExportOpts { per_chapter: !per_block, per_block, format: format.into(), ..options() };
                let codec = ExportCodec {
                    decode: |path, _, rate| {
                        if rate.is_some() {
                            READS.set(READS.get() + 1);
                        }
                        read_mono_f32(path)
                    },
                    encode: |audio, target, _, opts, acx, _| {
                        WRITES.set(WRITES.get() + 1);
                        assert_eq!(acx, opts.format == "mp3");
                        let mut pcm = audio.to_vec();
                        if acx && WRITES.get() == 2 {
                            pcm.iter_mut().for_each(|s| *s *= 0.1);
                        }
                        write_mono_f32(target, &pcm, SR)
                    },
                    ..PCM
                };
                let events = std::cell::RefCell::new(Vec::new());
                let output = export_with_request_codec(&p, &pid, &opts, &request, &|event| {
                    if event["stage"] != "speech_export_part" { return; }
                    let index = events.borrow().len() + 1;
                    assert_eq!(WRITES.get(), index);
                    assert_eq!(event["part_index"], index);
                    assert_eq!(event["part_total"], 4);
                    let part = &event["part"];
                    let (audio, rate) = read_mono_f32(Path::new(part["path"].as_str().unwrap())).unwrap();
                    assert_eq!(part["duration"], audio.len() as f64 / rate as f64);
                    if acx {
                        assert_eq!(part["acx"], json!(crate::speech::acx::report(&audio, rate).unwrap()));
                        assert_eq!(part["acx"]["passed"], index != 2);
                    } else if !per_block && index == 1 {
                        assert_eq!(part["duration"], 3.5);
                        assert!(audio[SR as usize..].iter().all(|&s| s == 0.0));
                    }
                    if !per_block {
                        for key in ["subtitles", "recipe", "table", "timings", "player"] {
                            assert!(!sidecar(part, key).is_empty());
                        }
                    }
                    events.borrow_mut().push(event);
                }, &codec).unwrap();
                assert_eq!(READS.get(), 1);
                assert_eq!(events.borrow().len(), 4);
                for (i, event) in events.into_inner().into_iter().enumerate() {
                    assert_eq!(event["export_id"], output["export_id"]);
                    if !per_block || acx {
                        assert_eq!(event["part"], output["parts"][i]);
                    }
                }
            }
        }
    }

    #[test]
    fn clip_retry_uses_original_ordinal_without_publishing_the_other_clips() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# A\nFirst.\n\nSecond.\n\nThird.", &[]);
        let shared = project.chapters[0].blocks[0].takes[0].file.clone();
        for b in &mut project.chapters[0].blocks {
            b.takes[0].file.clone_from(&shared);
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let opts = ExportOpts { per_block: true, ..options() };
        let mut request = ExportRequest { template: Some("{n} {text}".into()), ..Default::default() };
        let output = export_with_request_codec(&p, &pid, &opts, &request, &|_| {}, &PCM).unwrap();
        let folder = Path::new(output["folder"].as_str().unwrap());
        let original = fs::read(folder.join("002 Second.wav")).unwrap();
        request.retry = Some(ExportRetry { export_id: output["export_id"].as_str().unwrap().into(), part_index: 2 });
        let retry = export_with_request_codec(&p, &pid, &opts, &request, &|event| {
            if event["stage"] == "speech_export_part" {
                assert_eq!(event["part_index"], 2);
                assert_eq!(event["part_total"], 3);
            }
        }, &PCM).unwrap();
        assert_eq!(retry["files"], json!(["Book (2)/002 Second.wav"]));
        let copy = Path::new(retry["folder"].as_str().unwrap());
        assert_eq!(fs::read_dir(copy).unwrap().count(), 4);
        assert!(copy.join("clips.sources.json").is_file());
        assert!(copy.join("clips.sha256").is_file());
        assert_eq!(fs::read(copy.join("002 Second.wav")).unwrap(), original);
        assert_eq!(fs::read(folder.join("002 Second.wav")).unwrap(), original);
        let recipe: Value = serde_json::from_slice(&fs::read(copy.join("recipe.json")).unwrap()).unwrap();
        assert_eq!(recipe["blocks"][0]["block"], project.chapters[0].blocks[1].id);
        let events = std::cell::Cell::new(0);
        let error = export_with(&p, &pid, &opts, &|event| {
            if event["stage"] == "speech_export_part" {
                events.set(events.get() + 1);
                fs::write(takes_dir(&p, &pid).join(&shared), b"changed").unwrap();
            }
        }, &PCM).unwrap_err();
        assert!(error.contains("source changed"));
        assert_eq!(events.get(), 1);
    }

    #[test]
    fn sidecar_failure_and_scoped_retry_preserve_neighbours_and_reject_changed_inputs() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, project) = book(root.path(), "# A\nOutside.\n# B\nFirst.\n# C\nSecond.\n# D\nThird.", &[0]);
        let opts = ExportOpts { per_chapter: true, stems: true, ..options() };
        let mut request = ExportRequest {
            scope: Some(ExportScope::Blocks(project.blocks().skip(1).map(|b| b.id.clone()).collect())),
            template: Some("{n} {chapter}".into()), ..Default::default()
        };
        let codec = ExportCodec {
            encode: |audio, target, _, _, _, _| {
                if target.ends_with("03 C.wav") {
                    fs::create_dir(target.with_extension("csv")).unwrap();
                }
                write_mono_f32(target, audio, SR)
            },
            ..PCM
        };
        let events = std::cell::RefCell::new(Vec::new());
        let error = export_with_request_codec(&p, &pid, &opts, &request, &|event| {
            if event["stage"] == "speech_export_part" { events.borrow_mut().push(event); }
        }, &codec).unwrap_err();
        assert!(error.contains("03 C.csv"), "{error}");
        let events = events.into_inner();
        assert_eq!(events.len(), 1);
        let dir = p.workspace.join(&pid).join("exports");
        let original = fs::read(dir.join("02 B.wav")).unwrap();
        assert!(!dir.join("03 C.wav").exists());
        fs::write(dir.join("03 C.srt"), b"other").unwrap();
        request.retry = Some(ExportRetry { export_id: events[0]["export_id"].as_str().unwrap().into(), part_index: 2 });
        let retry = export_with_request_codec(&p, &pid, &opts, &request, &|event| {
            if event["stage"] == "speech_export_part" {
                assert_eq!(event["part_index"], 2);
                assert_eq!(event["part_total"], 3);
            }
        }, &PCM).unwrap();
        assert_eq!(retry["parts"].as_array().unwrap().len(), 1);
        assert_eq!(retry["file"], "03 C (2).wav");
        assert_eq!(retry["chapter_number"], 3);
        assert_eq!(retry["export_id"], events[0]["export_id"]);
        let recipe: Value = serde_json::from_str(&sidecar(&retry, "recipe")).unwrap();
        assert_eq!(recipe["export"]["part"], 2);
        assert_eq!(recipe["export"]["parts"], 3);
        assert!(dir.join(retry["stems"].as_str().unwrap()).is_file());
        assert_eq!(fs::read(dir.join("02 B.wav")).unwrap(), original);
        assert!(!dir.join("02 B (2).wav").exists());
        assert!(!dir.join("04 D.wav").exists());
        assert_eq!(fs::read(dir.join("03 C.srt")).unwrap(), b"other");
        let changed = ExportRequest { template: None, ..request.clone() };
        assert!(export_with_request_codec(&p, &pid, &opts, &changed, &|_| panic!("wrong plan"), &PCM).is_err());
        let source = takes_dir(&p, &pid).join(&project.chapters[2].blocks[0].takes[0].file);
        write_mono_f32(&source, &vec![0.1; SR as usize], SR).unwrap();
        assert!(export_with_request_codec(&p, &pid, &opts, &request, &|_| panic!("stale"), &PCM).is_err());
    }

    #[tokio::test]
    async fn cancellation_after_ready_part_is_not_done() {
        use crate::jobs::{JobKind, JobMeta, JobQueue, CANCELLED};
        let queue = JobQueue::new();
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = book(root.path(), "# A\nFirst.\n# B\nSecond.", &[]);
        let dir = p.workspace.join(&pid).join("exports");
        let (ready, reached) = tokio::sync::oneshot::channel();
        let (resume, release) = std::sync::mpsc::channel();
        let job: crate::jobs::JobFn = Box::new(move |progress| {
            let sender = std::cell::RefCell::new(Some(ready));
            export_with(&p, &pid, &ExportOpts { per_chapter: true, ..options() }, &|event| {
                progress(event.clone());
                if event["stage"] == "speech_export_part" {
                    sender.take().unwrap().send(event).unwrap();
                    release.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
                }
            }, &PCM)
        });
        let (id, result) = queue.enqueue_awaitable(JobMeta::new(JobKind::Export, None), job).await.unwrap();
        let first = reached.await.unwrap();
        assert_eq!(first["part_index"], 1);
        assert!(sidecar(&first["part"], "subtitles").contains("First."));
        let mut live = queue.subscribe(&id).await.unwrap();
        assert_eq!(live.first.unwrap()["type"], "progress");
        queue.cancel(&id).await.unwrap();
        resume.send(()).unwrap();
        assert_eq!(result.await.unwrap().unwrap_err(), CANCELLED);
        assert_eq!(live.rx.try_recv().unwrap()["type"], "cancelled");
        assert!(dir.join("01 Book - A.wav").is_file());
        assert!(!dir.join("02 Book - B.wav").exists());
        assert!(!dir.join("Book.sha256").exists());
    }

    #[test]
    fn later_failure_preserves_previous_files_and_sidecars() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro.part\nFirst.\n# Intro\nSecond.", &[]);
        project.settings.export_name = "{chapter}".into();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let dir = p.workspace.join(&pid).join("exports");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("Intro.part.srt"), b"previous").unwrap();
        let opts = ExportOpts { per_chapter: true, ..options() };
        let codec = ExportCodec {
            encode: |audio, target, _, _, _, meta| {
                if meta.title == "02 Intro" {
                    return Err("codec failure".into());
                }
                assert!(target.ends_with("Intro.part (2).wav"));
                write_mono_f32(target, audio, SR)
            },
            ..PCM
        };
        assert_eq!(export_with(&p, &pid, &opts, &|_| {}, &codec).unwrap_err(), "codec failure");
        assert!(dir.join("Intro.part (2).wav").is_file());
        assert!(dir.join("Intro.part (2).srt").is_file());
        assert!(!dir.join("Intro.wav").exists());
        assert!(!dir.join("Book.sha256").exists());
        assert_eq!(fs::read(dir.join("Intro.part.srt")).unwrap(), b"previous");
    }

    fn own_fragment_audio() -> (Vec<f32>, Vec<f32>) {
        let from = export_sample(0.25);
        let to = export_sample(2.75);
        let mut source = vec![0.0; 3 * SR as usize];
        source[..from].fill(0.75);
        source[to..].fill(-0.75);
        let tone: Vec<f32> = (0..7200).map(|i| 0.3 * (i as f32 * 0.17).sin()).collect();
        source[from + 3600..from + 10_800].copy_from_slice(&tone);
        source[from + 46_800..from + 54_000].copy_from_slice(&tone);
        let expected = source[from..to].to_vec();
        (source, expected)
    }

    #[test]
    fn own_fragment_render_keeps_cut_pause_samples_length_and_word_times() {
        let root = tempfile::tempdir().unwrap();
        let (_, _, mut project) = book(root.path(), "# One\nOne two.\n# Two\nNext.", &[]);
        project.settings.tidy_pauses = true;
        let (source, expected) = own_fragment_audio();
        assert_eq!(expected.len(), 60_000);
        let mut block = project.chapters[0].blocks[0].clone();
        block.takes[0].source = "own-fragment".into();
        block.takes[0].duration = 3.0;
        block.takes[0].cut = Some([0.25, 2.75]);
        block.takes[0].qc = Some(crate::audio::qc::Check {
            text_checked: true,
            passed: true,
            timed: vec![("one".into(), 0.45, 0.65), ("two".into(), 2.25, 2.45)],
            ..Default::default()
        });

        for text in ["One two.", "One [pause 2s] two."] {
            block.text = text.into();
            block.takes[0].source = "own-fragment".into();
            let mut placer = Placer::new(&project, SR);
            let rendered = render_samples(&mut placer, &block, &block.takes[0], source.clone()).unwrap();
            assert_eq!(rendered.samples, expected, "{text}");
            assert_eq!(rendered.at, 0);
            assert!(!rendered.trimmed_words);
            assert_eq!(rendered.word_indices, vec![0, 1]);
            assert_eq!(rendered.words.len(), 2);
            assert_eq!(rendered.words[0].0, "one");
            assert!((rendered.words[0].1 - 0.20).abs() < 1e-9);
            assert!((rendered.words[0].2 - 0.40).abs() < 1e-9);
            assert_eq!(rendered.words[1].0, "two");
            assert!((rendered.words[1].1 - 2.00).abs() < 1e-9);
            assert!((rendered.words[1].2 - 2.20).abs() < 1e-9);
            assert!(rendered.samples[10_800..46_800].iter().all(|sample| *sample == 0.0));

            block.takes[0].source = "fragment".into();
            let mut placer = Placer::new(&project, SR);
            let ordinary = render_samples(&mut placer, &block, &block.takes[0], source.clone()).unwrap();
            assert!(ordinary.samples.len() < expected.len(), "{text}");
        }
    }

    #[test]
    fn own_fragment_export_preserves_cut_across_whole_chapter_clip_and_part_paths() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# One\nOne two.\n# Two\nNext.", &[]);
        let (source, expected) = own_fragment_audio();
        let take_file = project.chapters[0].blocks[0].takes[0].file.clone();
        let take_path = takes_dir(&p, &pid).join(&take_file);
        write_mono_f32(&take_path, &source, SR).unwrap();
        let bytes = fs::metadata(&take_path).unwrap().len();
        let second_file = project.chapters[1].blocks[0].takes[0].file.clone();
        let second = read_mono_f32(&takes_dir(&p, &pid).join(second_file)).unwrap().0;
        let take = &mut project.chapters[0].blocks[0].takes[0];
        take.source = "own-fragment".into();
        take.duration = 3.0;
        take.bytes = bytes;
        take.cut = Some([0.25, 2.75]);
        take.qc = Some(crate::audio::qc::Check {
            text_checked: true,
            passed: true,
            timed: vec![("one".into(), 0.45, 0.65), ("two".into(), 2.25, 2.45)],
            ..Default::default()
        });
        project.settings.tidy_pauses = true;
        let place = |project: &mut SpeechProject, second_start: f64| {
            project.settings.timeline = true;
            project.chapters[0].blocks[0].start = Some(0.0);
            project.chapters[0].blocks[0].end = Some(expected.len() as f64 / SR as f64);
            project.chapters[1].blocks[0].start = Some(second_start);
            project.chapters[1].blocks[0].end = Some(second_start + 1.0);
            let keys = keys_checked(&p, project).unwrap();
            for block in project.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
                block.takes[0].key = keys[&block.id].clone();
            }
            crate::speech::save(&p.workspace, &pid, project).unwrap();
        };
        place(&mut project, expected.len() as f64 / SR as f64);

        for acx in [false, true] {
            project.settings.loudness = if acx { "acx" } else { "off" }.into();
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let padding = if acx { crate::speech::acx::padding(SR) } else { 0 };
            let head = if acx { crate::speech::acx::HEAD } else { 0.0 };

            let whole = export_with(&p, &pid, &options(), &|_| {}, &PCM).unwrap();
            let audio = read_mono_f32(Path::new(whole["path"].as_str().unwrap())).unwrap().0;
            assert_eq!(audio.len(), expected.len() + second.len() + padding);
            if !acx {
                assert_eq!(&audio[..expected.len()], expected.as_slice());
                assert_eq!(&audio[expected.len()..], second.as_slice());
            }
            let timing: Value = serde_json::from_str(&sidecar(&whole, "timings")).unwrap();
            let words = timing["blocks"][0]["words"].as_array().unwrap();
            assert_eq!(words.len(), 2);
            assert!((words[0]["start"].as_f64().unwrap() - head - 0.20).abs() < 1e-9);
            assert!((words[0]["end"].as_f64().unwrap() - head - 0.40).abs() < 1e-9);
            assert!((words[1]["start"].as_f64().unwrap() - head - 2.00).abs() < 1e-9);
            assert!((words[1]["end"].as_f64().unwrap() - head - 2.20).abs() < 1e-9);
            assert!(sidecar(&whole, "subtitles").contains("One two."));

            let clips = export_with(&p, &pid, &ExportOpts { per_block: true, ..options() }, &|_| {}, &PCM).unwrap();
            let clip_path = p.workspace.join(&pid).join("exports").join(clips["files"][0].as_str().unwrap());
            let clipped = read_mono_f32(&clip_path).unwrap().0;
            assert_eq!(clipped.len(), expected.len() + padding);
            if !acx {
                assert_eq!(clipped, expected);
            }

            let chapters = export_with(&p, &pid, &ExportOpts { per_chapter: true, ..options() }, &|_| {}, &PCM).unwrap();
            let parts = chapters["parts"].as_array().unwrap();
            assert_eq!(parts.len(), 2);
            let chapter = read_mono_f32(Path::new(parts[0]["path"].as_str().unwrap())).unwrap().0;
            assert_eq!(chapter.len(), expected.len() + padding);
            if !acx {
                assert_eq!(chapter, expected);
            }
        }

        project.settings.loudness = "off".into();
        place(&mut project, 62.0);
        let output = export_with(&p, &pid, &ExportOpts { part_minutes: Some(1), ..options() }, &|_| {}, &PCM).unwrap();
        let parts = output["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        let part = read_mono_f32(Path::new(parts[0]["path"].as_str().unwrap())).unwrap().0;
        assert_eq!(part.len(), export_sample(62.0));
        assert_eq!(&part[..expected.len()], expected.as_slice());
    }

    #[test]
    fn scope_preserves_book_order_original_chapter_numbers_and_qc() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, project) = book(
            root.path(),
            "# Intro\nFirst.\n\nOutside.\n# Intro\nMiddle.\n# Third\nLast.",
            &[1],
        );
        let ids: Vec<String> = project.blocks().map(|b| b.id.clone()).collect();
        assert_eq!(ids.len(), 4);

        let selected_scope = ExportScope::Blocks(vec![ids[3].clone(), ids[2].clone()]);
        let request = ExportRequest {
            scope: Some(selected_scope.clone()),
            template: None,
            subfolder: None,
            retry: None,
        };
        let (selected, skipped, _) = plan_export_with(&p, &pid, &project, &options(), &request, None).unwrap();
        assert_eq!((selected.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), skipped),
            (vec![ids[2].as_str(), ids[3].as_str()], 0));
        assert!(plan_export_with(
            &p, &pid, &project, &options(),
            &ExportRequest { scope: Some(ExportScope::Range { first: ids[0].clone(), last: ids[2].clone() }), ..request.clone() },
            None,
        ).is_err(), "a pending block inside an inclusive range must block the export");
        let (selected, _, _) = plan_export_with(
            &p, &pid, &project, &options(),
            &ExportRequest { scope: Some(ExportScope::Range { first: ids[2].clone(), last: ids[3].clone() }), ..request.clone() },
            None,
        ).unwrap();
        assert_eq!(selected.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), vec![ids[2].as_str(), ids[3].as_str()]);
        assert!(plan_export_with(&p, &pid, &project, &options(), &ExportRequest::default(), None).is_err());

        let chapters = export_with_request_codec(
            &p, &pid, &ExportOpts { per_chapter: true, ..options() }, &request, &|_| {}, &PCM,
        ).unwrap();
        let parts = chapters["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["chapter_number"], 2);
        assert_eq!(parts[1]["chapter_number"], 3);
        assert_eq!(parts[0]["chapter_title"], "Intro");
        assert_eq!(parts[1]["chapter_title"], "Third");
        assert!(parts[0]["file"].as_str().unwrap().starts_with("02 Book - Intro"));
        assert!(parts[1]["file"].as_str().unwrap().starts_with("03 Book - Third"));
        let first_recipe: Value = serde_json::from_str(&sidecar(&chapters["parts"][0], "recipe")).unwrap();
        let second_recipe: Value = serde_json::from_str(&sidecar(&chapters["parts"][1], "recipe")).unwrap();
        assert_eq!(first_recipe["blocks"][0]["block"], ids[2]);
        assert_eq!(second_recipe["blocks"][0]["block"], ids[3]);

        let clips = export_with_request_codec(
            &p, &pid,
            &ExportOpts { per_block: true, ..options() },
            &ExportRequest { scope: Some(ExportScope::Blocks(vec![ids[3].clone(), ids[0].clone()])), ..request.clone() },
            &|_| {}, &PCM,
        ).unwrap();
        assert_eq!(clips["files"], json!(["Book/001 First.wav", "Book/002 Last.wav"]));
        let recipe_path = p.workspace.join(&pid).join("exports").join(clips["recipe"].as_str().unwrap());
        let recipe: Value = serde_json::from_slice(&fs::read(recipe_path).unwrap()).unwrap();
        assert_eq!(recipe["blocks"][0]["block"], ids[0]);
        assert_eq!(recipe["blocks"][0]["chapter_number"], 1);
        assert_eq!(recipe["blocks"][1]["block"], ids[3]);
        assert_eq!(recipe["blocks"][1]["chapter_number"], 3);

        let mut hidden = project;
        hidden.chapters[2].blocks[0].hidden = true;
        let (selected, skipped, _) = plan_export_with(
            &p, &pid, &hidden, &options(),
            &ExportRequest { scope: Some(selected_scope), ..request },
            None,
        ).unwrap();
        assert_eq!((selected.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), skipped),
            (vec![ids[2].as_str()], 0));
    }

    #[test]
    fn noncontiguous_selection_does_not_inherit_an_unselected_neighbours_interruption() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Intro\nFirst.\n\nMiddle.\n\nLast.", &[]);
        let ids: Vec<String> = project.blocks().map(|b| b.id.clone()).collect();
        project.chapters[0].blocks[0].pause_ms = Some(-500);
        project.chapters[0].blocks[2].cut_previous = true;
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let request = ExportRequest {
            scope: Some(ExportScope::Blocks(vec![ids[2].clone(), ids[0].clone()])),
            template: None,
            subfolder: None,
            retry: None,
        };
        let output = export_with_request_codec(&p, &pid, &options(), &request, &|_| {}, &PCM).unwrap();
        let mix = read_mono_f32(Path::new(output["path"].as_str().unwrap())).unwrap().0;
        let first = read_mono_f32(&takes_dir(&p, &pid).join(project.chapters[0].blocks[0].takes[0].file.as_str())).unwrap().0;
        let last = read_mono_f32(&takes_dir(&p, &pid).join(project.chapters[0].blocks[2].takes[0].file.as_str())).unwrap().0;
        let at = export_sample(0.5);
        assert_eq!(mix.len(), first.len() + last.len() / 2);
        let sample = at + 6_000;
        assert!((mix[sample] - (first[sample] + last[6_000])).abs() < 1e-6);
    }

    #[test]
    fn template_subfolder_safe_ids_collision_and_redirect_guard() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, project) = book(root.path(), "# Intro\nFirst.\n# Intro\nSecond.\n# Third\nThird.", &[]);
        let ids: Vec<String> = project.blocks().map(|b| b.id.clone()).collect();
        let exports_root = p.workspace.join(&pid).join("exports");
        let nested = exports_root.join("Nested").join("Set");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("02 Book Intro.wav"), b"old").unwrap();
        fs::write(nested.join("02 Book Intro.wav.recipe.json"), b"old recipe").unwrap();
        fs::write(exports_root.join("Book.wav"), b"root").unwrap();

        let request = ExportRequest {
            scope: Some(ExportScope::Blocks(vec![ids[1].clone()])),
            template: Some("{n} {project} {chapter}".into()),
            subfolder: Some("Nested/Set".into()),
            retry: None,
        };
        let output = export_with_request_codec(&p, &pid, &options(), &request, &|_| {}, &PCM).unwrap();
        let id = output["file"].as_str().unwrap();
        assert_ne!(id, "02 Book Intro (2).wav");
        assert!(crate::speech::naming::safe_file(id));
        assert_eq!(
            crate::speech::naming::resolve_export_id(id).unwrap(),
            vec!["Nested".to_string(), "Set".to_string(), "02 Book Intro (2).wav".to_string()]
        );
        assert_eq!(PathBuf::from(output["path"].as_str().unwrap()), nested.join("02 Book Intro (2).wav"));
        assert!(nested.join("02 Book Intro (2).wav").is_file());
        assert!(nested.join("02 Book Intro (2).wav.recipe.json").is_file());
        assert_eq!(fs::read(nested.join("02 Book Intro.wav")).unwrap(), b"old");
        assert_eq!(fs::read(nested.join("02 Book Intro.wav.recipe.json")).unwrap(), b"old recipe");
        assert_eq!(fs::read(exports_root.join("Book.wav")).unwrap(), b"root");
        for key in ["recipe", "manifest"] {
            let id = output[key].as_str().unwrap_or_else(|| panic!("missing {key}: {output}"));
            assert!(crate::speech::naming::safe_file(id), "{key}: {id}");
        }

        for (template, subfolder) in [
            (Some("{speaker}"), None),
            (Some("{project} {unknown}"), None),
            (None, Some("../outside")),
            (None, Some("Nested/CON")),
            (None, Some("/absolute")),
        ] {
            let bad = ExportRequest {
                scope: Some(ExportScope::Blocks(vec![ids[0].clone()])),
                template: template.map(str::to_string),
                subfolder: subfolder.map(str::to_string),
                retry: None,
            };
            assert!(validate_export_request(&project, &options(), &bad).is_err(), "{bad:?}");
        }
        let case_collision = ExportRequest {
            scope: Some(ExportScope::Blocks(vec![ids[0].clone()])),
            template: None,
            subfolder: Some("nested/Set".into()),
            retry: None,
        };
        let error = export_with_request_codec(&p, &pid, &options(), &case_collision, &|_| {}, &PCM).unwrap_err();
        assert!(error.contains("case collision"), "{error}");

        let clips = export_with_request_codec(
            &p, &pid,
            &ExportOpts { per_block: true, ..options() },
            &ExportRequest {
                scope: Some(ExportScope::Blocks(vec![ids[2].clone(), ids[0].clone()])),
                template: Some("{n} {block}".into()),
                subfolder: Some("Clips/Set".into()),
                retry: None,
            },
            &|_| {}, &PCM,
        ).unwrap();
        let files = clips["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        for file in files {
            let id = file.as_str().unwrap();
            assert!(crate::speech::naming::safe_file(id));
            let parts = crate::speech::naming::resolve_export_id(id).unwrap();
            assert_eq!(parts[0].as_str(), "Clips");
            assert_eq!(parts[1].as_str(), "Set");
            assert!(export_directory(&exports_root, &parts).is_file());
        }
        let recipe_id = clips["recipe"].as_str().unwrap();
        let recipe_parts = crate::speech::naming::resolve_export_id(recipe_id).unwrap();
        let recipe: Value = serde_json::from_slice(&fs::read(export_directory(&exports_root, &recipe_parts)).unwrap()).unwrap();
        assert_eq!(recipe["blocks"][0]["block"], ids[0]);
        assert_eq!(recipe["blocks"][0]["chapter_number"], 1);
        assert_eq!(recipe["blocks"][1]["block"], ids[2]);
        assert_eq!(recipe["blocks"][1]["chapter_number"], 3);

        #[cfg(unix)]
        use std::os::unix::fs::symlink as symlink_dir;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir;
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let redirected = exports_root.join("Redirected");
        let linked = symlink_dir(&outside, &redirected);
        #[cfg(windows)]
        let linked = linked.and_then(|()| {
            if redirected.symlink_metadata().map(|m| !m.file_type().is_symlink()).unwrap_or(true) {
                Err(std::io::Error::from_raw_os_error(1314))
            } else {
                Ok(())
            }
        });
        if linked.is_ok() {
            let error = export_with_request_codec(
                &p, &pid, &options(),
                &ExportRequest {
                    scope: Some(ExportScope::Blocks(vec![ids[0].clone()])),
                    template: None,
                    subfolder: Some("Redirected/Set".into()),
                    retry: None,
                },
                &|_| {}, &PCM,
            ).unwrap_err();
            assert!(error.contains("not a real directory"), "{error}");
        }

        assert_eq!(file_stem("CON", None), "_CON");
        assert_eq!(file_stem("con.txt", None), "_con.txt");
        assert_eq!(file_stem("@export-abc", None), "_@export-abc");
    }
}
