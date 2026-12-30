use super::*;
use crate::app::recognition::Heard;
use crate::audio::media::acting_process::{content_digest, temporary_flac, FlacError, TemporaryFlac};
use crate::audio::qc::Check;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CheckAsr {
    Disabled,
    Listen,
    Enabled,
}

pub(super) struct CheckInput<'a> {
    pub(super) take: &'a Take,
    pub(super) asr: CheckAsr,
    pub(super) settings: Option<&'a sp::QcSettings>,
    pub(super) source: Option<TakeAudio>,
    pub(super) review_source: Option<&'a TakeAudio>,
    pub(super) file: PathBuf,
    read: fn(&Path) -> Result<Vec<f32>, String>,
    pub(super) _work: Option<std::sync::Arc<tempfile::TempDir>>,
}

impl<'a> CheckInput<'a> {
    pub(super) fn prepare(take: &'a Take, file: PathBuf, needed: bool, decode: fn(&Path) -> Result<Vec<f32>, String>) -> Result<Self, String> {
        if !needed {
            return Ok(Self { take, asr: CheckAsr::Disabled, settings: None, source: None, review_source: None, file, read: decode, _work: None });
        }
        let source = take_audio(&file)?;
        Self::retained(take, source, file, decode, crate::audio::wavio::write_mono_f32)
    }

    fn retained<E: CheckFailure>(
        take: &'a Take, source: TakeAudio, file: PathBuf,
        decode: fn(&Path) -> Result<Vec<f32>, String>,
        write: impl FnOnce(&Path, &[f32], u32) -> Result<(), String>,
    ) -> Result<Self, E> {
        if source.len == 0 || (take.bytes != 0 && source.len != take.bytes) {
            return Err(format!("{}: empty or modified take", file.display()).into());
        }
        let [start, end] = take.cut.unwrap_or([0.0, take.duration]);
        if !(take.duration.is_finite() && 0.0 <= start && start < end && end <= take.duration) {
            return Err(format!("{}: invalid check range [{start}, {end})", file.display()).into());
        }
        if take.cut.is_none() {
            return Ok(Self { take, asr: CheckAsr::Enabled, settings: None, source: Some(source), review_source: None, file, read: decode, _work: None });
        }
        // Use the export's half-open sample indices, before any conversion to the models' 16 kHz.
        let samples = decode(&file).map_err(E::system)?;
        let a = (start * SR as f64) as usize;
        let z = (end * SR as f64) as usize;
        if a >= z || z > samples.len() {
            return Err(format!("{}: invalid sample range [{a}, {z}) of {}", file.display(), samples.len()).into());
        }
        let work = tempfile::Builder::new().prefix("qc-").tempdir().map_err(|e| E::system(e.to_string()))?;
        let file = work.path().join("kept.wav");
        write(&file, &samples[a..z], SR).map_err(E::system)?;
        let read = |file: &Path| crate::audio::wavio::read_mono_f32(file).map(|(samples, _)| samples);
        Ok(Self { take, asr: CheckAsr::Enabled, settings: None, source: Some(source), review_source: None, file, read, _work: Some(work.into()) })
    }

    pub(super) fn verify(&self, block: &Block) -> Result<(), String> {
        if !block.takes.iter().any(|t| t == self.take) {
            return Err(format!("{}: take {} changed during check", block.id, self.take.n));
        }
        if let Some(source) = &self.source {
            if self.review_source.is_some_and(|original| original != source || !source.path.is_file())
                || take_audio(&source.path)? != *source {
                return Err(format!("{}: audio changed during check", source.path.display()));
            }
        }
        Ok(())
    }
}

pub(super) fn record_words(take: &Take, check: &mut crate::audio::qc::Check, heard: &crate::app::recognition::Heard) -> Result<Vec<crate::voices::ref_pick::Word>, String> {
    let [start, end] = take.cut.unwrap_or([0.0, take.duration]);
    let absolute = |t: f64| (start + t).clamp(start, end);
    let rounded = |t: f64| ((t * 1000.0).round() / 1000.0).clamp(start, end);
    let mut words = heard.words.clone();
    for w in &mut words {
        if !w.start.is_finite() || !w.end.is_finite() || w.end < w.start {
            return Err(format!("{}: invalid word timing", take.file));
        }
        w.start = absolute(w.start);
        w.end = absolute(w.end);
        let (a, z) = (rounded(w.start), rounded(w.end));
        let (a, z) = if a < z { (a, z) } else { (w.start, w.end) };
        check.timed.push((w.word.clone(), a, z));
    }
    check.heard = heard.text.clone();
    Ok(words)
}

pub(super) fn sound_flags(
    take: &Take, spec: &CheckSpec, samples: &[f32], words: &[crate::voices::ref_pick::Word], check: &mut crate::audio::qc::Check,
) -> (crate::audio::flags::Features, Vec<String>, Vec<f64>) {
    let CheckSpec { spoken, lang, pace, want, norm, .. } = *spec;
    let on = |k: &str| want.iter().any(|w| w == k);
    let mut features = crate::audio::flags::measure(samples, SR, on("whistle"), on("audio_repeat"));
    if let Some(lufs) = spec.final_lufs {
        features.lufs = lufs;
    }
    let mut pause = checked_pauses(take, &take.text);
    let leading = pause.inserted_s - pause.inserted_inner_s - pause.trailing_s;
    let quiet: f64 = features.quiet.iter().map(|(a, z)| z - a).sum();
    pause.inserted_inner_s = pause.inserted_inner_s.min(quiet);
    pause.trailing_s = pause.trailing_s.min(features.raw_s - features.speech_end_s);
    pause.inserted_s = pause.inserted_inner_s + pause.trailing_s + leading.max(0.0).min(features.speech_start_s);
    let after = crate::audio::qc::pauses_after(&take.text, lang, words, fit_pace(take), &mut pause, &features.quiet);
    check.inserted_inner_s = Some(pause.inserted_inner_s);
    let mut raised = crate::audio::flags::flags_at(&features, want, spoken, norm, pause, Some((words, &after)));
    if on("defect") {
        let chars = stx::visible(spoken).chars().filter(|c| c.is_alphanumeric()).count();
        if let Some(d) = tts_host::defect(samples, SR as i32, chars, lang, pace, pause.inserted_s) {
            raised.insert(0, d.to_string());
        }
    }
    (features, raised, after)
}

pub(super) struct CheckSpec<'a> {
    pub(super) insertions: &'a [[u32; 2]],
    pub(super) final_lufs: Option<Option<f64>>,
    pub(super) spoken: &'a str,
    pub(super) expected: &'a str,
    pub(super) lang: &'a str,
    pub(super) strictness: &'a str,
    pub(super) pace: f64,
    pub(super) want: &'a [String],
    pub(super) norm: crate::audio::flags::Norm,
}

impl<'a> CheckSpec<'a> {
    pub(super) fn for_take(project: &'a SpeechProject, b: &Block, take: &Take, words: &'a str, lang: &'a str, norm: crate::audio::flags::Norm) -> Self {
        let qc = &project.settings.qc;
        Self {
            insertions: &[],
            final_lufs: None,
            spoken: words,
            expected: words,
            lang,
            strictness: &qc.strictness,
            pace: asked_pace(project, b, take),
            want: &qc.heuristics,
            norm,
        }
    }
}

pub(super) trait CheckFailure: From<String> {
    fn system(message: String) -> Self;
}

impl CheckFailure for String {
    fn system(message: String) -> Self { message }
}

impl CheckFailure for CandidateError {
    fn system(message: String) -> Self { Self::Media(FlacError::System(message)) }
}

// Both the quiet-window grid and ASR must run on the same clock. Removing
// intervals in reverse keeps every coordinate in final FLAC frames.
fn natural_clock(
    samples: &mut Vec<f32>, words: &mut [crate::voices::ref_pick::Word], insertions: &[[u32; 2]],
) -> Result<(), String> {
    let mut limit = samples.len();
    for &[start, end] in insertions.iter().rev() {
        let (a, z) = (start as usize, end as usize);
        if a == 0 || a >= z || z >= limit || samples[a..z].iter().any(|&x| x != 0.0) {
            return Err("source_pause_unverified".into());
        }
        samples.drain(a..z);
        limit = a;
        let at = f64::from(start) / f64::from(SR);
        let added = f64::from(end - start) / f64::from(SR);
        for word in &mut *words {
            for time in [&mut word.start, &mut word.end] {
                *time -= (*time - at).clamp(0.0, added);
            }
            if word.end <= word.start {
                return Err("source_pause_unverified".into());
            }
        }
    }
    Ok(())
}

pub(super) fn judge_input<E: CheckFailure>(
    input: &CheckInput,
    mut spec: CheckSpec,
    primary: Option<&crate::app::recognition::Heard>,
    noise: impl FnOnce(&Path) -> Result<bool, String>,
    recognise: impl FnOnce(&Path) -> Result<crate::app::recognition::Heard, String>,
    second_opinion: impl FnOnce(&Path) -> Result<Option<crate::app::recognition::Heard>, E>,
    similarity: impl FnOnce(&Path) -> Result<Option<f64>, E>,
) -> Result<crate::audio::qc::Check, E> {
    let take = input.take;
    let file = input.file.as_path();
    let said_lang = crate::text::prep::block_lang(&take.text, spec.lang);
    let mut check = crate::audio::qc::Check { passed: true, ..Default::default() };
    if input.asr == CheckAsr::Listen {
        check.notes.push("listen".into());
    }
    if measures_sound(spec.want, primary.is_some()) {
        let mut samples = (input.read)(file).map_err(E::system)?;
        if samples.is_empty() || samples.iter().any(|v| !v.is_finite()) {
            return Err(format!("{}: empty or invalid audio", take.file).into());
        }
        let repeated = if let Some(heard) = primary {
            let (expected, heard_said) = crate::audio::qc::said_alike(spec.expected, &heard.text, &said_lang)?;
            check = crate::audio::qc::check(&expected, &heard_said, spec.strictness, spec.lang);
            crate::audio::qc::repeated(&crate::audio::qc::normalize_in(&expected, spec.lang), &crate::audio::qc::normalize_in(&heard_said, spec.lang))
        } else {
            false
        };
        let local = primary.map_or(&[][..], |h| h.words.as_slice());
        let mut projected;
        let frames = samples.len();
        let timing = if spec.insertions.is_empty() {
            local
        } else {
            if take.cut.is_some() || frames != (take.duration * f64::from(SR)).round() as usize {
                return Err("source_pause_unverified".to_owned().into());
            }
            spec.final_lufs = Some(crate::audio::loudness::integrated_lufs(&samples, SR));
            projected = local.to_vec();
            natural_clock(&mut samples, &mut projected, spec.insertions)?;
            &projected
        };
        let (features, raised, after) = sound_flags(take, &spec, &samples, timing, &mut check);
        let added = (frames - samples.len()) as f64 / f64::from(SR);
        if let Some(inner) = &mut check.inserted_inner_s {
            *inner += added;
        }
        if let Some(heard) = primary {
            let words = record_words(take, &mut check, heard)?;
            let judged = if spec.insertions.is_empty() { words.as_slice() } else { timing };
            check.issues = crate::audio::qc::timing_at(judged, used_sound_end(take, Some(&features)), |i| after[i]);
            if repeated {
                check.issues.push("repeat".to_string());
            }
            if noise(file)? {
                check.issues.push("noise".to_string());
            }
        }
        check.speech_secs = Some(features.trimmed_s + added);
        check.syllables = Some(crate::audio::flags::syllables(spec.spoken));
        check.lufs = features.lufs;
        let mut suspects = Vec::new();
        for flag in raised {
            match crate::audio::flags::role(&flag) {
                crate::audio::flags::Role::Defect => check.issues.push(flag),
                crate::audio::flags::Role::Note => check.notes.push(flag),
                crate::audio::flags::Role::Suspect => suspects.push(flag),
            }
        }
        if input.asr != CheckAsr::Enabled {
            check.notes.extend(suspects);
        } else if !suspects.is_empty() {
            if primary.is_none() {
                let heard = recognise(file)?;
                record_words(take, &mut check, &heard)?;
            }
            let second = second_opinion(file)?.map(|h| h.text);
            let written = spec.spoken;
            let text_said = crate::audio::qc::said_alike(written, "", &said_lang)?.0;
            let heard_said: Vec<String> = std::iter::once(check.heard.as_str())
                .chain(second.as_deref())
                .map(|h| crate::audio::qc::said_alike(written, h, &said_lang).map(|pair| pair.1))
                .collect::<Result<_, _>>()?;
            let heard: Vec<&str> = heard_said.iter().map(String::as_str).collect();
            match crate::audio::flags::verdict(&text_said, &heard) {
                Some("listen") => check.notes.push("listen".to_string()),
                Some(v) => check.issues.push(v.to_string()),
                None => check.notes.extend(suspects),
            }
        }
    }
    if take.source != "own" {
        check.similarity = similarity(file)?;
        check.similar = check.similarity.map(|cos| cos >= dub_faces::voice_cos_threshold() as f64);
    }
    Ok(check)
}

#[derive(Debug)]
pub(crate) enum CandidateError {
    Media(FlacError),
    Check(String),
}

impl From<String> for CandidateError {
    fn from(message: String) -> Self {
        Self::Check(message)
    }
}

impl From<&str> for CandidateError {
    fn from(message: &str) -> Self {
        Self::Check(message.to_owned())
    }
}

impl std::fmt::Display for CandidateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Media(error) => write!(f, "{error}"),
            Self::Check(error) => f.write_str(error),
        }
    }
}

// A model can encounter cancellation inside its own string-valued API.
// Check the job state before interpreting either an answer or an error.
fn candidate_model<T>(
    guard: &dyn Fn() -> Result<(), FlacError>,
    call: impl FnOnce() -> Result<T, String>,
) -> Result<T, CandidateError> {
    guard().map_err(CandidateError::Media)?;
    let result = call();
    guard().map_err(CandidateError::Media)?;
    result.map_err(CandidateError::Check)
}

/// The caller owns freshness of the render context. No project state or final take path is written here.
pub(crate) fn check_candidate(
    p: &SpeechPaths, project: &SpeechProject, block: &Block, take: &Take, samples: &[f32],
    guard: &dyn Fn() -> Result<(), String>,
    recognise: impl FnOnce(&Path, &str) -> Result<Option<Heard>, String>,
    vad: impl FnOnce(&Path, &[f32]) -> Result<Vec<f32>, String>,
    second_opinion: impl FnOnce(&Path, &str) -> Result<Option<Heard>, String>,
    similarity: impl FnOnce(&Path, &str) -> Result<f64, String>,
) -> Result<(TemporaryFlac, Check), CandidateError> {
    check_candidate_at(p, project, block, take, samples, &[], guard, recognise, vad, second_opinion, similarity)
}

pub(crate) fn check_candidate_at(
    p: &SpeechPaths, project: &SpeechProject, block: &Block, take: &Take, samples: &[f32],
    insertions: &[[u32; 2]],
    guard: &dyn Fn() -> Result<(), String>,
    recognise: impl FnOnce(&Path, &str) -> Result<Option<Heard>, String>,
    vad: impl FnOnce(&Path, &[f32]) -> Result<Vec<f32>, String>,
    second_opinion: impl FnOnce(&Path, &str) -> Result<Option<Heard>, String>,
    similarity: impl FnOnce(&Path, &str) -> Result<f64, String>,
) -> Result<(TemporaryFlac, Check), CandidateError> {
    // Freshness and job cancellation are independent. A job can be cancelled
    // inside the supplied callback, including on the final return boundary.
    let candidate_guard = || {
        crate::jobs::check_cancelled()?;
        guard()?;
        crate::jobs::check_cancelled()
    };
    let audio = temporary_flac(samples, SR, &candidate_guard).map_err(CandidateError::Media)?;
    let media_guard = || candidate_guard().map_err(FlacError::Cancelled);
    let judge = || -> Result<Check, CandidateError> {
        media_guard().map_err(CandidateError::Media)?;
        if (take.duration * SR as f64).round() as usize != samples.len() {
            return Err("candidate duration mismatch".into());
        }
        let source = take_audio(audio.path()).map_err(CandidateError::system)?;
        audio.verify_decoded(media_guard).map_err(CandidateError::Media)?;
        let input = CheckInput::retained::<CandidateError>(
            take, source.clone(), audio.decoded.clone(),
            |file| crate::audio::wavio::read_mono_f32(file).map(|(samples, _)| samples),
            crate::audio::wavio::write_mono_f32,
        )?;
        let lang = recorded_language(project, block, take);
        let spoken = take.spoken_text.as_deref().ok_or("missing candidate transcript")?;
        let norm = voice_norm(project, effective_voice(p, project, block)?.as_deref());
        let item = TakePlan { index: 0, block, take, lang, asr: CheckAsr::Enabled, last: true };
        let voice = similarity_voice(project, &item);
        let expected_frames = take.cut.map_or(samples.len(), |[start, end]| {
            (end * SR as f64) as usize - (start * SR as f64) as usize
        });
        let wav_snapshot = || -> Result<_, CandidateError> {
            let identity = take_audio(&input.file).map_err(CandidateError::system)?;
            let reader = hound::WavReader::open(&input.file).map_err(|error| match error {
                hound::Error::IoError(e) => CandidateError::Media(e.into()),
                other => CandidateError::Check(format!("candidate WAV changed during check: {other}")),
            })?;
            let frames = reader.duration();
            if reader.spec().channels != 1 || reader.spec().sample_rate != SR || frames as usize != expected_frames {
                return Err("candidate WAV format or length changed during check".into());
            }
            let digest = content_digest(&input.file, media_guard).map_err(CandidateError::Media)?;
            Ok((frames, identity, digest))
        };
        let retained = wav_snapshot()?;
        audio.verify_decoded(media_guard).map_err(CandidateError::Media)?;
        let frames = retained.0;
        // As in ordinary QC, only a cut is materialized before model resampling.
        // The verified PCM16 view remains the input for native sound measurements.
        let model_file = if take.cut.is_some() { input.file.as_path() } else { audio.path() };
        let mut primary = candidate_model(&media_guard, || recognise(model_file, &item.lang))?
            .ok_or("missing candidate recognition")?;
        audio.verify_encoded(media_guard).map_err(CandidateError::Media)?;
        if wav_snapshot()? != retained {
            return Err("candidate WAV changed during recognition".into());
        }
        if sp::says_nothing(&primary.text) || sp::says_nothing(spoken) {
            return Err("empty candidate recognition or transcript".into());
        }
        let duration = frames as f64 / SR as f64;
        // Recognition can end on the next 16 kHz frame, but QC uses the native cut.
        let recognition_frames = (u64::from(frames) * 16_000).div_ceil(u64::from(SR));
        let recognition_end = recognition_frames as f64 / 16_000.0;
        let mut previous_end = 0.0;
        if !primary.words.iter().any(|word| !sp::says_nothing(&word.word)) {
            return Err("missing candidate word timings".into());
        }
        for word in &mut primary.words {
            if word.word.trim().is_empty() || !word.end.is_finite() || word.end > recognition_end {
                return Err("invalid candidate word timing".into());
            }
            word.end = word.end.min(duration);
            if !(previous_end <= word.start && word.start < word.end) {
                return Err("invalid candidate word timing".into());
            }
            previous_end = word.end;
        }
        let timed_text = dub_asr::join_text(primary.words.iter().map(|word| word.word.as_str()));
        let transcript = crate::audio::qc::normalize_in(&primary.text, &item.lang);
        if transcript.is_empty() || crate::audio::qc::normalize_in(&timed_text, &item.lang) != transcript {
            return Err("candidate word timings do not cover recognition".into());
        }
        let minimum_frames = u64::from(frames) * 16_000 / u64::from(SR);
        let pcm = audio.vad_samples(model_file, minimum_frames..=recognition_frames, &candidate_guard, input._work.clone())
            .map_err(CandidateError::Media)?;
        let probs = candidate_model(&media_guard, || vad(model_file, &pcm))?;
        audio.verify_encoded(media_guard).map_err(CandidateError::Media)?;
        if wav_snapshot()? != retained {
            return Err("candidate WAV changed during VAD".into());
        }
        use crate::audio::qc::{speech_evidence, SpeechEvidence};
        let evidence = speech_evidence(&pcm, &probs, crate::engines::vad::FRAME);
        let mut spec = CheckSpec::for_take(project, block, take, spoken, &item.lang, norm);
        spec.insertions = insertions;
        let mut check = judge_input::<CandidateError>(
            &input, spec, Some(&primary),
            |_| match evidence {
                SpeechEvidence::Speech => Ok(false),
                SpeechEvidence::Noise => Ok(true),
                SpeechEvidence::Inconclusive => Err("inconclusive candidate VAD evidence".into()),
            },
            |_| Err("missing primary recognition".into()),
            |_| {
                let answer = candidate_model(&media_guard, || second_opinion(model_file, &item.lang))?;
                audio.verify_encoded(media_guard).map_err(CandidateError::Media)?;
                if wav_snapshot()? != retained {
                    return Err("candidate WAV changed during second opinion".into());
                }
                Ok(answer)
            },
            |_| {
                let Some(voice) = voice else { return Ok(None) };
                let score = candidate_model(&media_guard, || similarity(model_file, &voice))?;
                if !score.is_finite() || score.abs() > 1.0 + 1e-6 {
                    return Err("invalid candidate similarity".into());
                }
                Ok(Some(score.clamp(-1.0, 1.0)))
            },
        )?;
        // Export subtracts the cut origin from rounded absolute times. Even the
        // addition of that origin can round the last frame past the local end.
        let [origin, end] = take.cut.unwrap_or([0.0, take.duration]);
        let mut limit = end.min(origin + duration);
        if limit - origin > duration {
            limit = limit.next_down();
        }
        let mut previous = origin;
        for (_, start, stop) in &mut check.timed {
            *stop = stop.min(limit);
            if !(previous <= *start && *start < *stop && *stop - origin <= duration) {
                return Err("invalid candidate word timing after rounding".into());
            }
            previous = *stop;
        }
        if check.notes.iter().any(|note| note == "listen") {
            check.passed = false;
        }
        media_guard().map_err(CandidateError::Media)?;
        if wav_snapshot()? != retained || take_audio(audio.path()).map_err(CandidateError::system)? != source {
            return Err("candidate audio changed during check".into());
        }
        marked(Some(check), &take.flawed).ok_or_else(|| "missing candidate check".into())
    };
    let check = judge()?;
    audio.verify_encoded(media_guard).map_err(CandidateError::Media)?;
    media_guard().map_err(CandidateError::Media)?;
    Ok((audio, check))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speech_probs(_: &Path, samples: &[f32]) -> Result<Vec<f32>, String> {
        Ok(vec![0.9; samples.len().div_ceil(crate::engines::vad::FRAME)])
    }

    #[test]
    fn candidate_cut_io_is_distinct_from_invalid_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("decoded.wav");
        crate::audio::wavio::write_mono_f32(&file, &[0.25; 2400], SR).unwrap();
        let source = take_audio(&file).unwrap();
        let take = Take { duration: 0.1, cut: Some([0.0, 0.05]), ..Default::default() };
        let read = |path: &Path| crate::audio::wavio::read_mono_f32(path).map(|pair| pair.0);
        for cause in ["create", "write", "finalize"] {
            let result = CheckInput::retained::<CandidateError>(
                &take, source.clone(), file.clone(), read, |_, _, _| Err(cause.into()),
            );
            assert!(matches!(result, Err(CandidateError::Media(FlacError::System(message))) if message == cause));
        }
        let invalid = Take { cut: Some([0.05, 0.05]), ..take.clone() };
        assert!(matches!(CheckInput::retained::<CandidateError>(
            &invalid, source.clone(), file.clone(), read, |_, _, _| unreachable!(),
        ), Err(CandidateError::Check(message)) if message.contains("invalid check range")));
        std::fs::remove_file(&file).unwrap();
        assert!(matches!(CheckInput::retained::<CandidateError>(
            &take, source, file, read, |_, _, _| unreachable!(),
        ), Err(CandidateError::Media(FlacError::System(_)))));
    }

    #[test]
    fn matching_words_do_not_replace_missing_speech_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: dir.path().into(), workspace: dir.path().join("ws"),
            models_root: dir.path().join("models"), voices_dir: dir.path().join("voices"),
        };
        let mut project = SpeechProject::default();
        project.settings.qc.heuristics.clear();
        project.settings.qc.similarity = false;
        let block = Block { text: "hello".into(), ..Default::default() };
        for case in ["silent", "short", "empty", "partial", "invalid", "noise", "speech"] {
            let n = SR as usize;
            let mut samples = vec![0.25; 3 * n];
            if case == "silent" {
                samples[n..2 * n].fill(0.0);
            }
            let take = Take {
                text: block.text.clone(), spoken_text: Some(block.text.clone()), spoken_lang: Some("en".into()),
                duration: 3.0, cut: Some([1.0, if case == "short" { 1.25 } else { 2.0 }]), ..Default::default()
            };
            let result = check_candidate(
                &p, &project, &block, &take, &samples, &|| Ok(()),
                |_, _| Ok(Some(Heard {
                    text: block.text.clone(),
                    words: vec![crate::voices::ref_pick::Word { word: block.text.clone(), start: 0.0, end: 0.2 }],
                })),
                |path, pcm| {
                    assert_eq!(pcm.len(), if case == "short" { 4000 } else { 16000 });
                    let mut probs = speech_probs(path, pcm)?;
                    match case {
                        "empty" => probs.clear(),
                        "partial" => probs.truncate(12),
                        "invalid" => probs[0] = f32::NAN,
                        "noise" => probs.fill(0.1),
                        _ => {}
                    }
                    Ok(probs)
                },
                |_, _| unreachable!(), |_, _| unreachable!(),
            );
            match case {
                "speech" => assert!(result.unwrap().1.ok()),
                "noise" => assert_eq!(result.unwrap().1.issues, ["noise"]),
                _ => assert!(matches!(result, Err(CandidateError::Check(message)) if message.contains("inconclusive candidate VAD")), "{case}"),
            }
        }
    }

    #[test]
    fn candidate_and_render_judge_only_the_retained_second() {
        let dir = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: dir.path().into(), workspace: dir.path().join("workspace"),
            models_root: dir.path().join("models"), voices_dir: dir.path().join("voices"),
        };
        let mut project = SpeechProject::default();
        project.settings.qc.heuristics = vec!["clipping".into()];
        project.settings.qc.similarity = false;
        let block = Block { text: "hello".into(), ..Default::default() };
        let take = Take {
            text: block.text.clone(), spoken_text: Some(block.text.clone()), spoken_lang: Some("en".into()),
            duration: 3.0, cut: Some([1.0, 2.0]), ..Default::default()
        };
        let n = SR as usize;
        let mut samples = vec![1.0; 3 * n];
        samples[n..2 * n].fill(0.25);
        samples[n + n / 2] += 1.0 / 8_388_608.0;
        let heard = || Heard {
            text: "hello".into(),
            words: vec![crate::voices::ref_pick::Word { word: "hello".into(), start: 0.1, end: 0.8 }],
        };
        let candidate = |answer: Option<Heard>| check_candidate(
            &p, &project, &block, &take, &samples, &|| Ok(()),
            |file, lang| {
                assert_eq!(lang, "en");
                let (pcm, rate) = crate::audio::wavio::read_mono_f32(file)?;
                assert_eq!((pcm.len(), rate), (n, SR));
                assert!(pcm.iter().all(|v| (v - 0.25).abs() < 0.001));
                Ok(answer)
            },
            speech_probs, |_, _| unreachable!(), |_, _| unreachable!(),
        );
        assert!(matches!(candidate(None), Err(CandidateError::Check(message)) if message.contains("missing candidate recognition")));
        let whole = Take { cut: None, duration: 1.0, ..take.clone() };
        let vad_path = std::cell::RefCell::new(None::<PathBuf>);
        let cancelled = check_candidate(
            &p, &project, &block, &whole, &samples[n..2 * n],
            &|| {
                if vad_path.borrow().as_ref().is_some_and(|path| path.exists()) {
                    return Err("stop VAD conversion".into());
                }
                Ok(())
            },
            |path, _| {
                *vad_path.borrow_mut() = Some(path.with_file_name("vad.wav"));
                Ok(Some(heard()))
            },
            |_, _| unreachable!(), |_, _| unreachable!(), |_, _| unreachable!(),
        );
        assert!(matches!(cancelled, Err(CandidateError::Media(FlacError::Cancelled(reason))) if reason == "stop VAD conversion"));
        assert!(!vad_path.into_inner().unwrap().exists());
        let replaced = check_candidate(
            &p, &project, &block, &whole, &samples[n..2 * n], &|| Ok(()),
            |path, _| {
                let flac = path.with_file_name("candidate.flac");
                let before = take_audio(&flac)?;
                let mut bytes = std::fs::read(&flac).unwrap();
                *bytes.last_mut().unwrap() ^= 1;
                std::fs::write(&flac, bytes).unwrap();
                std::fs::File::options().write(true).open(&flac).unwrap()
                    .set_modified(before.modified.unwrap()).unwrap();
                assert!(take_audio(&flac)? == before);
                Ok(Some(heard()))
            },
            speech_probs, |_, _| unreachable!(), |_, _| unreachable!(),
        );
        assert!(matches!(replaced, Err(CandidateError::Media(FlacError::Encode(message))) if message.contains("FLAC changed")));
        for (during_asr, frames) in [(true, n / 2), (true, n), (false, n)] {
            let replace = |path: &Path| crate::audio::wavio::write_mono_f32(path, &vec![0.125; frames], SR);
            let changed = check_candidate(
                &p, &project, &block, &take, &samples, &|| Ok(()),
                |path, _| {
                    if during_asr {
                        replace(path)?;
                    }
                    let mut answer = heard();
                    answer.words[0].end = 0.4;
                    Ok(Some(answer))
                },
                |path, pcm| {
                    assert!(!during_asr);
                    replace(path)?;
                    speech_probs(path, pcm)
                },
                |_, _| unreachable!(), |_, _| unreachable!(),
            );
            assert!(matches!(changed, Err(CandidateError::Check(message)) if message.contains("changed during")));
        }
        let mut untimed = heard();
        untimed.words.clear();
        assert!(matches!(candidate(Some(untimed)), Err(CandidateError::Check(message)) if message.contains("missing candidate word timings")));
        for (text, timed) in [("hello world", "world"), ("hello", "other")] {
            let mut mismatch = heard();
            mismatch.text = text.into();
            mismatch.words[0].word = timed.into();
            assert!(matches!(candidate(Some(mismatch)), Err(CandidateError::Check(message))
                if message.contains("do not cover recognition")));
        }
        let mut overlap = heard();
        overlap.words.push(crate::voices::ref_pick::Word { word: "again".into(), start: 0.4, end: 0.6 });
        assert!(matches!(candidate(Some(overlap)), Err(CandidateError::Check(message)) if message.contains("invalid candidate word timing")));
        let mut punctuation = heard();
        punctuation.words.push(crate::voices::ref_pick::Word { word: ".".into(), start: 0.8, end: 0.9 });
        let only_period = Heard { text: "hello".into(), words: punctuation.words[1..].to_vec() };
        assert!(candidate(Some(punctuation)).unwrap().1.ok());
        assert!(matches!(candidate(Some(only_period)), Err(CandidateError::Check(message)) if message.contains("missing candidate word timings")));
        for (start, end) in [(0.2, 0.2), (f64::NAN, 0.1), (1.1, 1.2)] {
            let mut invalid = heard();
            invalid.words[0].start = start;
            invalid.words[0].end = end;
            assert!(matches!(candidate(Some(invalid)), Err(CandidateError::Check(message)) if message.contains("invalid candidate word timing")));
        }
        let (audio, check) = candidate(Some(heard())).unwrap();
        let input = CheckInput::prepare(&take, audio.path().into(), true, decode_for_check).unwrap();
        let ordinary = judge_input::<String>(
            &input, CheckSpec::for_take(&project, &block, &take, "hello", "en", Default::default()),
            Some(&heard()), |_| Ok(false), |_| unreachable!(), |_| unreachable!(), |_| Ok(None),
        ).unwrap();
        assert_eq!(check, ordinary);
        assert!(check.ok() && check.text_checked);
        assert_eq!(check.timed, [("hello".into(), 1.1, 1.8)]);
        assert_eq!(check.wer, 0.0);

        let mut cloned = project.clone();
        cloned.settings.qc.similarity = true;
        cloned.settings.voice = Some("Narrator".into());
        let mut uncut = cloned.clone();
        uncut.settings.qc.heuristics = vec!["edge".into()];
        let uncut_samples = vec![0.25 + 255.0 / 8_388_608.0; n];
        let mut recognition_path = None;
        let mut vad_input = None;
        let mut vad_pcm = Vec::new();
        let mut second_path = None;
        let mut similarity_path = None;
        let (saved, verdict) = check_candidate(
            &p, &uncut, &block, &whole, &uncut_samples, &|| Ok(()),
            |path, _| {
                recognition_path = Some(path.to_owned());
                Ok(Some(heard()))
            },
            |path, pcm| {
                vad_input = Some(path.to_owned());
                vad_pcm.extend_from_slice(pcm);
                speech_probs(path, pcm)
            },
            |path, _| {
                second_path = Some(path.to_owned());
                Ok(None)
            },
            |path, _| {
                similarity_path = Some(path.to_owned());
                Ok(1.0)
            },
        ).unwrap();
        let ordinary_input = CheckInput::prepare(&whole, saved.path().into(), true, decode_for_check).unwrap();
        assert_eq!(recognition_path.as_ref(), Some(&ordinary_input.file));
        assert_eq!(vad_input.as_ref(), Some(&ordinary_input.file));
        assert_eq!(second_path.as_ref(), Some(&ordinary_input.file));
        assert_eq!(similarity_path.as_ref(), Some(&ordinary_input.file));
        let wav = dir.path().join("ordinary-vad.wav");
        crate::audio::media::to_16k_mono(&ordinary_input.file, &wav).unwrap();
        assert_eq!(vad_pcm, crate::audio::wavio::read_mono_f32(&wav).unwrap().0);
        let ordinary = judge_input::<String>(
            &ordinary_input, CheckSpec::for_take(&uncut, &block, &whole, "hello", "en", Default::default()),
            Some(&heard()), |_| Ok(false), |_| unreachable!(), |_| Ok(None), |_| Ok(Some(1.0)),
        ).unwrap();
        assert_eq!(verdict, ordinary);
        let boundary = [127, 128, 129, 255, 256, 257].map(|delta| 0.25 + delta as f32 / 8_388_608.0);
        let signed: Vec<f32> = (0..3 * n).map(|i| {
            let value = boundary[(i / 100) % boundary.len()];
            if i % 100 < 50 { value } else { -value }
        }).collect();
        for (current, pcm) in [(&whole, &signed[..n]), (&take, signed.as_slice())] {
            let (saved, candidate_check) = check_candidate(
                &p, &project, &block, current, pcm, &|| Ok(()), |_, _| Ok(Some(heard())),
                speech_probs, |_, _| unreachable!(), |_, _| unreachable!(),
            ).unwrap();
            let measured = crate::audio::wavio::read_mono_f32(&saved.decoded).unwrap().0;
            assert_eq!(measured, decode_for_check(saved.path()).unwrap());
            let input = CheckInput::prepare(current, saved.path().into(), true, decode_for_check).unwrap();
            let rendered = judge_input::<String>(
                &input, CheckSpec::for_take(&project, &block, current, "hello", "en", Default::default()),
                Some(&heard()), |_| Ok(false), |_| unreachable!(), |_| unreachable!(), |_| Ok(None),
            ).unwrap();
            assert_eq!(candidate_check, rendered);
        }
        let with_similarity = |score| check_candidate(
            &p, &cloned, &block, &take, &samples, &|| Ok(()), |_, _| Ok(Some(heard())),
            speech_probs, |_, _| unreachable!(), |_, _| Ok(score),
        );
        for score in [2.0, -1.01, 90.0, f64::NAN, f64::INFINITY] {
            assert!(matches!(with_similarity(score), Err(CandidateError::Check(message))
                if message.contains("invalid candidate similarity")));
        }
        for score in [1.0 + 1e-7, -1.0 - 1e-7] {
            assert_eq!(with_similarity(score).unwrap().1.similarity, Some(score.signum()));
        }
    }

    #[tokio::test]
    async fn job_cancellation_after_conversion_overrides_successful_models() {
        use crate::jobs::{JobKind, JobMeta, JobQueue};
        let queue = JobQueue::new();
        for stage in ["VAD", "second opinion", "similarity"] {
            let (started, ready) = tokio::sync::oneshot::channel();
            let (resume, cancelled) = std::sync::mpsc::channel();
            let (finished, result) = tokio::sync::oneshot::channel();
            let job = queue.enqueue(JobMeta::new(JobKind::Render, None), Box::new(move |_| {
                let dir = tempfile::tempdir().unwrap();
                let p = SpeechPaths {
                    repo_root: dir.path().into(), workspace: dir.path().join("ws"),
                    models_root: dir.path().join("models"), voices_dir: dir.path().join("voices"),
                };
                let mut project = SpeechProject::default();
                project.settings.qc.heuristics = vec!["edge".into()];
                project.settings.qc.similarity = true;
                project.settings.voice = Some("Narrator".into());
                let block = Block { text: "hello".into(), ..Default::default() };
                let take = Take {
                    text: block.text.clone(), spoken_text: Some(block.text.clone()), spoken_lang: Some("en".into()),
                    duration: 1.0, ..Default::default()
                };
                let started = std::cell::Cell::new(Some(started));
                let pause = |at: &str| {
                    if stage == at {
                        started.take().unwrap().send(()).unwrap();
                        cancelled.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                    }
                };
                let outcome = check_candidate(
                    &p, &project, &block, &take, &vec![0.25; SR as usize], &|| Ok(()),
                    |_, _| Ok(Some(Heard {
                        text: block.text.clone(),
                        words: vec![crate::voices::ref_pick::Word { word: block.text.clone(), start: 0.1, end: 0.8 }],
                    })),
                    |file, pcm| {
                        pause("VAD");
                        speech_probs(file, pcm)
                    },
                    |_, _| {
                        pause("second opinion");
                        Ok(None)
                    },
                    |_, _| {
                        pause("similarity");
                        Ok(1.0)
                    },
                );
                finished.send(outcome.map(|_| ())).unwrap();
                crate::jobs::check_cancelled()?;
                Ok(serde_json::Value::Null)
            })).await.unwrap();
            ready.await.unwrap();
            queue.cancel(&job).await.unwrap();
            resume.send(()).unwrap();
            assert!(matches!(result.await.unwrap(), Err(CandidateError::Media(FlacError::Cancelled(reason)))
                if reason == crate::jobs::CANCELLED), "{stage}");
        }
    }

    #[test]
    fn cancellation_reported_inside_each_model_is_not_a_failed_check() {
        let dir = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: dir.path().into(), workspace: dir.path().join("ws"),
            models_root: dir.path().join("models"), voices_dir: dir.path().join("voices"),
        };
        let mut project = SpeechProject::default();
        project.settings.qc.heuristics = vec!["edge".into()];
        project.settings.qc.similarity = true;
        project.settings.voice = Some("Narrator".into());
        let block = Block { text: "hello".into(), ..Default::default() };
        let take = Take {
            text: block.text.clone(), spoken_text: Some(block.text.clone()), spoken_lang: Some("en".into()),
            duration: 1.0, ..Default::default()
        };
        let samples = vec![0.25; SR as usize];
        for stage in ["recognition", "VAD", "second opinion", "similarity"] {
            let cancelled = std::cell::Cell::new(false);
            let guard = || if cancelled.get() { Err("job cancelled".to_owned()) } else { Ok(()) };
            let inside = |model: &str| {
                cancelled.set(stage == model);
                guard()
            };
            let result = check_candidate(
                &p, &project, &block, &take, &samples, &guard,
                |_, _| {
                    inside("recognition")?;
                    Ok(Some(Heard {
                        text: block.text.clone(),
                        words: vec![crate::voices::ref_pick::Word { word: block.text.clone(), start: 0.1, end: 0.8 }],
                    }))
                },
                |file, pcm| {
                    inside("VAD")?;
                    speech_probs(file, pcm)
                },
                |_, _| {
                    inside("second opinion")?;
                    Ok(None)
                },
                |_, _| {
                    inside("similarity")?;
                    Ok(1.0)
                },
            );
            assert!(matches!(result, Err(CandidateError::Media(FlacError::Cancelled(reason)))
                if reason == "job cancelled"), "{stage}");
        }
        let error = candidate_model::<()>(&|| Ok(()), || Err("job cancelled".into()));
        assert!(matches!(error, Err(CandidateError::Check(reason)) if reason == "job cancelled"));
    }

    #[test]
    fn rounded_words_fit_export_and_secondary_cancellation_stays_typed() {
        use std::cell::Cell;
        let dir = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: dir.path().into(), workspace: dir.path().join("ws"),
            models_root: dir.path().join("models"), voices_dir: dir.path().join("voices"),
        };
        let mut project = SpeechProject::default();
        project.settings.qc.heuristics = vec!["edge".into()];
        project.settings.qc.similarity = true;
        project.settings.voice = Some("Narrator".into());
        let block = Block { text: "hello".into(), ..Default::default() };
        let samples = vec![0.25; 2 * SR as usize];
        let opinion_poll = Cell::new(0);
        let similarity_poll = Cell::new(0);
        let run = |origin: f64, cancel_at: usize| {
            let take = Take {
                text: block.text.clone(), spoken_text: Some(block.text.clone()), spoken_lang: Some("en".into()),
                duration: 2.0, cut: Some([origin, origin + 1.00096]), ..Default::default()
            };
            // Count only synchronous checkpoints after VAD, not process polling.
            let polls = Cell::new(None::<usize>);
            check_candidate(
                &p, &project, &block, &take, &samples,
                &|| {
                    if let Some(n) = polls.get() {
                        polls.set(Some(n + 1));
                        if n + 1 == cancel_at {
                            return Err("stop secondary check".into());
                        }
                    }
                    Ok(())
                },
                |_, _| Ok(Some(Heard {
                    text: block.text.clone(),
                    words: vec![crate::voices::ref_pick::Word { word: block.text.clone(), start: 0.1, end: 1.001 }],
                })),
                |file, pcm| {
                    polls.set(Some(0));
                    speech_probs(file, pcm)
                },
                |_, _| {
                    opinion_poll.set(polls.get().unwrap());
                    Ok(None)
                },
                |_, _| {
                    similarity_poll.set(polls.get().unwrap());
                    Ok(1.0)
                },
            )
        };
        for origin in [0.0, 0.75] {
            let check = run(origin, usize::MAX).unwrap().1;
            assert!(check.ok(), "{check:?}");
            let end = check.timed[0].2 - origin;
            assert!(end <= 24023.0 / SR as f64 && end > 1.00095);
        }
        assert!(opinion_poll.get() > 0 && similarity_poll.get() > opinion_poll.get());
        for checkpoint in [opinion_poll.get(), similarity_poll.get()] {
            assert!(matches!(run(0.0, checkpoint),
                Err(CandidateError::Media(FlacError::Cancelled(reason))) if reason == "stop secondary check"));
        }
    }

    #[test]
    fn thai_words_cover_unspaced_text_up_to_the_last_recognition_frame() {
        use crate::voices::ref_pick::Word;
        let dir = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: dir.path().into(), workspace: dir.path().join("ws"),
            models_root: dir.path().join("models"), voices_dir: dir.path().join("voices"),
        };
        let mut project = SpeechProject::default();
        project.settings.qc.heuristics.clear();
        project.settings.qc.similarity = false;
        let block = Block { text: "ภาษาไทย".into(), ..Default::default() };
        let samples = vec![0.25; 24_001];
        let take = Take {
            text: block.text.clone(), spoken_text: Some(block.text.clone()), spoken_lang: Some("th".into()),
            duration: samples.len() as f64 / SR as f64, ..Default::default()
        };
        let run = |start, end| check_candidate(
            &p, &project, &block, &take, &samples, &|| Ok(()),
            |_, _| Ok(Some(Heard {
                text: block.text.clone(),
                words: vec![
                    Word { word: "ภาษา".into(), start: 0.0, end: 0.5 },
                    Word { word: "ไทย".into(), start, end },
                ],
            })),
            speech_probs, |_, _| unreachable!(), |_, _| unreachable!(),
        );
        let limit = 16_001.0 / 16_000.0;
        let check = run(0.5, limit).unwrap().1;
        assert!(check.ok(), "{check:?}");
        assert!(check.timed[1].2 <= take.duration);
        for (start, end) in [(0.5, 16_002.0 / 16_000.0), (take.duration, limit), (0.5, f64::NAN)] {
            assert!(matches!(run(start, end), Err(CandidateError::Check(message)) if message.contains("invalid candidate word timing")));
        }
    }

    #[test]
    fn candidate_uses_native_cut_boundary_and_does_not_clear_listen() {
        use crate::voices::ref_pick::Word;
        let dir = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: dir.path().into(), workspace: dir.path().join("ws"),
            models_root: dir.path().join("models"), voices_dir: dir.path().join("voices"),
        };
        let mut project = SpeechProject::default();
        project.settings.qc.heuristics = vec!["edge".into()];
        project.settings.qc.similarity = false;
        let text = "я и путешественник";
        let block = Block { text: text.into(), ..Default::default() };
        let take = Take {
            text: text.into(), spoken_text: Some(text.into()), spoken_lang: Some("ru".into()),
            duration: 4.0, cut: Some([1.0004, 3.9996]), ..Default::default()
        };
        let samples = vec![0.25; 4 * SR as usize];
        let end = 71981.0 / SR as f64;
        assert!(end > 3.9996 - 1.0004);
        let run = |last: &str| {
            let heard = Heard {
                text: format!("я и {last}"),
                words: [("я", 0.0, 0.6), ("и", 0.6, 1.0), (last, 1.0, end)]
                    .map(|(word, start, end)| Word { word: word.into(), start, end }).to_vec(),
            };
            check_candidate(
                &p, &project, &block, &take, &samples, &|| Ok(()), |_, _| Ok(Some(heard)),
                speech_probs, |_, _| Ok(Some(Heard { text: String::new(), words: vec![] })), |_, _| unreachable!(),
            ).unwrap().1
        };
        let good = run("путешественник");
        assert!(good.ok(), "{good:?}");
        assert_eq!(good.timed.last().unwrap().2, 3.9996);
        let uncertain = run("фывафывафыва");
        assert!(uncertain.notes.iter().any(|n| n == "listen"), "{uncertain:?}");
        assert!(uncertain.issues.is_empty() && uncertain.wer <= crate::audio::qc::threshold(3, &project.settings.qc.strictness));
        assert!(!uncertain.passed && !uncertain.ok());
    }
}
