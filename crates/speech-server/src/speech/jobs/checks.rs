
/// Распознать новые дубли блоков, выбрать лучший по WER; блоки, где проверку не прошёл ни один, — в ответе.
/// Голос рефа и дубля в одном пространстве WeSpeaker: эмбеддинг 16 кГц моно.
fn voice_embedding(embedder: &mut dub_faces::VoiceEmbedder, audio: &Path) -> Result<Vec<f32>, String> {
    let dir = tempfile::Builder::new().prefix("emb-").tempdir().map_err(|e| e.to_string())?;
    let wav = dir.path().join("16k.wav");
    crate::audio::media::to_16k_mono(audio, &wav)?;
    embedder.embed_wav(&wav).map_err(|e| e.to_string())
}

fn source_diagnostic(error: String, captured: &Path, original: &Path) -> String {
    let captured = captured.to_string_lossy();
    let original = original.to_string_lossy();
    let error = error.replace(captured.as_ref(), original.as_ref());
    if cfg!(windows) {
        error.replace(&captured.replace('\\', "/"), original.as_ref())
    } else {
        error
    }
}

#[derive(PartialEq, Eq)]
struct SimilarityReference {
    voice: String,
    digest: blake3::Hash,
}

impl SimilarityReference {
    fn read(p: &SpeechPaths, voice: &str) -> Result<(Self, PathBuf, Vec<u8>), String> {
        let path = crate::voices::audio_path(&p.voices_dir, voice)
            .ok_or_else(|| t!("voice-missing", name = voice.to_string()))?;
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok((Self { voice: voice.into(), digest: blake3::hash(&bytes) }, path.to_path_buf(), bytes))
    }

    fn embedding<'a>(
        &self, p: &SpeechPaths, refs: &'a mut BTreeMap<String, (blake3::Hash, Vec<f32>)>,
        embed: impl FnOnce(&Path) -> Result<Vec<f32>, String>,
    ) -> Result<(Self, &'a [f32]), String> {
        let voice = self.voice.as_str();
        let (reference, path, bytes) = Self::read(p, voice)?;
        if reference != *self {
            return Err(format!("{}: audio changed during check", path.display()));
        }
        if refs.get(voice).is_none_or(|(digest, _)| *digest != reference.digest) {
            // The model must see the bytes just hashed, even during a replace-and-restore.
            let dir = tempfile::Builder::new().prefix("qc-ref-").tempdir().map_err(|e| e.to_string())?;
            let captured = dir.path().join(path.file_name().expect("voice audio file"));
            std::fs::write(&captured, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            let vector = embed(&captured).map_err(|e| source_diagnostic(e, &captured, &path))?;
            refs.insert(voice.into(), (reference.digest, vector));
        }
        Ok((reference, &refs[voice].1))
    }
}

/// Проверить новые дубли блоков: текст — распознаванием (WER), голос — похожестью на реф; лучший по
/// «прошёл всё → WER → похожесть» становится активным; блоки, где не прошёл ни один, — в ответе.
/// Дубль, где вместо речи музыка или шум: его звук в 16 кГц через Silero VAD.
fn non_speech(p: &SpeechPaths, file: &Path) -> Result<bool, String> {
    let tmp = tempfile::Builder::new().prefix("vad-").tempdir().map_err(|e| e.to_string())?;
    let wav = tmp.path().join("take16.wav");
    crate::audio::media::to_16k_mono(file, &wav)?;
    let (samples, _) = crate::audio::wavio::read_mono_f32(&wav)?;
    let probs = crate::engines::vad::probabilities(&p.models_root, &samples)?;
    Ok(crate::audio::qc::non_speech(&samples, &probs, crate::engines::vad::FRAME))
}

/// What a voice sounds like elsewhere in the project, from the takes already checked: seconds per syllable (the
/// project's when the voice has too few takes) and loudness (the voice's only).
fn voice_norm(project: &SpeechProject, voice: Option<&str>) -> crate::audio::flags::Norm {
    let (mut rate_v, mut rate_all, mut lufs_v) = (Vec::new(), Vec::new(), Vec::new());
    for b in project.blocks() {
        #[cfg(test)]
        batch_tests::QC_NORM_VISITS.set(batch_tests::QC_NORM_VISITS.get() + 1);
        let local = project.voice_of(b);
        for (t, q, syl) in b.takes.iter().filter_map(|t| {
            t.qc.as_ref().map(|q| (t, q, q.syllables.unwrap_or_else(|| crate::audio::flags::syllables(t.spoken_text.as_deref().unwrap_or(&t.text)))))
        }) {
            let same = if t.source == "ab" || crate::engines::is_cloud(take_engine(project, b, t)) {
                (!t.voice.is_empty()).then_some(t.voice.as_str()) == voice
            } else {
                local.as_deref() == voice
            };
            if let Some(s) = q.speech_secs.filter(|_| syl >= 6) {
                // the recorded speech length counted the pauses the text wrote inside the take, while the syllables of
                // the baseline are the words alone: the pace of the voice is the words' own. Only silence the synthesis
                // inserts is in the audio: an ellipsis asks for a pause without writing one, and subtracting its timing
                // allowance would teach a faster voice than the take has - and a repaired take keeps only the inserted
                // silence its sound really carries.
                let inner = q.inserted_inner_s.unwrap_or_else(|| checked_pauses(t, &t.text).inserted_inner_s);
                let s = (s - inner).max(0.1);
                rate_all.push(s / syl as f64);
                if same {
                    rate_v.push(s / syl as f64);
                }
            }
            if let (Some(l), true) = (q.lufs, same) {
                lufs_v.push(l);
            }
        }
    }
    crate::audio::flags::Norm {
        secs_per_syllable: crate::audio::flags::median(rate_v, 5).or_else(|| crate::audio::flags::median(rate_all, 5)),
        lufs: crate::audio::flags::median(lufs_v, 5),
    }
}

/// A take's check with the defects the voicing guard kept it with: they are issues of the take whatever the project
/// checks, so the block shows them for a person to listen to.
fn marked(qc: Option<crate::audio::qc::Check>, flawed: &[String]) -> Option<crate::audio::qc::Check> {
    if flawed.is_empty() {
        return qc;
    }
    let mut check = qc.unwrap_or(crate::audio::qc::Check { passed: true, ..Default::default() });
    for d in flawed {
        if !check.issues.contains(d) {
            check.issues.push(d.clone());
        }
    }
    Some(check)
}

/// How much the speed `b` is asked at stretches its speech (`tts_host::pace_of`); 1 when its engine reads no speed.
fn asked_pace(project: &SpeechProject, b: &Block, take: &Take) -> f64 {
    let speeds = crate::engines::get(take_engine(project, b, take)).is_some_and(|m| m.params.iter().any(|s| s.key == "speed"));
    if speeds { tts_host::pace_of(project.params_of(b).speed) } else { 1.0 }
}

/// Где кончается звук той части дубля, которую использует проект: последний громкий кадр, но не дальше края `cut`.
/// Звук измерен от начала оставленной части, поэтому начало `cut` возвращается к его секундам. Без замеров звука —
/// край `cut`: обрезанный хвост дефектом не считается.
fn used_sound_end(take: &Take, features: Option<&crate::audio::flags::Features>) -> f64 {
    let (start, end) = take.cut.map_or((0.0, take.duration), |c| (c[0], c[1]));
    features.map_or(end, |f| (f.speech_end_s + start).min(end))
}

/// Whether a take's sound is measured: the flags of `want` are read from it, and recognition judges the tail by where
/// the sound ends, so the words need it even when no flag is asked for.
fn measures_sound(want: &[String], asr_on: bool) -> bool {
    asr_on || !want.is_empty()
}

/// The written silence the retained part of a take can carry, seconds: a trimmed take keeps only the inserted pauses
/// between its phrases, since the pauses at its edges were cut away with them. A take that recorded the inserted silence
/// its sound really has tells that instead: after a repair some of it is cut or replaced, and trimming it afterwards does
/// not bring the source text's pauses back.
fn retained_pause(take: &Take, pauses: crate::text::markup::WrittenPause) -> f64 {
    let recorded = take.inserted_silence.unwrap_or(pauses.inserted_s).max(0.0);
    let Some([start, end]) = take.cut else { return recorded };
    if take.duration < end {
        return recorded.min(pauses.inserted_inner_s);
    }
    let leading = pauses.inserted_s - pauses.inserted_inner_s - pauses.trailing_s;
    let head = (leading - start * fit_pace(take)).max(0.0);
    let tail = (pauses.trailing_s - (take.duration - end) * fit_pace(take)).max(0.0);
    recorded.min(pauses.inserted_inner_s + head + tail)
}

fn fit_pace(take: &Take) -> f64 {
    if take.fit_stretch.is_finite() && take.fit_stretch > 0.0 { take.fit_stretch } else { 1.0 }
}

/// Synthesis records inserted_silence in pre-fit seconds. Only the allowance changes
/// scale: the sound, cut and recogniser's timestamps are already in fitted seconds.
fn checked_pauses(take: &Take, text: &str) -> crate::text::markup::WrittenPause {
    let mut pauses = stx::written_pause(text);
    let pace = fit_pace(take);
    let ellipses = pauses.total_s - pauses.inserted_s;
    let inner_ellipses = pauses.inner_s - pauses.inserted_inner_s;
    let retained = retained_pause(take, pauses).min(pauses.inserted_s);
    pauses.inserted_s = retained / pace;
    pauses.inserted_inner_s = pauses.inserted_inner_s.min(retained) / pace;
    let tail_cut = take.cut.map_or(0.0, |[_, end]| (take.duration - end).max(0.0));
    pauses.trailing_s = (pauses.trailing_s / pace - tail_cut).max(0.0).min(pauses.inserted_s - pauses.inserted_inner_s);
    pauses.total_s = pauses.inserted_s + ellipses / pace;
    pauses.inner_s = pauses.inserted_inner_s + inner_ellipses / pace;
    pauses.max_s = (pauses.max_s / pace).min(pauses.total_s);
    pauses
}

/// The inserted silence a repaired take's audio still carries: a cut takes silence where it cuts, but only the written
/// pauses it reaches are lost - a tail cut takes the end pause (a small kept margin stays), a gap cut takes a pause
/// between phrases, at most the longest written one, and never a pause elsewhere. A sentence voiced again keeps the
/// pauses of its own text (the trailing pause is put back by the repair), so only the cuts change the count.
fn surviving_inserted(before: &Take, pauses: crate::text::markup::WrittenPause, edits: &[crate::speech::take_fix::Edit]) -> f64 {
    let pace = fit_pace(before);
    let keep = crate::speech::take_fix::KEEP * pace;
    let mut gap = 0.0;
    let mut tail = false;
    for edit in edits {
        if let crate::speech::take_fix::Edit::Cut { from, to } = edit {
            if *to >= before.duration - 1e-6 {
                tail = true;
            } else {
                // a gap cut joins the phrases of one written pause: it can take no more than the longest pause the text asks
                gap += ((to - from).max(0.0) * pace).min(pauses.max_s.max(0.0));
            }
        }
    }
    let base = retained_pause(before, pauses);
    if before.cut.is_none() {
        if let Some(recorded) = before.inserted_silence {
            // the predecessor already recorded what its sound carries: this repair can only take from it, never restore a
            // pause an earlier repair removed
            let recorded = recorded.max(0.0);
            let trailing_before = pauses.trailing_s.max(0.0).min(recorded);
            let kept_trailing = if tail { trailing_before.min(keep) } else { trailing_before };
            let taken_gap = gap.min(pauses.inserted_inner_s).min((recorded - trailing_before).max(0.0));
            return (recorded - trailing_before - taken_gap + kept_trailing).max(0.0);
        }
    }
    if before.cut.is_some() {
        return (base - gap.min(pauses.inserted_inner_s)).max(0.0);
    }
    let trailing = if tail { pauses.trailing_s.max(0.0).min(keep) } else { pauses.trailing_s.max(0.0) };
    let inner = (pauses.inserted_inner_s.max(0.0) - gap).max(0.0);
    // pauses at the edges of the take are part of the count but neither inner nor trailing
    let edges = (base - pauses.inserted_inner_s.max(0.0) - pauses.trailing_s.max(0.0)).max(0.0);
    inner + trailing + edges
}

fn decode_for_check(file: &Path) -> Result<Vec<f32>, String> {
    let tmp = tempfile::Builder::new().prefix("flags-").tempdir().map_err(|e| e.to_string())?;
    let wav = tmp.path().join("take.wav");
    crate::audio::media::extract_audio(file, &wav, SR, 1)?;
    crate::audio::wavio::read_mono_f32(&wav).map(|(samples, _)| samples)
}

use qc_shared::{CheckAsr, CheckSpec};
#[cfg(test)]
use qc_shared::{record_words, sound_flags};

#[derive(Clone, PartialEq, Eq)]
struct CheckSource {
    audio: TakeAudio,
    digest: String,
}

#[derive(Clone, Debug)]
enum CheckFailure {
    RecordingEdited,
    Other(String),
}

impl From<String> for CheckFailure {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl CheckFailure {
    fn message(self) -> String {
        match self {
            Self::RecordingEdited => t!("speech-recording-edited"),
            Self::Other(message) => message,
        }
    }
}

impl CheckSource {
    fn validate(take: &Take, audio: &TakeAudio) -> Result<(), CheckFailure> {
        if audio.len == 0 || (take.bytes != 0 && audio.len != take.bytes) {
            if take.pending_recording.is_some() {
                return Err(CheckFailure::RecordingEdited);
            }
            return Err(format!("{}: empty or modified take", audio.path.display()).into());
        }
        let [start, end] = take.cut.unwrap_or([0.0, take.duration]);
        if !(take.duration.is_finite() && 0.0 <= start && start < end && end <= take.duration) {
            return Err(format!("{}: invalid check range [{start}, {end})", audio.path.display()).into());
        }
        Ok(())
    }

    fn for_take(take: &Take, audio: TakeAudio) -> Result<Self, CheckFailure> {
        Self::validate(take, &audio)?;
        Ok(Self::capture(audio)?)
    }

    fn capture(audio: TakeAudio) -> Result<Self, String> {
        let digest = Self::digest(&audio.path)?;
        Ok(Self { audio, digest })
    }

    fn digest(path: &Path) -> Result<String, String> {
        #[cfg(test)]
        batch_tests::QC_CAPTURES.set(batch_tests::QC_CAPTURES.get() + 1);
        crate::setup::sha256_file(path, &|| false).map_err(|e| e.to_string())?
            .ok_or_else(|| format!("{}: missing check source", path.display()))
    }
}

struct CheckInput<'a> {
    private_audio: Option<crate::voices::RenderInput>,
    retained: qc_shared::CheckInput<'a>,
    block_reference: Option<&'a BlockReference>,
    reference: Option<SimilarityReference>,
    legacy_words: Option<(u64, std::sync::Arc<str>)>,
    index: Option<(&'a CheckIndex, CheckScope)>,
    recording: Option<&'a std::sync::OnceLock<SpeechProject>>,
    settings: Option<&'a sp::Settings>,
    source: Option<CheckSource>,
    review: bool,
}

impl<'a> CheckInput<'a> {
    #[cfg(test)]
    fn prepare(take: &'a Take, file: PathBuf, needed: bool, decode: fn(&Path) -> Result<Vec<f32>, String>) -> Result<Self, String> {
        Self::prepare_for(take, file, needed, None, false, decode).map_err(CheckFailure::message)
    }

    fn prepare_for(
        take: &'a Take, file: PathBuf, needed: bool, selected: Option<&CheckSource>, review: bool,
        decode: fn(&Path) -> Result<Vec<f32>, String>,
    ) -> Result<Self, CheckFailure> {
        let bind = |retained, source| Self {
            retained, source, review, block_reference: None, reference: None, private_audio: None,
            legacy_words: None, index: None, settings: None, recording: None,
        };
        if !needed {
            return Ok(bind(qc_shared::CheckInput::prepare(take, file, false, decode)?, None));
        }
        let audio = take_audio(&file)?;
        CheckSource::validate(take, &audio)?;
        // Hash the private copy consumed by every model, not the replaceable path in takes/.
        let work = tempfile::Builder::new().prefix("qc-").tempdir().map_err(|e| e.to_string())?;
        let captured = work.path().join(file.file_name().ok_or_else(|| format!("{}: missing check source", file.display()))?);
        crate::voices::RenderInput::copy_audio(&file, &captured)?;
        let source = CheckSource { audio, digest: CheckSource::digest(&captured)? };
        if take.pending_recording.as_ref().is_some_and(|digest| *digest != source.digest) {
            return Err(CheckFailure::RecordingEdited);
        }
        if selected.is_some_and(|original| original != &source) {
            return Err(format!("{}: audio changed during check", file.display()).into());
        }
        let guard = crate::voices::RenderInput::checked_audio(&captured, &source.digest)?;
        let mut retained = qc_shared::CheckInput::prepare(take, captured.clone(), true, decode)
            .map_err(|error| source_diagnostic(error, &captured, &file))?;
        guard.verify(&captured)?;
        // A cut already owns its retained WAV. Uncut inputs must keep the verified copy alive.
        if take.cut.is_none() {
            retained._work = Some(work.into());
        }
        let mut input = bind(retained, Some(source));
        input.private_audio = Some(if take.cut.is_none() {
            guard
        } else {
            crate::voices::RenderInput::open_project_audio(&input.retained.file)?
        });
        Ok(input)
    }

    fn judge(
        &self, spec: CheckSpec, primary: Option<&crate::app::recognition::Heard>,
        noise: impl FnOnce(&Path) -> Result<bool, String>,
        recognise: impl FnOnce(&Path) -> Result<crate::app::recognition::Heard, String>,
        second_opinion: impl FnOnce(&Path) -> Result<Option<crate::app::recognition::Heard>, String>,
        similarity: impl FnOnce(&Path) -> Result<Option<f64>, String>,
    ) -> Result<crate::audio::qc::Check, String> {
        qc_shared::judge_input::<String>(&self.retained, spec, primary, noise, recognise, second_opinion, similarity)
            .map_err(|error| self.diagnostic(error))
    }

    fn diagnostic(&self, error: String) -> String {
        match &self.source {
            Some(source) => source_diagnostic(error, &self.retained.file, &source.audio.path),
            None => error,
        }
    }

    fn verify(&self, block: &Block, slots: &TakeSlots) -> Result<(), String> {
        if indexed_take(block, slots, self.retained.take.n) != Some(self.retained.take) {
            return Err(format!("{}: take {} changed during check", block.id, self.retained.take.n));
        }
        self.verify_audio().map_err(CheckFailure::message)
    }

    fn verify_audio(&self) -> Result<(), CheckFailure> {
        if let Some(source) = &self.source {
            let path = &source.audio.path;
            if (self.review && !path.is_file()) || take_audio(path)? != source.audio
                || crate::setup::sha256_file(path, &|| false).map_err(|e| e.to_string())?.as_ref() != Some(&source.digest)
            {
                if self.retained.take.pending_recording.is_some() {
                    return Err(CheckFailure::RecordingEdited);
                }
                return Err(format!("{}: audio changed during check", path.display()).into());
            }
        }
        Ok(())
    }
}

/// The language a block's take is checked in: the block's own, or under «auto» the one its text is read in
/// (`block_lang`: Russian for a Cyrillic text, as its stresses and numbers are). The check knows the words it expects,
/// so it does not leave their language to be guessed from the sound: a Russian phrase in a voice with an accent was
/// heard as Ukrainian and failed the check. «auto» stays for a text the rules name no language for.
pub(super) fn take_language(project: &SpeechProject, b: &Block) -> String {
    check_language(&b.text, project.lang_of(b))
}

fn check_language(text: &str, lang: &str) -> String {
    Some(crate::text::prep::block_lang(text, lang)).filter(|l| !l.is_empty()).unwrap_or_else(|| "auto".into())
}

fn recorded_language(project: &SpeechProject, b: &Block, take: &Take) -> String {
    take.spoken_lang.clone().unwrap_or_else(|| check_language(&take.text, project.lang_of(b)))
}

/// `preparation::prepare` с адаптером, который выбрал вызывающий: `speech_engines::prepare` адаптер принимает
/// только свой, а проверке нужен `check_adapter` (без знака ударения), а облаку — `adapter` (без тегов движков).
#[cfg(test)]
fn prepare_with(text: &str, o: &preparation::Opts, adapter: crate::text::adapter::Adapter) -> Result<crate::text::prep::Prepared, String> {
    let mut draft = crate::text::prep::prepare(
        text,
        &crate::text::prep::Opts {
            lang: o.lang,
            voice: o.voice,
            engine: o.engine,
            entries: o.entries,
            normalize: o.normalize,
            normalize_off: o.normalize_off,
        },
    );
    if draft.lang == "ru" && o.stress {
        let stressed = crate::engines::stress::shared(o.models_root)?.annotate(&draft.prepared.text)?;
        draft.apply_stress(stressed);
    }
    let manual_stress = draft.manual_stress;
    let mut prepared = draft.finish(adapter);
    prepared.ignored.stress = manual_stress && !crate::engines::get(o.engine).is_some_and(|e| e.reads.stress);
    Ok(prepared)
}

/// The block's text prepared for its engine: `engine_text` is the words it is given, with the pauses and tempo the text
/// asks for still in `text` (a sentence voiced again alone is prepared from its own written text). `stress` says whether
/// the Russian stress model is applied: the voicing does it, a check must not need the model to judge audio it has.
#[cfg(test)]
fn prepared_text_of(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str, stress: bool) -> Result<crate::text::prep::Prepared, String> {
    let entries = checked_dictionary(p, project)?;
    prepare_with(text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), effective_voice(p, project, b)?.as_deref(), &entries, stress), stx::adapter(project.engine_of(b)))
        .map_err(|e| t!("stress-failed", detail = e))
}

/// Whether the projections of a block's sentences add up to the block's own projection: a sentence prepared alone can be
/// given words the whole block was not (a rule anchored to the block's start, a speaker label only a line's start has),
/// and a repair by sentence would then voice words the checked take never said. Whitespace is not a difference: a pause
/// after the last sentence projects to an empty sentence that only adds a space.
fn sentence_projections_add_up(projected: &[String], whole: &str) -> bool {
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    words(&projected.join(" ")) == words(whole)
}

/// Whether a projection mismatch must abandon a sentence repair: only a plan that voices a sentence again depends on the
/// sentence words, while a plan that only cuts the existing sound does not.
fn projection_mismatch_needs_whole(projected: &[String], whole: &str, edits: &[crate::speech::take_fix::Edit]) -> bool {
    !sentence_projections_add_up(projected, whole)
        && edits.iter().any(|e| matches!(e, crate::speech::take_fix::Edit::Revoice { .. }))
}

/// The text the engine is given for a block (`text` is the block's text or the text a take was made from): markup, the
/// direction in square brackets and speaker labels the engine does not read are not part of it. A recognition verdict
/// compares the sound to these words, not to the written form, so notes beside the speech are not counted as missed.
#[cfg(test)]
fn engine_text_of(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str) -> Result<String, String> {
    // the verdict compares words, where the stress mark and ё are levelled; the check must not fail on a machine where
    // RUAccent was removed since the take was voiced, so it prepares the text without the stress model
    checked_text_of(p, project, b, text, false)
}

/// The words the check compares the sound against: the engine's projection, but a stress mark the engine would read as an
/// acute is dropped instead of written as one — recognition never hears it, whatever language the block names.
#[cfg(test)]
fn checked_text_of(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str, stress: bool) -> Result<String, String> {
    let entries = checked_dictionary(p, project)?;
    prepare_with(text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), effective_voice(p, project, b)?.as_deref(), &entries, stress), stx::check_adapter(project.engine_of(b)))
        .map(|prepared| prepared.engine_text)
        .map_err(|e| t!("stress-failed", detail = e))
}

/// A take voiced from a text that has changed since is stale: its key is not the block's current one.
fn stale(take: &Take, current_key: &str) -> bool {
    take.key != current_key
}

type TakeSlots = std::collections::HashMap<u32, usize>;

fn indexed_take<'a>(block: &'a Block, slots: &TakeSlots, n: u32) -> Option<&'a Take> {
    block.takes.get(*slots.get(&n)?).filter(|take| take.n == n)
}

fn take_slots(block: &Block) -> TakeSlots {
    block.takes.iter().enumerate().rev().map(|(i, take)| {
        #[cfg(test)]
        batch_tests::QC_TAKE_VISITS.set(batch_tests::QC_TAKE_VISITS.get() + 1);
        (take.n, i)
    }).collect()
}

#[derive(Clone, Copy)]
struct BlockPosition {
    chapter: usize,
    row: usize,
}

impl BlockPosition {
    fn locate<'a>(self, project: &'a SpeechProject, id: &str) -> Option<&'a Block> {
        project.chapters.get(self.chapter)?.blocks.get(self.row).filter(|block| block.id == id)
    }
}

fn positioned_blocks(project: &SpeechProject) -> impl Iterator<Item = (BlockPosition, &Block)> {
    project.chapters.iter().enumerate().flat_map(|(chapter, ch)| {
        ch.blocks.iter().enumerate().map(move |(row, block)| {
            #[cfg(test)]
            batch_tests::QC_VISITS.set(batch_tests::QC_VISITS.get() + 1);
            (BlockPosition { chapter, row }, block)
        })
    })
}

struct CheckBlock<'a> {
    position: BlockPosition,
    block: &'a Block,
    key: String,
    takes: std::sync::Arc<TakeSlots>,
}

impl<'a> CheckBlock<'a> {
    fn take(&self, n: u32) -> Option<&'a Take> {
        #[cfg(test)]
        batch_tests::QC_TAKE_LOOKUPS.set(batch_tests::QC_TAKE_LOOKUPS.get() + 1);
        indexed_take(self.block, &self.takes, n)
    }

    fn judged(&self, numbers: &[u32]) -> Vec<&'a Take> {
        numbers.iter().filter_map(|&n| self.take(n)).filter(|t| !stale(t, &self.key)).collect()
    }

    fn matches_series(&self, series: &RenderSeries) -> bool {
        let (block, before) = (self.block, &series.block);
        series.key == self.key && same_selection(block, before) && block.error == before.error
            && block.direction == before.direction && block.engine == before.engine
            && block.voice == before.voice && block.lang == before.lang && block.params == before.params
            && block.takes.len() == before.takes.len()
            // As in same_recording, a changed QC verdict does not replace the recording.
            && before.takes.iter().all(|expected| self.take(expected.n).is_some_and(|take| {
                take.file == expected.file && take.key == expected.key
                    && take.source == expected.source && take.created == expected.created
                    && take.bytes == expected.bytes && take.cut == expected.cut && take.text == expected.text
                    && take.spoken_text == expected.spoken_text && take.spoken_lang == expected.spoken_lang
                    && take.duration == expected.duration && take.flawed == expected.flawed
            }))
    }
}

#[cfg(test)]
fn judged_takes<'a>(b: &'a Block, takes: &[u32], current_key: &str) -> impl Iterator<Item = &'a Take> {
    CheckBlock {
        position: BlockPosition { chapter: 0, row: 0 }, block: b, key: current_key.into(), takes: take_slots(b).into(),
    }.judged(takes).into_iter()
}

#[derive(Clone, Copy)]
enum CheckScope {
    Takes,
    Rendered,
    Review,
}

impl CheckScope {
    fn includes(self, block: &Block, active: Option<&Take>, drama_silent: bool, raw_silent: impl FnOnce() -> bool) -> bool {
        if matches!(self, Self::Takes) {
            return true;
        }
        !raw_silent() && (!drama_silent || (matches!(self, Self::Review)
            && silent_drama_target(block, active) == SpeechTarget::Recording))
    }
}

fn load_for_checks(p: &SpeechPaths, pid: &str) -> Result<(SpeechProject, Option<u64>), String> {
    let dir = p.workspace.join(pid);
    let before = crate::app::project_revision_at(&dir)?;
    let project = crate::speech::load(&p.workspace, pid)?;
    // A save racing load can make the loaded project belong to either revision.
    let revision = (before == crate::app::project_revision_at(&dir)?).then_some(before);
    Ok((project, revision))
}

struct IndexedCheckBlock {
    position: BlockPosition,
    id: String,
    text: String,
    hidden: bool,
    voice: Option<String>,
    engine: String,
    lang: String,
    active: Option<u32>,
    approval: (bool, Option<u32>, bool),
    source: Option<usize>,
    layout: std::sync::Mutex<Option<std::sync::Arc<CheckLayout>>>,
}

struct CheckLayout {
    recordings: Vec<(u32, bool)>,
    raw_silent: std::sync::OnceLock<bool>,
    takes: std::sync::Arc<TakeSlots>,
}

type BoundLayouts = std::collections::HashMap<usize, std::sync::Arc<CheckLayout>>;

struct CheckIndex {
    pid: String,
    revision: Option<u64>,
    continuation: bool,
    chapters: Vec<(String, usize)>,
    by_id: std::collections::HashMap<String, usize>,
    blocks: Vec<IndexedCheckBlock>,
}

impl CheckIndex {
    fn recordings(block: &Block) -> impl Iterator<Item = (u32, bool)> + '_ {
        block.takes.iter().map(|take| {
            #[cfg(test)]
            batch_tests::QC_LAYOUT_TAKES.set(batch_tests::QC_LAYOUT_TAKES.get() + 1);
            (take.n, take.source == "own")
        })
    }

    // An unversioned replacement can move a predecessor. Take layouts are checked lazily at bind.
    fn matches(&self, project: &SpeechProject, pid: &str, revision: Option<u64>) -> bool {
        revision.is_some() && self.revision == revision && self.pid == pid
            && self.continuation == project.settings.continuation
            && self.chapters.len() == project.chapters.len()
            && self.chapters.iter().zip(&project.chapters).all(|((id, len), chapter)| {
                *id == chapter.id && *len == chapter.blocks.len()
            })
            && self.blocks.iter().zip(project.blocks()).all(|(item, block)| {
                #[cfg(test)]
                batch_tests::QC_LAYOUT_BLOCKS.set(batch_tests::QC_LAYOUT_BLOCKS.get() + 1);
                item.id == block.id && item.text == block.text && item.hidden == block.hidden
                    && item.active == block.active && item.voice == project.voice_of(block)
                    && item.engine == project.engine_of(block) && item.lang == project.lang_of(block)
                    && item.approval == (block.review == "approved", block.approved_take, block.approved_take_inferred)
            })
    }

    fn build(project: &SpeechProject, pid: &str, revision: Option<u64>) -> Result<Self, String> {
        #[cfg(test)]
        batch_tests::QC_CONTINUATION_BUILDS.set(batch_tests::QC_CONTINUATION_BUILDS.get() + 1);
        let mut last = std::collections::HashMap::new();
        let mut by_id = std::collections::HashMap::new();
        let mut blocks = Vec::new();
        for (position, block) in positioned_blocks(project) {
            #[cfg(test)]
            batch_tests::QC_LAYOUT_BLOCKS.set(batch_tests::QC_LAYOUT_BLOCKS.get() + 1);
            // As in continuation_index, a preceding line masks older ones even without a take.
            // Defer resolving its active number until a consumer actually needs its audio.
            let voice = project.voice_of(block);
            let source = if project.settings.continuation {
                let previous = last.entry(voice.clone()).or_insert(None);
                let source = *previous;
                if !block.hidden && !sp::says_nothing(&block.text) {
                    *previous = block.active.map(|_| blocks.len());
                }
                source
            } else {
                None
            };
            if by_id.insert(block.id.clone(), blocks.len()).is_some() {
                return Err(format!("{}: duplicate block id", block.id));
            }
            blocks.push(IndexedCheckBlock {
                position, id: block.id.clone(), text: block.text.clone(), hidden: block.hidden,
                voice, engine: project.engine_of(block).into(), lang: project.lang_of(block).into(),
                active: block.active, approval: (block.review == "approved", block.approved_take, block.approved_take_inferred),
                source, layout: Default::default(),
            });
        }
        let chapters = project.chapters.iter().map(|ch| (ch.id.clone(), ch.blocks.len())).collect();
        Ok(Self { pid: pid.into(), revision, continuation: project.settings.continuation, chapters, by_id, blocks })
    }

    fn bind<'a>(
        &self, batch: &mut KeyBatch<'a>, index: usize, bound: &mut BoundLayouts,
    ) -> Result<(&'a Block, std::sync::Arc<CheckLayout>), String> {
        let project = batch.project;
        let mut resolve = |at: usize| -> Result<_, String> {
            let item = &self.blocks[at];
            let block = item.position.locate(project, &item.id).ok_or_else(|| format!("{}: block changed during check", item.id))?;
            let layout = bound.entry(at).or_insert_with(|| {
                let mut cached = item.layout.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(layout) = cached.as_ref() {
                    if layout.recordings.len() == block.takes.len()
                        && layout.recordings.iter().copied().eq(Self::recordings(block))
                    {
                        return layout.clone();
                    }
                }
                let layout = std::sync::Arc::new(CheckLayout {
                    recordings: Self::recordings(block).collect(),
                    takes: take_slots(block).into(),
                    raw_silent: Default::default(),
                });
                *cached = Some(layout.clone());
                layout
            });
            Ok((block, layout.clone()))
        };
        let item = &self.blocks[index];
        let (block, layout) = resolve(index)?;
        let has_own = block.own_ref.as_ref().is_some_and(|r| !r.file.is_empty());
        if let Some(previous) = item.source.filter(|_| !has_own && !crate::engines::is_cloud(&item.engine)) {
            let (source, previous) = resolve(previous)?;
            if let Some(active) = source.active.and_then(|n| indexed_take(source, &previous.takes, n)) {
                batch.sources.insert(&block.id, (source, active));
            }
        }
        Ok((block, layout))
    }
}

#[derive(Hash, PartialEq, Eq)]
struct LegacyProjection {
    text: String,
    lang: String,
    engine: String,
    voice: String,
}

#[derive(PartialEq, Eq)]
enum BlockReference {
    Own { file: String, digest: String },
    Continuation {
        block: String,
        number: u32,
        file: String,
        digest: Option<String>,
        transcript: std::sync::Arc<str>,
        eligible: bool,
    },
}

impl KeyBatch<'_> {
    fn block_reference(&self, pid: &str, block: &Block) -> Result<Option<BlockReference>, String> {
        let engine = self.project.engine_of(block);
        if crate::engines::is_cloud(engine) {
            return Ok(None);
        }
        if let Some(reference) = block.own_ref.as_ref().filter(|r| !r.file.is_empty()) {
            let path = self.paths.workspace.join(pid).join("refs").join(&reference.file);
            let digest = CheckSource::digest(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            return Ok(Some(BlockReference::Own { file: reference.file.clone(), digest }));
        }
        let Some(&(source, take)) = self.sources.get(block.id.as_str()) else { return Ok(None) };
        // Follow the source bound into the key, including a predecessor from a different engine.
        // An absent historical recording must not compare equal to a later file at the same path.
        let digest = if take.file.is_empty() {
            None
        } else {
            let file = takes_dir(self.paths, pid).join(&take.file);
            match crate::setup::sha256_file(&file, &|| false) {
                Ok(digest) => digest,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(format!("{}: {e}", file.display())),
            }
        };
        let transcript = match take.spoken_text.as_deref() {
            Some(words) => std::sync::Arc::from(words),
            None => self.legacy_words(source, take),
        };
        let eligible = crate::engines::get(engine).is_some_and(|manifest| manifest.continuation)
            && render_preset(self.project, block).is_none()
            && take.duration > 0.5 && take.duration <= self.limit + 0.5;
        Ok(Some(BlockReference::Continuation {
            block: source.id.clone(), number: take.n, file: take.file.clone(), digest, transcript,
            eligible,
        }))
    }

    fn legacy_words(&self, block: &Block, take: &Take) -> std::sync::Arc<str> {
        // Normalization and compiled rules belong to this batch, never to a later publication.
        let key = LegacyProjection {
            text: take.text.clone(),
            lang: recorded_language(self.project, block, take),
            engine: take_engine(self.project, block, take).into(),
            voice: take.voice.clone(),
        };
        self.legacy_projections.borrow_mut().entry(key).or_insert_with_key(|key| {
            #[cfg(test)]
            batch_tests::QC_LEGACY_PROJECTIONS.set(batch_tests::QC_LEGACY_PROJECTIONS.get() + 1);
            let voice = (!key.voice.is_empty()).then_some(key.voice.as_str());
            let opts = prep_opts(self.paths, self.project, &key.lang, &key.engine, voice, &[], false);
            let draft = crate::text::prep::prepare_compiled(&key.text, &opts.rules(), &self.compiled);
            projected_words(&draft.prepared.text, &draft.lang, &key.engine).into()
        }).clone()
    }
}

struct CheckSnapshot<'a> {
    recording: std::sync::OnceLock<SpeechProject>,
    batch: KeyBatch<'a>,
    scope: CheckScope,
    render_scope: Option<&'a Scope>,
    index: std::sync::Arc<CheckIndex>,
    blocks: Vec<CheckBlock<'a>>,
    by_id: std::collections::HashMap<&'a str, usize>,
}

impl<'a> CheckSnapshot<'a> {
    fn new(
        p: &'a SpeechPaths, project: &'a SpeechProject, ids: Option<&std::collections::HashSet<&str>>, scope: CheckScope,
        pid: &str, cache: &KeyLru, revision: Option<u64>,
    ) -> Result<Self, String> {
        let mut batch = KeyBatch::without_sources(p, project)?;
        let (index, blocks, by_id) = with_cached_preparation(&mut batch, cache, true, |batch, known, stored, cached| {
            if cached.as_ref().is_none_or(|index| !index.matches(project, pid, revision)) {
                *cached = None;
                *cached = Some(std::sync::Arc::new(CheckIndex::build(project, pid, revision)?));
            }
            let index = cached.as_ref().expect("built check index");
            let mut blocks = Vec::new();
            let mut by_id = std::collections::HashMap::new();
            let mut bound = BoundLayouts::new();
            let select = |at: usize| -> Result<(), String> {
                let (block, layout) = index.bind(batch, at, &mut bound)?;
                // Only the raw eligibility is revision-bound; dictionary silence belongs to the prepared key.
                let raw_silent = || *layout.raw_silent.get_or_init(|| block.hidden || sp::silent_for(project, block));
                if !matches!(scope, CheckScope::Takes) && raw_silent() {
                    return Ok(());
                }
                let takes = layout.takes.clone();
                let active = block.active.and_then(|n| indexed_take(block, &takes, n));
                let (identity, drama_silent) = batch.identity_with_active(block, active, Some((known, stored)));
                if scope.includes(block, active, drama_silent, raw_silent) {
                    let key = if matches!(scope, CheckScope::Rendered) {
                        identity.into_render()
                    } else {
                        identity.into_selected()
                    };
                    by_id.insert(block.id.as_str(), blocks.len());
                    blocks.push(CheckBlock { position: index.blocks[at].position, block, key, takes });
                }
                Ok(())
            };
            if let Some(ids) = ids {
                let mut selected: Vec<_> = ids.iter().filter_map(|id| index.by_id.get(*id).copied()).collect();
                selected.sort_unstable();
                selected.into_iter().try_for_each(select)?;
            } else {
                (0..index.blocks.len()).try_for_each(select)?;
            }
            Ok::<_, String>((index.clone(), blocks, by_id))
        })?;
        Ok(Self { batch, scope, render_scope: None, index, blocks, by_id, recording: Default::default() })
    }

    fn get(&self, id: &str) -> Option<&CheckBlock<'a>> {
        self.by_id.get(id).map(|&index| &self.blocks[index])
    }
}

struct TakePlan<'a> {
    index: usize,
    block: &'a Block,
    take: &'a Take,
    lang: String,
    asr: CheckAsr,
    last: bool,
}

fn check_plan<'a>(
    snapshot: &CheckSnapshot<'a>, made: &BTreeMap<String, Vec<u32>>, recognise: bool,
) -> Result<(Vec<TakePlan<'a>>, Option<crate::app::recognition::CheckModel>), String> {
    let (p, project) = (snapshot.batch.paths, snapshot.batch.project);
    let qc = &project.settings.qc;
    let mut model: Option<crate::app::recognition::CheckModel> = None;
    let mut plan = Vec::new();
    for (index, (id, numbers)) in made.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        let Some(entry) = snapshot.get(id) else { continue };
        let block = entry.block;
        let takes = entry.judged(numbers);
        for (i, &take) in takes.iter().enumerate() {
            let lang = recorded_language(project, block, take);
            let required = recognise || qc.takes > 1 || takes.len() > 1 || take.source == "own";
            let asr = if !required && !qc.asr_check {
                CheckAsr::Disabled
            } else {
                if model.is_none() {
                    model = Some(crate::app::recognition::CheckModel::selected(&p.repo_root, &p.models_root)?);
                }
                let selected = model.as_ref().ok_or("missing QC model")?;
                if selected.supports(&lang, required)? { CheckAsr::Enabled } else { CheckAsr::Listen }
            };
            plan.push(TakePlan { index, block, take, lang, asr, last: i + 1 == takes.len() });
        }
    }
    Ok((plan, model))
}

fn portion_len(plan: &[TakePlan]) -> usize {
    let mut seconds = 0.0;
    for (index, item) in plan.iter().take(crate::app::recognition::BATCH_FILES).enumerate() {
        let [start, end] = item.take.cut.unwrap_or([0.0, item.take.duration]);
        seconds += end - start;
        if seconds > crate::app::recognition::BATCH_SECONDS as f64 {
            return index.max(1);
        }
    }
    plan.len().min(crate::app::recognition::BATCH_FILES)
}

fn similarity_voice(project: &SpeechProject, item: &TakePlan) -> Option<String> {
    similarity_target(project, item.block, item.take)
}

fn similarity_target(project: &SpeechProject, block: &Block, take: &Take) -> Option<String> {
    let engine = if take.source == "ab" { take_engine(project, block, take) } else { project.engine_of(block) };
    if !project.settings.qc.similarity || take.source == "own" || crate::engines::is_cloud(engine) {
        return None;
    }
    if take.source == "ab" {
        let voice = &take.voice;
        if voice.is_empty() || voice.starts_with("ref:") || take.matched_audio.is_some()
            || matches!(&take.origin, Some(sp::TakeOrigin::Rendered { voice: sp::VoiceOrigin::Continuation { .. }, .. }))
            || preset_of(engine, Some(voice)).is_some()
        { return None; }
        return Some(voice.clone());
    }
    project.voice_of(block).filter(|v| preset_of(engine, Some(v)).is_none())
}

pub(super) fn check_recording(
    p: &SpeechPaths, pid: &str, pending: &Block, take: &Take,
    #[cfg(test)] recognise: Option<fn(&Path) -> Result<crate::app::recognition::Heard, String>>,
) -> Result<SpeechProject, String> {
    let (project, revision) = load_for_checks(p, pid)?;
    let id = &pending.id;
    let snapshot = match CheckSnapshot::new(p, &project, Some(&[id.as_str()].into()), CheckScope::Takes, pid, &KEY_CACHE, revision) {
        Ok(snapshot) => snapshot,
        // A deleted import target takes precedence even when dictionary validation prevents indexing.
        Err(_) if !positioned_blocks(&project).any(|(_, b)| &b.id == id) => return Err(t!("speech-recording-edited")),
        Err(error) => return Err(error),
    };
    let entry = snapshot.get(id).ok_or_else(|| t!("speech-recording-edited"))?;
    if !same_selection(entry.block, pending) || entry.take(take.n) != Some(take) || entry.key != take.key
        || take.pending_recording.is_none()
    {
        return Err(t!("speech-recording-edited"));
    }
    // Pending imports must still be the submitted recording before any ASR language or model checks.
    let source = CheckSource::capture(take_audio(&takes_dir(p, pid).join(&take.file))?)?;
    if take.pending_recording.as_ref() != Some(&source.digest) {
        return Err(t!("speech-recording-edited"));
    }
    let batch = ReviewBatch {
        made: BTreeMap::from([(id.clone(), vec![take.n])]),
        sources: BTreeMap::from([(id.clone(), ReviewSource::Pending(source))]),
        #[cfg(test)]
        recognise,
    };
    let (count, _) = run_checks(pid, &snapshot, &batch.made, true, &|_| {}, None, Some(&batch), #[cfg(test)] batch.recognise)?;
    if count != 1 {
        return Err(t!("speech-recording-edited"));
    }
    snapshot.recording.into_inner().ok_or_else(|| t!("speech-recording-edited"))
}

/// `recognise` checks the text by recognition whatever the project's settings say.
pub(crate) fn check_takes(p: &SpeechPaths, pid: &str, made: &BTreeMap<String, Vec<u32>>, recognise: bool, progress: &dyn Fn(Value)) -> Result<Vec<String>, String> {
    crate::jobs::check_cancelled()?;
    let (project, revision) = load_for_checks(p, pid)?;
    let ids = made.keys().map(String::as_str).collect();
    let snapshot = CheckSnapshot::new(p, &project, Some(&ids), CheckScope::Takes, pid, &KEY_CACHE, revision)?;
    run_checks(pid, &snapshot, made, recognise, progress, None, None, #[cfg(test)] None).map(|(_, failed)| failed)
}

fn same_check_target(block: &Block, before: &Block) -> bool {
    if block == before {
        return true;
    }
    let mut target = block.clone();
    target.active = before.active;
    target.pinned = before.pinned;
    restore_review(&mut target, before);
    &target == before
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DictionaryEvidence {
    Inline(blake3::Hash),
    Planned(blake3::Hash),
    Sidecar(Option<blake3::Hash>),
}

// Both shared readers take paths. Verify identity across their read without denying
// atomic replacement of the live dictionary during validation.
struct DictionaryRead {
    #[cfg(unix)]
    _file: std::fs::File,
    bytes: Vec<u8>,
    digest: blake3::Hash,
    #[cfg(unix)]
    metadata: std::fs::Metadata,
    #[cfg(windows)]
    identity: ([u64; 3], i64),
}

impl DictionaryRead {
    #[cfg(windows)]
    fn identity(file: &std::fs::File) -> std::io::Result<([u64; 3], i64)> {
        use std::ffi::c_void;
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetFileInformationByHandleEx(handle: *mut c_void, class: i32, data: *mut c_void, size: u32) -> i32;
        }
        const FILE_ID_INFO: i32 = 18;
        const FILE_BASIC_INFO: i32 = 0;
        let mut id = [0u64; 3];
        let mut basic = [0i64; 5];
        // SAFETY: the borrowed handle stays open. FILE_ID_INFO is a volume serial and
        // 128-bit ID; FILE_BASIC_INFO is four LARGE_INTEGERs and a padded attributes DWORD.
        let ok = unsafe {
            GetFileInformationByHandleEx(file.as_raw_handle(), FILE_ID_INFO, id.as_mut_ptr().cast(), 24) != 0
                && GetFileInformationByHandleEx(file.as_raw_handle(), FILE_BASIC_INFO, basic.as_mut_ptr().cast(), 40) != 0
        };
        if !ok {
            return Err(std::io::Error::last_os_error());
        }
        Ok((id, basic[3])) // ChangeTime also detects a rename away and back.
    }

    fn open(path: &Path) -> Result<Option<Self>, String> {
        let mut file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        #[cfg(unix)]
        let metadata = file.metadata().map_err(|e| format!("{}: {e}", path.display()))?;
        #[cfg(windows)]
        let identity = Self::identity(&file).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Some(Self {
            digest: blake3::hash(&bytes),
            bytes,
            #[cfg(unix)]
            _file: file,
            #[cfg(unix)]
            metadata,
            #[cfg(windows)]
            identity,
        }))
    }

    fn unchanged(&self, path: &Path) -> Result<bool, String> {
        let Some(now) = Self::open(path)? else { return Ok(false) };
        if self.digest != now.digest {
            return Ok(false);
        }
        #[cfg(windows)]
        {
            Ok(self.identity == now.identity)
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let identity = |m: &std::fs::Metadata| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
            Ok(identity(&self.metadata) == identity(&now.metadata))
        }
        #[cfg(not(any(unix, windows)))]
        Ok(false)
    }
}

impl DictionaryEvidence {
    // Storage writes the entries as compact JSON. Derive evidence from the entries it actually
    // returned, never from a second read of a file that may already have been replaced.
    fn planned(project: &SpeechProject) -> Result<blake3::Hash, String> {
        use std::io::Write;
        let mut digest = blake3::Hasher::new();
        let mut writer = std::io::BufWriter::new(&mut digest);
        serde_json::to_writer(&mut writer, &project.dictionary).map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())?;
        drop(writer);
        Ok(digest.finalize())
    }
}

struct CheckRevision {
    revision: u64,
    document: blake3::Hash,
    dictionary: DictionaryEvidence,
    sidecar_digest: Option<blake3::Hash>,
    project: SpeechProject,
    moved: std::cell::OnceCell<std::collections::HashMap<String, BlockPosition>>,
    verified: std::collections::HashSet<String>,
    norms: BTreeMap<Option<String>, crate::audio::flags::Norm>,
}

impl CheckRevision {
    // Called under the storage writer lock after pending saves have been recovered. As in
    // storage, only a regular file is a sidecar; absence and an empty JSON array are distinct.
    fn refresh_dictionary(
        &mut self, dir: &Path, snapshot: &crate::speech::storage::Recovery,
        planned: Option<(&SpeechProject, blake3::Hash)>,
    ) -> Result<(), String> {
        if matches!(self.dictionary, DictionaryEvidence::Inline(_)) {
            return Ok(());
        }
        let file = dir.join("dictionary.json");
        let io_error = |e: std::io::Error| format!("{}: {e}", file.display());
        match std::fs::symlink_metadata(&file) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err(format!("{}: expected a regular file", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.project.dictionary.clear();
                self.dictionary = DictionaryEvidence::Sidecar(None);
                self.sidecar_digest = None;
                return Ok(());
            }
            Err(e) => return Err(io_error(e)),
        }
        let Some(read) = DictionaryRead::open(&file)? else {
            self.project.dictionary.clear();
            self.dictionary = DictionaryEvidence::Sidecar(None);
            self.sidecar_digest = None;
            return Ok(());
        };
        let digest = read.digest;
        if self.sidecar_digest == Some(digest) {
            return Ok(());
        }
        if planned.is_some_and(|(_, key)| key == digest) {
            self.project.dictionary.clear();
            self.dictionary = DictionaryEvidence::Planned(digest);
            self.sidecar_digest = Some(digest);
        } else {
            let mut carrier = SpeechProject::default();
            crate::speech::storage::attach_verified_dictionary(dir, &mut carrier, snapshot)?;
            if !read.unchanged(&file)? {
                return Err(format!("{}: dictionary changed during check", file.display()));
            }
            self.sidecar_digest = Some(read.digest);
            #[cfg(test)]
            batch_tests::QC_SIDECAR_ENTRIES.set(batch_tests::QC_SIDECAR_ENTRIES.get() + carrier.dictionary.len());
            if let Some((_, key)) = planned.filter(|(book, _)| book.dictionary == carrier.dictionary) {
                self.project.dictionary.clear();
                self.dictionary = DictionaryEvidence::Planned(key);
                return Ok(());
            }
            self.dictionary = DictionaryEvidence::Sidecar(Some(read.digest));
            self.project.dictionary = carrier.dictionary;
        }
        Ok(())
    }

    fn current<'a>(
        slot: &'a mut Option<Self>, p: &SpeechPaths, pid: &str, refresh: bool, planned: Option<(&SpeechProject, blake3::Hash)>,
    ) -> Result<&'a mut Self, String> {
        let dir = p.workspace.join(pid);
        if !refresh {
            let revision = crate::app::project_revision_at(&dir)?;
            if slot.as_ref().is_some_and(|seen| seen.revision == revision) {
                return Ok(slot.as_mut().expect("observed check revision"));
            }
        }
        // The marker does not cover independent replacements. Bind the parsed book to the exact
        // bytes observed under the storage lock, not to a second read or a file timestamp.
        crate::speech::storage::with_snapshot_lock(&p.workspace, pid, true, |snapshot| {
            let revision = crate::app::project_revision_at(&dir)?;
            let path = crate::speech::project_path(&p.workspace, pid);
            let text = std::fs::read_to_string(&path).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    t!("project-missing", pid = pid.to_string())
                } else {
                    format!("{}: {e}", path.display())
                }
            })?;
            let document = blake3::hash(text.as_bytes());
            #[cfg(test)]
            batch_tests::QC_DOCUMENT_BYTES.set(batch_tests::QC_DOCUMENT_BYTES.get() + text.len());
            if let Some(seen) = slot.as_mut().filter(|seen| seen.revision == revision && seen.document == document) {
                return seen.refresh_dictionary(&dir, snapshot, planned);
            }
            #[cfg(test)]
            batch_tests::QC_DOCUMENT_PARSES.set(batch_tests::QC_DOCUMENT_PARSES.get() + 1);
            let invalid = |e: serde_json::Error| format!("{}: {e}", path.display());
            let value: Value = serde_json::from_str(&text).map_err(invalid)?;
            if value.get("kind").and_then(Value::as_str) != Some(sp::KIND) {
                return Err(format!("project {pid} is not a speech project"));
            }
            let mut project: SpeechProject = serde_json::from_value(value).map_err(invalid)?;
            let (dictionary, sidecar_digest) = if !project.dictionary.is_empty() {
                (DictionaryEvidence::Inline(document), None)
            } else if let Some(previous) = slot.take().filter(|s| !matches!(s.dictionary, DictionaryEvidence::Inline(_))) {
                project.dictionary = previous.project.dictionary;
                (previous.dictionary, previous.sidecar_digest)
            } else {
                (DictionaryEvidence::Sidecar(None), None)
            };
            sp::infer_approvals(&mut project);
            let mut observed = Self {
                revision,
                document,
                dictionary,
                sidecar_digest,
                project,
                moved: Default::default(),
                verified: Default::default(),
                norms: BTreeMap::new(),
            };
            observed.refresh_dictionary(&dir, snapshot, planned)?;
            *slot = Some(observed);
            Ok(())
        })?;
        Ok(slot.as_mut().expect("loaded check revision"))
    }

    fn verify(&mut self, entry: &CheckBlock, settings: &sp::QcSettings, review: bool) -> Result<bool, String> {
        let before = entry.block;
        if self.verified.contains(&before.id) {
            return Ok(false);
        }
        #[cfg(test)]
        batch_tests::QC_TARGET_COMPARISONS.set(batch_tests::QC_TARGET_COMPARISONS.get() + 1);
        let changed = || format!("{}: block changed during check", before.id);
        let at = entry.position;
        let block = match at.locate(&self.project, &before.id) {
            Some(block) => block,
            _ => {
                let positions = self.moved.get_or_init(|| {
                    positioned_blocks(&self.project).map(|(pos, b)| (b.id.clone(), pos)).collect()
                });
                let pos = positions.get(&before.id).ok_or_else(changed)?;
                &self.project.chapters[pos.chapter].blocks[pos.row]
            }
        };
        let manual = !same_selection(block, before);
        if self.project.settings.qc != *settings || !same_check_target(block, before) || (review && manual) {
            return Err(changed());
        }
        self.verified.insert(before.id.clone());
        Ok(manual)
    }
}

// Legacy takes need the planned words, but a dictionary that became unreadable or invalid
// must still fail at judgment. Only keep the most recent evidence, including validation errors.
struct LegacyValidation {
    local: Option<DictionaryEvidence>,
    local_result: Result<(), String>,
    global: Option<(blake3::Hash, Result<(), String>)>,
}

impl LegacyValidation {
    fn new() -> Self {
        Self { local: None, local_result: Ok(()), global: None }
    }

    fn check(&mut self, batch: &KeyBatch, project: &SpeechProject, evidence: DictionaryEvidence) -> Result<(), String> {
        use crate::text::pron_dict;

        let path = pron_dict::global_path(&batch.paths.repo_root);
        let read = DictionaryRead::open(&path)?;
        if self.local != Some(evidence) {
            self.local = Some(evidence);
            self.global = None;
            self.local_result = if matches!(evidence, DictionaryEvidence::Planned(_)) || project.dictionary == batch.project.dictionary {
                Ok(())
            } else {
                #[cfg(test)]
                batch_tests::QC_DICT_VALIDATIONS.set(batch_tests::QC_DICT_VALIDATIONS.get() + 1);
                pron_dict::validate(&project.dictionary).map_err(|e| format!("{} (project): {e}", path.display()))
            };
        }
        self.local_result.clone()?;
        let Some(read) = read else { return Ok(()) };
        self.check_global(batch, &read)
    }

    fn check_global(&mut self, batch: &KeyBatch, read: &DictionaryRead) -> Result<(), String> {
        let digest = read.digest;
        if let Some((_, result)) = self.global.as_ref().filter(|(key, _)| *key == digest) {
            return result.clone();
        }
        #[cfg(test)]
        batch_tests::QC_GLOBAL_LOOKUPS.set(batch_tests::QC_GLOBAL_LOOKUPS.get() + 1);
        use crate::text::pron_dict;
        let root = &batch.paths.repo_root;
        let path = pron_dict::global_path(root);
        let result = pron_dict::compiled_with_global(root, &batch.project.dictionary);
        let compiled = if read.unchanged(&path)? {
            result
        } else {
            // The captured version has already disappeared. The path-only reader must
            // validate those bytes, not label the replacement's verdict with their digest.
            let io_error = |e: std::io::Error| format!("{}: {e}", path.display());
            let dir = tempfile::tempdir().map_err(io_error)?;
            let copy = pron_dict::global_path(dir.path());
            std::fs::create_dir_all(copy.parent().expect("global dictionary directory")).map_err(io_error)?;
            std::fs::write(&copy, &read.bytes).map_err(io_error)?;
            pron_dict::compiled_with_global(dir.path(), &batch.project.dictionary)
                .map_err(|e| e.replacen(&copy.display().to_string(), &path.display().to_string(), 1))
        };
        #[cfg(test)]
        if !compiled.as_ref().is_ok_and(|current| current.content_key() == batch.compiled.content_key()) {
            batch_tests::QC_DICT_VALIDATIONS.set(batch_tests::QC_DICT_VALIDATIONS.get() + 1);
        }
        let result = compiled.map(|_| ());
        self.global = Some((digest, result.clone()));
        result
    }
}

fn run_checks(
    pid: &str, snapshot: &CheckSnapshot, made: &BTreeMap<String, Vec<u32>>, recognise: bool, progress: &dyn Fn(Value),
    mut series: Option<&mut BTreeMap<String, RenderSeries>>, review: Option<&ReviewBatch>,
    #[cfg(test)] listener: Option<fn(&Path) -> Result<crate::app::recognition::Heard, String>>,
) -> Result<(usize, Vec<String>), String> {
    let (p, project) = (snapshot.batch.paths, snapshot.batch.project);
    let owner = crate::jobs::current();
    let (plan, model) = check_plan(snapshot, made, recognise)?;
    if plan.is_empty() {
        return Ok((0, Vec::new()));
    }
    #[cfg(test)]
    let simulated = listener.is_some();
    #[cfg(not(test))]
    let simulated = false;
    let count = plan.iter().filter(|item| item.asr == CheckAsr::Enabled).count();
    let verify = |installed| {
        crate::jobs::check_cancelled()?;
        match (&owner, crate::jobs::current()) {
            (None, None) => {}
            (Some(a), Some(b)) if std::sync::Arc::ptr_eq(a, &b) => {}
            _ => return Err(crate::jobs::CANCELLED.to_string()),
        }
        if let Some(model) = &model {
            model.verify(&p.repo_root, &p.models_root, installed)?;
        }
        crate::jobs::check_cancelled()
    };
    verify(false)?;
    let want = &project.settings.qc.heuristics;
    let mut queued = std::collections::HashMap::new();
    let mut block_references = std::collections::HashMap::new();
    let mut similarity_references = BTreeMap::new();
    for item in &plan {
        crate::jobs::check_cancelled()?;
        if item.block.own_ref.is_some() || snapshot.batch.sources.contains_key(item.block.id.as_str()) {
            block_references.entry(item.block.id.as_str()).or_insert_with(|| {
                snapshot.batch.block_reference(pid, item.block)
            });
        }
        let similarity = similarity_voice(project, item);
        if let Some(voice) = &similarity {
            similarity_references.entry(voice.clone()).or_insert_with(|| SimilarityReference::read(p, voice).map(|r| r.0));
        }
        if measures_sound(want, item.asr == CheckAsr::Enabled) || similarity.is_some() {
            let captured = queued.entry((item.block.id.as_str(), item.take.n)).or_insert_with(|| {
                match review.map(|batch| &batch.sources[&item.block.id]) {
                    Some(ReviewSource::Pending(source)) => Ok(source.clone()),
                    Some(ReviewSource::Planned(audio)) => CheckSource::for_take(item.take, audio.clone()),
                    None => take_audio(&takes_dir(p, pid).join(&item.take.file))
                        .map_err(CheckFailure::Other)
                        .and_then(|audio| CheckSource::for_take(item.take, audio)),
                }
            });
            if let Some(expected) = &item.take.pending_recording {
                if &captured.as_ref().map_err(|e| e.clone().message())?.digest != expected {
                    return Err(t!("speech-recording-edited"));
                }
            }
        }
    }
    let needs_similarity = !similarity_references.is_empty();
    let needs_asr = count > 0 && !simulated;
    let vad_parts = || crate::engines::vad::missing(&p.models_root).map_err(crate::engines::vad::resolution_error);
    if needs_asr {
        vad_parts()?;
    }
    if needs_similarity || needs_asr {
        tts_host::make_room(&p.models_root);
        crate::app::ensure_job_components(&p.repo_root, &p.models_root, needs_similarity, false, &|ev| progress(ev))?;
    }
    let guard = || verify(needs_asr);
    if needs_asr {
        verify(false)?;
        crate::app::recognition::ensure(&p.repo_root, &p.models_root, "", &|ev| progress(ev))?;
        guard()?;
        // ASR setup may have installed a shared server or changed the active generation.
        let vad = vad_parts()?;
        crate::app::ensure_components(&p.repo_root, &vad.iter().map(String::as_str).collect::<Vec<_>>(), &|ev| progress(ev))?;
        progress(json!({ "type": "progress", "stage": "speech_qc", "msg": t!("render-qc-start", count = count as i64) }));
    }
    guard()?;
    let mut embedder = if needs_similarity {
        Some(dub_faces::VoiceEmbedder::load(&dub_faces::wespeaker_path(&p.models_root)).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let mut refs = BTreeMap::new();
    let mut checked = 0;
    let mut failed = Vec::new();
    let mut errors = Vec::new();
    let mut group = Vec::new();
    let mut checks = Vec::new();
    let mut incomplete = false;
    let manual = std::cell::RefCell::new(std::collections::HashSet::new());
    let verify_target = |fresh: &mut CheckRevision, before: &Block| -> Result<(), String> {
        let entry = snapshot.get(&before.id).expect("planned check");
        // A choice seen in any portion ends automatic ranking even if later undone.
        if fresh.verify(entry, &project.settings.qc, review.is_some())? {
            manual.borrow_mut().insert(before.id.clone());
        }
        Ok(())
    };
    let mut remaining = plan.as_slice();
    let observed = std::cell::RefCell::new(None);
    let planned_dictionary = Some((project, DictionaryEvidence::planned(project)?));
    let mut validation = LegacyValidation::new();
    while !remaining.is_empty() {
        let (batch, rest) = remaining.split_at(portion_len(remaining));
        remaining = rest;
        let revision = std::cell::Cell::new(None);
        let batch_guard = || {
            guard()?;
            let mut slot = observed.borrow_mut();
            // Even a failed portion can be followed by an edit that did not advance the marker.
            let fresh = CheckRevision::current(&mut slot, p, pid, revision.get().is_none(), planned_dictionary)?;
            if revision.get() != Some(fresh.revision) {
                for item in batch {
                    verify_target(fresh, item.block)?;
                }
                revision.set(Some(fresh.revision));
            }
            Ok(())
        };
        let mut inputs = Vec::new();
        let mut files = Vec::new();
        for item in batch {
            batch_guard()?;
            let b = item.block;
            let take = item.take;
            let voice = similarity_voice(project, item);
            let enabled = item.asr == CheckAsr::Enabled;
            if item.asr == CheckAsr::Listen {
                progress(json!({ "type": "progress", "stage": "speech_qc", "lang": item.lang,
                    "msg": t!("speech-qc-listen-language", lang = item.lang.clone()) }));
                batch_guard()?;
            }
            let needed = measures_sound(want, enabled) || voice.is_some();
            let selected = needed.then(|| &queued[&(b.id.as_str(), take.n)]);
            let prepared = selected.map(|source| source.as_ref().map_err(Clone::clone)).transpose()
                .and_then(|source| CheckInput::prepare_for(
                    take, takes_dir(p, pid).join(&take.file), needed, source, review.is_some(), decode_for_check,
                ))
                .and_then(|mut input| {
                    if let Some(evidence) = block_references.get(b.id.as_str()) {
                        input.block_reference = evidence.as_ref().map_err(Clone::clone)?.as_ref();
                    }
                    input.retained.asr = item.asr;
                    input.index = Some((&snapshot.index, snapshot.scope));
                    if take.pending_recording.is_some() {
                        input.recording = Some(&snapshot.recording);
                    }
                    input.settings = Some(&project.settings);
                    let slot = enabled.then(|| {
                        files.push((input.retained.file.clone(), item.lang.clone(), b.id.clone()));
                        files.len() - 1
                    });
                    Ok((input, slot))
                });
            inputs.push((item, voice, prepared));
        }
        guard()?;
        let answers = if files.is_empty() {
            Vec::new()
        } else {
            let transcribe = || model.as_ref().ok_or("missing QC model")?.transcribe(&p.models_root, &files, &batch_guard)
                .map_err(|error| inputs.iter().filter_map(|(_, _, result)| result.as_ref().ok())
                    .fold(error, |message, (input, _)| input.diagnostic(message)));
            #[cfg(test)]
            let answers = match listener {
                Some(listen) => files.iter().map(|(file, _, _)| listen(file)).collect(),
                None => transcribe()?,
            };
            #[cfg(not(test))]
            let answers = transcribe()?;
            answers
        };
        for (item, voice, prepared) in inputs {
            guard()?;
            let b = item.block;
            let id = &b.id;
            let lang = &item.lang;
            let i = item.index;
            if group.is_empty() && !incomplete {
                progress(json!({ "type": "progress", "stage": "speech_qc", "msg": t!("speech-qc-block", n = (i + 1) as i64, total = made.len() as i64), "pct": (i * 100 / made.len()) as i64 }));
                guard()?;
            }
            let result = prepared.and_then(|(mut input, slot)| {
                let primary = match slot {
                    Some(index) => Some(answers.get(index).ok_or_else(|| "missing QC response".to_string())?.as_ref()
                        .map_err(|e| input.diagnostic(e.clone()))?),
                    None => None,
                };
                let measured = measures_sound(want, primary.is_some());
                let norm = {
                    let mut slot = observed.borrow_mut();
                    let fresh = CheckRevision::current(&mut slot, p, pid, true, planned_dictionary)?;
                    verify_target(fresh, b)?;
                    input.verify_audio()?;
                    let engine = fresh.project.engine_of(b);
                    if engine != project.engine_of(b) {
                        return Err(format!("{id}: block changed during check").into());
                    }
                    let voice = if input.retained.take.source == "ab" {
                        let name = &input.retained.take.voice;
                        (!name.is_empty()).then(|| name.clone())
                    } else if crate::engines::is_cloud(engine) {
                        // Inherited provider settings can change without a project edit.
                        let provider = CloudVoice::resolve(p, &fresh.project, engine)?;
                        if snapshot.batch.engines.get(engine) != Some(&provider.tag(&fresh.project, engine)) {
                            return Err(format!("{id}: block changed during check").into());
                        }
                        provider.voice
                    } else {
                        let voice = fresh.project.voice_of(b);
                        if voice != project.voice_of(b) {
                            return Err(format!("{id}: block changed during check").into());
                        }
                        voice
                    };
                    if measured && input.retained.take.spoken_text.is_none() {
                        validation.check(&snapshot.batch, &fresh.project, fresh.dictionary)?;
                    }
                    *fresh.norms.entry(voice).or_insert_with_key(|v| voice_norm(&fresh.project, v.as_deref()))
                };
                let mut legacy = None;
                let spoken = if !measured {
                    ""
                } else if let Some(words) = &input.retained.take.spoken_text {
                    words.as_str()
                } else {
                    let words = snapshot.batch.legacy_words(b, input.retained.take);
                    legacy.insert((snapshot.batch.compiled.content_key(), words)).1.as_ref()
                };
                let mut reference = None;
                let mut spec = CheckSpec::for_take(project, b, input.retained.take, spoken, lang, norm);
                let insertion = acting::target_rhythm::checked_file(project, b, input.retained.take, &input.retained.file)?;
                spec.insertions = insertion.as_slice();
                let check = input.judge(
                    spec,
                    primary,
                    |file| {
                        guard()?;
                        if simulated { Ok(false) } else { non_speech(p, file) }
                    },
                    |_| Err(format!("{id}: missing primary recognition")),
                    |file| {
                        guard()?;
                        crate::app::recognition::second_opinion(&p.repo_root, &p.models_root, file, lang)
                    },
                    |file| {
                        let (Some(emb), Some(v)) = (&mut embedder, voice.as_deref()) else { return Ok(None) };
                        guard()?;
                        let expected = similarity_references[v].as_ref().map_err(Clone::clone)?;
                        let (observed, vector) = expected.embedding(p, &mut refs, |audio| voice_embedding(emb, audio))?;
                        reference = Some(observed);
                        guard()?;
                        let e = voice_embedding(emb, file)?;
                        Ok(Some(e.iter().zip(vector).map(|(a, b)| (*a as f64) * (*b as f64)).sum()))
                    },
                )?;
                input.reference = reference;
                // A block may span portions. Keep its source snapshot, not the decoded cut, until ranking.
                input.legacy_words = legacy;
                if let Some(guard) = input.private_audio.take() {
                    guard.verify(&input.retained.file)?;
                }
                input.retained._work = None;
                Ok((input, check))
            });
            guard()?;
            match result {
                Ok((input, check)) => {
                    checks.push((input.retained.take.n, check));
                    group.push(input);
                }
                Err(CheckFailure::RecordingEdited) => return Err(t!("speech-recording-edited")),
                Err(CheckFailure::Other(e)) => {
                    if e == crate::jobs::CANCELLED {
                        return Err(e);
                    }
                    incomplete = true;
                    errors.push(format!("{id}/{}: {e}", item.take.n));
                }
            }
            if item.last {
                let expected = series.as_deref_mut().map(|states| states.get_mut(id).expect("planned series"));
                let rank = !manual.borrow().contains(id)
                    && (!recognise || b.active.is_none_or(|n| checks.iter().any(|c| c.0 == n)));
                if !incomplete {
                    let entry = snapshot.get(id).expect("planned check");
                    match publish_checks(p, pid, b, &entry.key, &group, &checks, guard, expected, rank, snapshot.render_scope) {
                        Ok(true) => failed.push(id.clone()),
                        Ok(false) => {}
                        Err(e) if e == crate::jobs::CANCELLED || e == QUEUED_MODEL_CHANGED || errors.is_empty() => return Err(e),
                        Err(e) => {
                            errors.push(e);
                            return Err(errors.join("\n"));
                        }
                    }
                    checked += checks.len();
                }
                group.clear();
                checks.clear();
                incomplete = false;
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    Ok((checked, failed))
}

#[cfg(test)]
fn save_checks(
    p: &SpeechPaths,
    pid: &str,
    b: &Block,
    current_key: &str,
    group: &[CheckInput],
    checks: &[(u32, crate::audio::qc::Check)],
    check_cancelled: impl FnOnce() -> Result<(), String>,
) -> Result<bool, String> {
    publish_checks(p, pid, b, current_key, group, checks, check_cancelled, None, true, None)
}

fn publish_checks(
    p: &SpeechPaths,
    pid: &str,
    b: &Block,
    current_key: &str,
    group: &[CheckInput],
    checks: &[(u32, crate::audio::qc::Check)],
    check_cancelled: impl FnOnce() -> Result<(), String>,
    series: Option<&mut RenderSeries>,
    allow_rank: bool,
    render_scope: Option<&Scope>,
) -> Result<bool, String> {
    let id = &b.id;
    let rank = |c: &crate::audio::qc::Check| (!c.ok(), c.wer, -c.similarity.unwrap_or(0.0));
    let mut recording_guard = None;
    for input in group {
        if let Some(digest) = &input.retained.take.pending_recording {
            let source = input.source.as_ref().ok_or_else(|| t!("speech-recording-edited"))?;
            if !input.review || input.retained.take.source != "own" {
                return Err(t!("speech-recording-edited"));
            }
            recording_guard = Some(crate::voices::RenderInput::checked_audio(&source.audio.path, digest)
                .map_err(|_| t!("speech-recording-edited"))?);
        }
    }
    // Keep the settings reservation until try_edit has saved the new ranking.
    let mut publication = None;
    let (failed, saved) = crate::speech::storage::edit_snapshot(&p.workspace, pid, |fresh| {
        let changed = || format!("{id}: block changed during check");
        let planned = group.first().and_then(|input| input.index);
        let index = planned.map(|(index, _)| index);
        let indexed = index.and_then(|index| index.by_id.get(id).map(|&at| index.blocks[at].position))
            .and_then(|pos| pos.locate(fresh, id).map(|block| (pos, block)));
        let (position, block) = indexed.or_else(|| positioned_blocks(fresh).find(|(_, block)| &block.id == id)).ok_or_else(changed)?;
        if block.text != b.text
            || group.len() != checks.len()
            || group.iter().zip(checks).any(|(input, (n, _))| input.retained.take.n != *n)
        {
            return Err(changed());
        }
        let revision = crate::app::project_revision_at(&p.workspace.join(pid))?;
        let mut batch = KeyBatch::without_sources(p, fresh)?;
        let current_index = index.filter(|index| index.matches(fresh, pid, Some(revision)));
        let slots = if let Some(index) = current_index {
            let at = *index.by_id.get(id).ok_or_else(changed)?;
            index.bind(&mut batch, at, &mut BoundLayouts::new())?.1.takes.clone()
        } else {
            if block.own_ref.as_ref().is_none_or(|r| r.file.is_empty()) && !crate::engines::is_cloud(fresh.engine_of(block)) {
                if let Some(source) = sp::continuation_source(fresh, block) {
                    batch.sources.insert(&block.id, source);
                }
            }
            take_slots(block).into()
        };
        let active = block.active.and_then(|n| indexed_take(block, &slots, n));
        let (identity, drama_silent) = batch.identity_with_active(block, active, None);
        let key = if planned.is_some_and(|(_, scope)| matches!(scope, CheckScope::Rendered)) {
            identity.render.as_str()
        } else {
            identity.selected()
        };
        if key != current_key || planned.is_some_and(|(_, scope)| {
            !scope.includes(block, active, drama_silent, || block.hidden || sp::silent_for(fresh, block))
        }) {
            return Err(changed());
        }
        for input in group {
            if input.settings.is_some_and(|settings| settings.qc != fresh.settings.qc) {
                return Err(changed());
            }
            input.verify(block, &slots)?;
            // Neither a normalization subgroup nor an SSML-only dictionary match is in the raw key.
            if let Some((dictionary, words)) = &input.legacy_words {
                let normalization_changed = input.settings.is_none_or(|before| {
                    before.normalize != fresh.settings.normalize || before.normalize_off != fresh.settings.normalize_off
                });
                if (current_index.is_none() || normalization_changed || *dictionary != batch.compiled.content_key())
                    && batch.legacy_words(block, input.retained.take) != *words
                {
                    return Err(changed());
                }
            }
        }
        if !same_check_target(block, b) {
            return Err(changed());
        }
        if planned.is_some() && batch.block_reference(pid, block)?.as_ref() != group[0].block_reference {
            return Err(changed());
        }
        // Two takes of the same block can represent different A/B library voices.
        let mut checked = BTreeMap::new();
        for input in group {
            let Some(reference) = &input.reference else { continue };
            if similarity_target(fresh, block, input.retained.take).as_deref() != Some(reference.voice.as_str()) {
                return Err(changed());
            }
            if let Some(previous) = checked.insert(&reference.voice, reference) {
                if previous != reference { return Err(changed()); }
            } else if SimilarityReference::read(p, &reference.voice)?.0 != *reference {
                return Err(changed());
            }
        }
        if group.iter().any(|input| input.review) {
            let [(n, check)] = checks else { return Err(changed()) };
            if group[0].retained.take.pending_recording.is_some() {
                if index.and_then(|i| i.revision) != Some(revision) {
                    return Err(changed());
                }
                let source = group[0].source.as_ref().ok_or_else(changed)?;
                recording_guard.as_ref().ok_or_else(changed)?.verify(&source.audio.path)?;
                if !same_selection(block, b) || !check.text_checked || group[0].source.is_none()
                    || stale(group[0].retained.take, current_key) || (block.active != Some(*n) && block.pinned.is_none())
                {
                    return Err(changed());
                }
                if sp::says_nothing(&check.heard) {
                    return Err(t!("speech-recording-no-text"));
                }
                let block = &mut fresh.chapters[position.chapter].blocks[position.row];
                let take = &mut block.takes[slots[n]];
                take.pending_recording = None;
                take.qc = Some(check.clone());
                if block.active == Some(*n) {
                    mark_block_checked(block, current_key, !check.ok());
                }
                check_cancelled()?;
                return Ok(!check.ok());
            }
            if !same_selection(block, b) || block.active != Some(*n) || !check.text_checked
                || group[0].source.is_none()
                || stale(group[0].retained.take, current_key) || sp::silent_for(fresh, block) || block.hidden
            {
                return Err(changed());
            }
            let block = &mut fresh.chapters[position.chapter].blocks[position.row];
            let take = &mut block.takes[slots[n]];
            // BlockError has no origin field: only replace the previous verdict's own message.
            let owns_error = block.error.as_ref().is_none_or(|error| {
                error.key == current_key && take.qc.as_ref().is_some_and(|old| !old.ok() && error.text == check_error(old))
            });
            take.qc = marked(Some(check.clone()), &take.flawed);
            let failed = !take.qc.as_ref().ok_or_else(changed)?.ok();
            if owns_error {
                mark_block_checked(block, current_key, failed);
            }
            check_cancelled()?;
            return Ok(failed);
        }
        // ASR verification may itself read settings under the non-reentrant writer lock.
        check_cancelled()?;
        if let Some((scope, selection)) = render_scope.and_then(|s| s.selection.as_ref().map(|selection| (s, selection))) {
            let active = selection.execution_blocks(fresh, scope)?;
            let required = selection.required_choices(fresh, &active)?;
            publication = RenderChoice::lock_verified(p, &required)?;
        }
        let select = allow_rank && auto_select(block) && same_selection(block, b);
        let block = &mut fresh.chapters[position.chapter].blocks[position.row];
        for (n, c) in checks {
            let t = &mut block.takes[slots[n]];
            t.qc = marked(Some(c.clone()), &t.flawed);
        }
        let best = checks.iter().min_by(|a, b| rank(&a.1).partial_cmp(&rank(&b.1)).unwrap_or(std::cmp::Ordering::Equal)).ok_or_else(changed)?;
        if select {
            block.active = Some(best.0);
        }
        crate::jobs::check_cancelled()?;
        if let Some(expected) = series {
            if !select {
                return Ok(false);
            }
            expected.block = block.clone();
        }
        Ok(!best.1.ok())
    })?;
    if let Some(recording) = group.first().and_then(|input| input.recording) {
        recording.set(saved).expect("one verdict per pending recording");
    }
    Ok(failed)
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    use crate::engines::{models::DRAMA_TTS, qwen_tts};
    use crate::speech::take_fix::Edit;
    use crate::text::pron_dict::Entry;

    fn paths(root: &Path) -> SpeechPaths {
        SpeechPaths {
            repo_root: root.into(), workspace: root.join("workspace"),
            voices_dir: root.join("voices"), models_root: root.join("models"),
        }
    }

    fn attempt(prepared: &str, lang: &str, engine: &str, limit: usize) -> (Vec<String>, String) {
        let mut sent = Vec::new();
        let mut words = RequestWords::default();
        for piece in stx::pieces(prepared) {
            let Piece::Say(text) = piece else { continue };
            if crate::engines::is_cloud(engine) {
                let say = cloud_say(&text, lang, engine);
                if !say.is_empty() {
                    words.push(&say);
                    sent.push(say);
                }
            } else {
                for (phrase, _) in local_phrases(&text, lang, engine, limit).0 {
                    words.push(&phrase);
                    sent.push(phrase);
                }
            }
        }
        (sent, words.finish(prepared, lang, engine))
    }

    #[test]
    fn requests_and_retry_keep_only_words_from_one_attempt() {
        for (engine, lang, text, expected) in [
            (DRAMA_TTS, "zh", "（小声）你好 [pause 100ms] 世界", "你好 世界"),
            (DRAMA_TTS, "en", "[laughs] <whisper>Hello</whisper> (whispering) there.", "Hello there."),
            (DRAMA_TTS, "ru", "(ти<|emotion:awe|>хо)", "(тихо)"),
            (DRAMA_TTS, "ru", "(тихо) [pause 2s] [laughs]", ""),
            ("higgs", "en", "<|emotion:awe|>Hello (with a smirk).", "Hello (with a smirk)."),
            ("openrouter", "en", "[speaking softly] <|emotion:awe|>Hello [pause 1s] there.", "Hello there."),
            (qwen_tts::ENGINE, "en", "c+at [rate:1.2] the cat", "cat the cat"),
            (qwen_tts::ENGINE_STRESS, "en", "c+at [rate:1.2] the cat", "cat the cat"),
        ] {
            let (sent, words) = attempt(text, lang, engine, 200);
            assert_eq!(words, expected, "{engine}: {sent:?}");
            assert_eq!(words, projected_words(text, lang, engine));
            if engine == qwen_tts::ENGINE_STRESS {
                assert_eq!(sent, ["ca\u{301}t", "the cat"]);
            }
            if engine == "openrouter" {
                assert_eq!(sent, ["Hello", "there."]);
            }
        }
        let text = "Dr. Green goes home. Good night.";
        let (sent, first) = attempt(text, "en", DRAMA_TTS, 10);
        assert!(sent.len() >= 3);
        assert_eq!(sent.join(" "), text);
        let (_, retry) = attempt(text, "en", DRAMA_TTS, 10);
        assert_eq!(first, retry);
        assert_eq!(retry, text);
    }

    #[test]
    fn saved_words_drive_the_verdict_and_continuation_even_after_edits() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let text = "Кот (тихо) [pause 200ms] (2020). [rate:1.2] Доброй ночи.";
        let mut project = sp::from_lines("Book", text, "N");
        project.settings.engine = DRAMA_TTS.into();
        project.settings.lang = "ru".into();
        project.settings.auto_stress = false;
        project.settings.qc.heuristics.clear();
        project.dictionary.push(Entry { id: "cat".into(), find: "Кот".into(), say: "Котик".into(), ..Default::default() });
        let prepared = prepared_text_of(&p, &project, &project.chapters[0].blocks[0], text, false).unwrap();
        let (sent, words) = attempt(&prepared.text, "ru", DRAMA_TTS, 100);
        assert_eq!(words, "Котик (две тысячи двадцать). Доброй ночи.");
        assert_eq!(sent.join(" "), words);
        let take = Take {
            n: 1, engine: DRAMA_TTS.into(), voice: "Anna".into(), text: text.into(), direction: "whisper".into(),
            key: "old".into(), spoken_text: Some(words.clone()), spoken_lang: Some("ru".into()),
            duration: 2.0, qc: Some(Default::default()), ..Default::default()
        };
        let take: Take = serde_json::from_slice(&serde_json::to_vec(&take).unwrap()).unwrap();
        assert_eq!(take.text, text);
        project.settings.lang = "en".into();
        project.settings.engine = "higgs".into();
        project.settings.voice = Some("Vera".into());
        project.dictionary[0].say = "Тигр".into();
        let b = &mut project.chapters[0].blocks[0];
        b.text = "Other words.".into();
        b.takes.push(take);
        let b = &project.chapters[0].blocks[0];
        let take = &b.takes[0];
        assert_eq!(judged_takes(b, &[1], "new").count(), 0);
        assert!(take.qc.is_some());
        let said = take_transcript(&p, &project, b, take, &project.dictionary).unwrap();
        assert_eq!(said, words);
        let lang = recorded_language(&project, b, take);
        assert_eq!(lang, "ru");
        let spec = CheckSpec::for_take(&project, b, take, &said, &lang, Default::default());
        assert_eq!(spec.spoken, words);
        assert_eq!(spec.expected, words);
        let path = root.path().join("take.wav");
        crate::audio::wavio::write_mono_f32(&path, &vec![0.3; 2 * SR as usize], SR).unwrap();
        let input = CheckInput::prepare(take, path, true, |file| crate::audio::wavio::read_mono_f32(file).map(|v| v.0)).unwrap();
        let heard = crate::app::recognition::Heard { text: words.clone(), words: Vec::new() };
        let check = input.judge(spec, Some(&heard), |_| Ok(false), |_| unreachable!(), |_| unreachable!(), |_| Ok(None)).unwrap();
        assert_eq!(check.wer, 0.0);
        assert_eq!(check.syllables, Some(crate::audio::flags::syllables(&words)));
        assert_eq!(checked_pauses(take, &take.text).inserted_s, 0.2);
    }

    #[test]
    fn absent_and_empty_transcripts_are_distinct_and_fragments_are_not_whole_takes() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let project = SpeechProject::default();
        let b = Block { voice: Some("Other".into()), text: "Edited.".into(), ..Default::default() };
        let entries = [Entry { id: "rule".into(), find: "Кот".into(), voice: "Anna".into(), say: "Котик".into(), ..Default::default() }];
        let mut old: Take = serde_json::from_value(json!({"engine": "drama3", "voice": "Anna", "text": "(тихо) Кот"})).unwrap();
        assert!(serde_json::to_value(&old).unwrap().get("spoken_text").is_none());
        assert_eq!(take_transcript(&p, &project, &b, &old, &entries).unwrap(), "Котик");
        old.spoken_text = Some(String::new());
        let mut saved: Take = serde_json::from_value(serde_json::to_value(&old).unwrap()).unwrap();
        assert_eq!(take_transcript(&p, &project, &b, &saved, &entries).unwrap(), "");
        let voiced = Take { spoken_text: Some("New".into()), spoken_lang: Some("en".into()), ..Default::default() };
        fresh_synthesis(&mut saved, &voiced, false);
        assert!(saved.spoken_text.is_none());
        fresh_synthesis(&mut saved, &voiced, true);
        assert_eq!(saved.spoken_text, voiced.spoken_text);
        assert_eq!(saved.spoken_lang, voiced.spoken_lang);
    }

    #[test]
    fn repair_keeps_source_slots_and_only_revoices_matching_projections() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = SpeechProject::default();
        project.dictionary.push(Entry { id: "name".into(), find: "Alice".into(), say: "Maria".into(), ..Default::default() });
        let b = Block { text: "A new script.".into(), ..Default::default() };
        let mut old = Take {
            text: "Hello.(with anger. Very upset) Alice. Good night. (whispering)".into(),
            spoken_lang: Some("en".into()), engine: DRAMA_TTS.into(), duration: 1.8, ..Default::default()
        };
        let prepared = crate::text::prep::prepare(&old.text, &prep_opts(&p, &project, "en", DRAMA_TTS, None, &project.dictionary, false).rules());
        old.spoken_text = Some(attempt(&prepared.prepared.text, "en", DRAMA_TTS, 100).1);
        let mut qc = crate::audio::qc::Check {
            text_checked: true, passed: false,
            timed: vec![("hello".into(), 0.0, 0.3), ("maria".into(), 0.3, 0.7), ("good".into(), 0.8, 1.2), ("day".into(), 1.2, 1.6)],
            ..Default::default()
        };
        let (plan, projected) = repair_plan(&p, &project, &b, &old, &qc).unwrap();
        assert_eq!(projected, ["Hello. Maria.", "Good night.", ""]);
        assert_eq!(plan.sentences[1], "Good night.");
        assert!(matches!(plan.edits.as_slice(), [Edit::Revoice { sentence: 1, .. }]));
        project.dictionary[0].say = "Mary".into();
        assert!(repair_plan(&p, &project, &b, &old, &qc).unwrap().0.whole);
        qc.passed = true;
        old.duration = 5.0;
        let (plan, _) = repair_plan(&p, &project, &b, &old, &qc).unwrap();
        assert!(!plan.whole);
        assert!(matches!(plan.edits.as_slice(), [Edit::Cut { .. }]));
    }
}

#[cfg(test)]
mod checks {
    use super::*;
    use crate::app::recognition::Heard;
    use crate::audio::wavio::{read_mono_f32, write_mono_f32};
    use crate::voices::ref_pick::Word;

    #[test]
    fn similarity_is_planned_only_for_the_synthesised_library_voice() {
        let mut project = SpeechProject::default();
        project.settings.voice = Some("Narrator".into());
        project.settings.qc.similarity = true;
        let block = Block::default();
        let takes = ["own", "synth"].map(|source| Take { source: source.into(), ..Default::default() });
        let plan = takes.each_ref().map(|take| TakePlan {
            index: 0, block: &block, take, lang: "ru".into(), asr: CheckAsr::Enabled, last: true,
        });
        assert!(!plan[..1].iter().any(|item| similarity_voice(&project, item).is_some()));
        assert_eq!(plan.iter().filter_map(|item| similarity_voice(&project, item)).collect::<Vec<_>>(), ["Narrator"]);
    }

    fn read(path: &Path) -> Result<Vec<f32>, String> {
        let (x, rate) = read_mono_f32(path)?;
        assert_eq!(rate, SR);
        Ok(x)
    }

    fn spec<'a>(spoken: &'a str, want: &'a [String]) -> CheckSpec<'a> {
        CheckSpec { spoken, expected: spoken, lang: "en", strictness: "strict", pace: 1.0, want,
            norm: Default::default(), insertions: &[], final_lufs: None }
    }

    #[test]
    fn recorded_gigaam_languages_are_planned_before_download_or_audio_access() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("ws"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
        };
        std::fs::create_dir(&p.models_root).unwrap();
        let selection = p.models_root.join("active.json");
        std::fs::write(&selection, r#"{"asr_backend":"cpu","asr_engine":"gigaam","asr":"v4"}"#).unwrap();
        std::fs::create_dir_all(&p.workspace).unwrap();
        let mut project = sp::from_text("Test", "Hello.", "Narrator");
        project.settings.lang = "en".into();
        project.settings.qc.asr_check = true;
        project.settings.qc.heuristics.clear();
        let first = project.chapters[0].blocks[0].clone();
        project.chapters[0].blocks.push(first);
        let mut made = BTreeMap::new();
        for (block, lang) in project.chapters[0].blocks.iter_mut().zip(["ru", "de"]) {
            block.id = lang.into();
            made.insert(block.id.clone(), vec![1]);
        }
        let keys = selected_keys(&p, &project, &made.keys().map(String::as_str).collect()).unwrap();
        for b in &mut project.chapters[0].blocks {
            b.takes.push(Take { n: 1, text: b.text.clone(), spoken_lang: Some(b.id.clone()), key: keys[&b.id].clone(),
                spoken_text: Some("saved".into()), file: "missing.wav".into(), duration: 2.0, ..Default::default() });
        }
        let snapshot = || CheckSnapshot::new(&p, &project, None, CheckScope::Takes, "test", &KEY_CACHE, None).unwrap();
        let (plan, _) = check_plan(&snapshot(), &made, false).unwrap();
        assert_eq!(plan.iter().map(|t| (t.lang.as_str(), t.asr)).collect::<Vec<_>>(),
            [("de", CheckAsr::Listen), ("ru", CheckAsr::Enabled)]);
        assert!(check_plan(&snapshot(), &made, true).is_err());
        project.settings.qc.takes = 2;
        assert!(check_plan(&CheckSnapshot::new(&p, &project, None, CheckScope::Takes, "test", &KEY_CACHE, None).unwrap(), &made, false).is_err());
        project.settings.qc.takes = 1;
        project.settings.qc.asr_check = false;
        project.chapters[0].blocks[1].takes[0].source = "own".into();
        assert!(check_plan(&CheckSnapshot::new(&p, &project, None, CheckScope::Takes, "test", &KEY_CACHE, None).unwrap(), &made, false).is_err());
        project.chapters[0].blocks[1].takes[0].source = "synth".into();
        assert!(check_plan(&CheckSnapshot::new(&p, &project, None, CheckScope::Takes, "test", &KEY_CACHE, None).unwrap(), &made, false).unwrap().1.is_none());

        project.settings.qc.asr_check = true;
        made.remove("ru");
        crate::speech::save(&p.workspace, "test", &project).unwrap();
        let events = std::cell::RefCell::new(Vec::new());
        let run = |required| check_takes(&p, "test", &made, required, &|ev| events.borrow_mut().push(ev));
        assert!(run(true).unwrap_err().contains("de"));
        assert!(events.borrow().is_empty());
        let changed = check_takes(&p, "test", &made, false, &|ev| {
            if ev["lang"] == "de" {
                std::fs::write(&selection, r#"{"asr_backend":"cpu","asr_engine":"parakeet"}"#).unwrap();
            }
        });
        assert!(changed.unwrap_err().contains("ASR changed"));
        std::fs::write(&selection, r#"{"asr_backend":"cpu","asr_engine":"gigaam","asr":"v4"}"#).unwrap();
        let replaced = check_takes(&p, "test", &made, false, &|ev| {
            if ev["lang"] == "de" {
                crate::speech::edit(&p.workspace, "test", |project| {
                    let b = project.block_mut("de").unwrap();
                    b.active = Some(1);
                    b.takes[0].qc = Some(crate::audio::qc::Check { heard: "other".into(), ..Default::default() });
                }).unwrap();
            }
        });
        assert!(replaced.unwrap_err().contains("changed during check"));
        let stored = crate::speech::load(&p.workspace, "test").unwrap();
        let edited = &stored.chapters[0].blocks[1];
        assert_eq!(edited.active, Some(1));
        assert_eq!(edited.takes[0].qc.as_ref().unwrap().heard, "other");
        assert!(run(false).unwrap().is_empty());
        assert!(events.borrow().iter().any(|ev| ev["lang"] == "de" && ev["msg"] == t!("speech-qc-listen-language", lang = "de")));
        let saved = crate::speech::load(&p.workspace, "test").unwrap();
        let take = &saved.chapters[0].blocks[1].takes[0];
        let checked = take.qc.as_ref().unwrap();
        assert!(!checked.text_checked);
        assert_eq!(checked.notes, ["listen"]);
        assert_eq!(take.spoken_text.as_deref(), Some("saved"));
        assert_eq!(std::fs::read_dir(&p.models_root).unwrap().count(), 1);
    }

    #[test]
    fn skipped_suspects_keep_acoustics_and_similarity_without_either_recogniser() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.wav");
        write_mono_f32(&path, &vec![1.0; SR as usize], SR).unwrap();
        let take = Take { duration: 1.0, text: "hello".into(), ..Default::default() };
        for mode in [CheckAsr::Listen, CheckAsr::Disabled] {
            let mut input = CheckInput::prepare(&take, path.clone(), true, read).unwrap();
            input.retained.asr = mode;
            let checked = input.judge(spec("hello", &["edge".into(), "clipping".into()]), None,
                |_| unreachable!(), |_| panic!("primary"), |_| panic!("second opinion"), |_| Ok(Some(0.9))).unwrap();
            assert_eq!(checked.notes.iter().any(|n| n == "listen"), mode == CheckAsr::Listen);
            assert!(checked.issues.contains(&"clipping".into()));
            assert!(!checked.text_checked && checked.heard.is_empty() && checked.timed.is_empty());
            assert_eq!(checked.similarity, Some(0.9));
        }
    }

    #[test]
    fn a_large_block_spans_portions_without_truncating_a_take() {
        let block = Block::default();
        let takes: Vec<_> = (0..40).map(|n| Take {
            n, duration: 300.0, cut: match n { 0 => None, 1 | 2 => Some([0.0, 80.0]), _ => Some([12.0, 13.0]) },
            ..Default::default()
        }).collect();
        let plan: Vec<_> = takes.iter().map(|take| TakePlan {
            index: 0, block: &block, take, lang: "ru".into(), asr: CheckAsr::Enabled, last: take.n == 39,
        }).collect();
        let mut remaining = plan.as_slice();
        let mut sizes = Vec::new();
        while !remaining.is_empty() {
            let size = portion_len(remaining);
            sizes.push(size);
            remaining = &remaining[size..];
        }
        assert_eq!(sizes, [1, 1, 16, 16, 6]);
    }

    #[test]
    fn every_consumer_hears_the_same_samples_and_returns_source_times() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.wav");
        let n = SR as usize;
        let mut source = vec![1.0; 3 * n];
        source[n..2 * n].fill(0.3);
        write_mono_f32(&path, &source, SR).unwrap();
        let whole = Take { file: "source.wav".into(), duration: 3.0, text: "hello".into(), ..Default::default() };
        let cuts = [Some([1.0, 2.0]), Some([0.0, 2.0]), Some([1.0, 3.0]), None];
        let takes = cuts.map(|cut| Take { cut, ..whole.clone() });
        let inputs: Vec<_> = takes.iter().map(|t| CheckInput::prepare(t, path.clone(), true, read).unwrap()).collect();
        let paths: std::collections::HashSet<_> = inputs.iter().map(|input| input.retained.file.clone()).collect();
        assert_eq!(paths.len(), 4);
        assert_ne!(inputs[3].retained.file, path);
        let original = std::fs::read(&path).unwrap();
        assert_eq!(std::fs::read(&inputs[3].retained.file).unwrap(), original);
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        write_mono_f32(&path, &vec![0.0; source.len()], SR).unwrap();
        for input in &inputs {
            let [a, z] = input.retained.take.cut.unwrap_or([0.0, 3.0]);
            let expected = &source[a as usize * n..z as usize * n];
            let noisy = expected.contains(&1.0);
            let listen = |file: &Path| {
                let x = read(file).unwrap();
                assert_eq!(x, expected);
                let word = if x.contains(&1.0) { "noise" } else { "hello" };
                Heard { text: word.into(), words: vec![Word { word: word.into(), start: 0.0, end: x.len() as f64 / SR as f64 }] }
            };
            for asr in [true, false] {
                let primary = asr.then(|| listen(&input.retained.file));
                let want = ["clipping".into(), "edge".into()];
                let calls = std::cell::Cell::new(0);
                let check = input.judge(
                    spec("hello", &want), primary.as_ref(),
                    |file| {
                        assert!(asr);
                        calls.set(calls.get() + 1);
                        assert_eq!(read(file)?, expected);
                        Ok(noisy)
                    },
                    |file| {
                        assert!(!asr);
                        calls.set(calls.get() + 1);
                        Ok(listen(file))
                    },
                    |file| {
                        calls.set(calls.get() + 1);
                        Ok(Some(listen(file)))
                    },
                    |file| {
                        calls.set(calls.get() + 1);
                        assert_eq!(read(file)?, expected);
                        Ok(Some(1.0))
                    },
                ).unwrap();
                assert_eq!(calls.get(), 3);
                assert_eq!(check.heard, if noisy { "noise" } else { "hello" });
                assert_eq!(check.timed, [(check.heard.clone(), a, z)]);
                assert_eq!(check.issues.contains(&"clipping".into()), noisy);
                assert_eq!(check.issues.contains(&"noise".into()), noisy && asr);
                assert_eq!(check.passed, !asr || !noisy);
                assert_eq!(check.similarity, Some(1.0));
            }
        }
        std::fs::write(&path, original).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        for input in &inputs {
            input.verify_audio().unwrap();
        }
        drop(inputs);
        for file in &paths {
            assert!(!file.exists());
        }
        assert_eq!(read(&path).unwrap(), source);
    }

    #[test]
    fn captured_decode_failures_name_the_original_take() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("broken.wav");
        std::fs::write(&path, b"broken").unwrap();
        let decode = |file: &Path| Err(format!("{}: corrupt audio", file.display()));
        let expected = format!("{}: corrupt audio", path.display());
        let take = Take { duration: 1.0, ..Default::default() };
        let cut = Take { cut: Some([0.1, 0.9]), ..take.clone() };
        assert_eq!(CheckInput::prepare(&cut, path.clone(), true, decode).err().unwrap(), expected);
        let input = CheckInput::prepare(&take, path.clone(), true, decode).unwrap();
        assert_ne!(input.retained.file, path);
        let heard = Heard { text: "hello".into(), words: Vec::new() };
        assert_eq!(input.judge(
            spec("hello", &[]), Some(&heard),
            |_| unreachable!(), |_| unreachable!(), |_| unreachable!(), |_| unreachable!(),
        ).unwrap_err(), expected);
    }

    #[test]
    fn similarity_uses_the_verified_reference_even_when_metadata_is_unchanged() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("ws"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
        };
        fs::create_dir_all(&p.voices_dir).unwrap();
        let path = p.voices_dir.join("Anna.wav");
        fs::write(&path, b"aaaa").unwrap();
        fs::write(p.voices_dir.join("Anna.txt"), "Reference.").unwrap();
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        let replace = |bytes: &[u8]| {
            fs::write(&path, bytes).unwrap();
            fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        };
        let mut book = sp::from_text("Book", "Hello.", "N");
        book.settings.voice = Some("Anna".into());
        book.settings.qc.similarity = true;
        let key = block_key(&p, &book, &book.chapters[0].blocks[0]).unwrap();
        let block = &mut book.chapters[0].blocks[0];
        block.active = Some(1);
        block.takes.push(Take { n: 1, duration: 1.0, key: key.clone(), file: "one.wav".into(), ..Default::default() });
        let file = takes_dir(&p, "test").join("one.wav");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        write_mono_f32(&file, &[0.1; 100], SR).unwrap();
        crate::speech::save(&p.workspace, "test", &book).unwrap();
        let block = &book.chapters[0].blocks[0];
        let mut input = CheckInput::prepare(&block.takes[0], file, true, read).unwrap();
        let mut refs = BTreeMap::new();
        let (planned, source, bytes) = SimilarityReference::read(&p, "Anna").unwrap();
        assert_eq!(source, path);
        replace(b"bbbb");
        assert_eq!(bytes, b"aaaa");
        assert!(planned.embedding(&p, &mut refs, |_| panic!("replacement embedded")).is_err());
        replace(b"aaaa");
        let (first, vector) = planned.embedding(&p, &mut refs, |copy| {
            replace(b"bbbb");
            assert_eq!(fs::read(copy).unwrap(), b"aaaa");
            replace(b"aaaa");
            Ok(vec![1.0])
        }).unwrap();
        assert_eq!(vector, &[1.0]);
        input.reference = Some(first);
        let (_, hit) = planned.embedding(&p, &mut refs, |_| panic!("unchanged")).unwrap();
        assert_eq!(hit, &[1.0]);
        replace(b"bbbb");
        let updated = block_key(&p, &book, block).unwrap();
        assert_ne!(updated, key);
        let checks = [(1, crate::audio::qc::Check { similarity: Some(1.0), ..Default::default() })];
        let publish = |input: &CheckInput, current: &str| save_checks(&p, "test", block, current, std::slice::from_ref(input), &checks, || Ok(()));
        assert_eq!(publish(&input, &key).unwrap_err(), format!("{}: block changed during check", block.id));
        assert_eq!(publish(&input, &updated).unwrap_err(), format!("{}: block changed during check", block.id));
        assert!(crate::speech::load(&p.workspace, "test").unwrap().chapters[0].blocks[0].takes[0].qc.is_none());
        assert!(planned.embedding(&p, &mut refs, |_| panic!("stale embedding")).is_err());
        let next = SimilarityReference::read(&p, "Anna").unwrap().0;
        let (second, vector) = next.embedding(&p, &mut refs, |copy| {
            assert_eq!(fs::read(copy).unwrap(), b"bbbb");
            Ok(vec![0.5])
        }).unwrap();
        assert_eq!(vector, &[0.5]);
        input.reference = Some(second);
        publish(&input, &updated).unwrap();
    }

    #[test]
    fn ab_similarity_publication_binds_each_side_to_its_own_recording() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let (p, _) = cloud_order_tests::fixture(root.path());
        fs::create_dir_all(&p.voices_dir).unwrap();
        let mut book = sp::from_text("Book", "Hello.", "N");
        book.settings.voice = Some("Narrator".into());
        book.settings.one_voice = true;
        book.settings.qc.similarity = true;
        let b = &mut book.chapters[0].blocks[0];
        for (n, voice) in [(1, "First"), (2, "Second")] {
            fs::write(p.voices_dir.join(format!("{voice}.wav")), voice).unwrap();
            b.takes.push(Take {
                n, source: "ab".into(), engine: "higgs".into(), voice: voice.into(),
                file: format!("{n}.wav"), duration: 1.0, text: b.text.clone(), ..Default::default()
            });
        }
        crate::speech::save(&p.workspace, "pair", &book).unwrap();
        let book = crate::speech::load(&p.workspace, "pair").unwrap();
        let b = &book.chapters[0].blocks[0];
        let key = block_key(&p, &book, b).unwrap();
        let mut inputs = b.takes.iter().map(|take| {
            let voice = similarity_target(&book, b, take).unwrap();
            assert_eq!(voice, take.voice);
            let mut input = CheckInput::prepare(take, takes_dir(&p, "pair").join(&take.file), false, read).unwrap();
            input.reference = Some(SimilarityReference::read(&p, &voice).unwrap().0);
            input
        }).collect::<Vec<_>>();
        let checks = [1, 2].map(|n| (n, crate::audio::qc::Check { similarity: Some(0.9), ..Default::default() }));
        let publish = |group: &[CheckInput]| save_checks(&p, "pair", b, &key, group, &checks, || Ok(()));
        let (a, rest) = inputs.split_at_mut(1);
        std::mem::swap(&mut a[0].reference, &mut rest[0].reference);
        assert!(publish(&inputs).is_err());
        let (a, rest) = inputs.split_at_mut(1);
        std::mem::swap(&mut a[0].reference, &mut rest[0].reference);
        fs::write(p.voices_dir.join("Second.wav"), "broken").unwrap();
        assert!(publish(&inputs).is_err());
        fs::write(p.voices_dir.join("Second.wav"), "Second").unwrap();
        publish(&inputs).unwrap();
        let saved = crate::speech::load(&p.workspace, "pair").unwrap();
        assert!(saved.chapters[0].blocks[0].takes.iter().all(|t| t.qc.as_ref().unwrap().similarity == Some(0.9)));
    }

    #[test]
    fn manual_publication_rejects_changed_choice_settings_or_audio_and_can_restart() {
        use crate::audio::qc::Check;
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("ws"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
        };
        let mut project = sp::from_text("Book", "Hello.", "N");
        let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        let b = &mut project.chapters[0].blocks[0];
        b.active = Some(1);
        for n in [1, 2] {
            b.takes.push(Take {
                n, key: key.clone(), text: b.text.clone(), duration: 1.0, file: format!("{n}.wav"),
                qc: Some(Check { heard: "before".into(), ..Default::default() }), ..Default::default()
            });
        }
        let file = takes_dir(&p, "test").join("1.wav");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let write = || write_mono_f32(&file, &vec![0.3; SR as usize], SR).unwrap();
        write();
        let b = &project.chapters[0].blocks[0];
        let result = [(1, Check { text_checked: true, passed: true, heard: "hello".into(), ..Default::default() })];
        let publish = |source: &CheckSource, cancel: bool| {
            let mut input = CheckInput::prepare_for(&b.takes[0], file.clone(), true, Some(source), true, read)
                .map_err(CheckFailure::message)?;
            input.settings = Some(&project.settings);
            publish_checks(&p, "test", b, &key, &[input], &result,
                || if cancel { Err(crate::jobs::CANCELLED.into()) } else { Ok(()) }, None, false, None)
        };
        let source = CheckSource::capture(take_audio(&file).unwrap()).unwrap();
        for change in ["active", "pin", "review", "strictness", "cut", "deleted", "cancel", "missing", "replaced"] {
            let mut fresh = project.clone();
            let block = &mut fresh.chapters[0].blocks[0];
            match change {
                "active" => block.active = Some(2),
                "pin" => block.pinned = Some(1),
                "review" => block.review = "fix".into(),
                "strictness" => fresh.settings.qc.strictness = "strict".into(),
                "cut" => block.takes[0].cut = Some([0.1, 0.8]),
                "deleted" => fresh.chapters[0].blocks.clear(),
                "cancel" => {}
                "missing" => std::fs::remove_file(&file).unwrap(),
                "replaced" => write_mono_f32(&file, &[0.2; 100], SR).unwrap(),
                _ => unreachable!(),
            }
            crate::speech::save(&p.workspace, "test", &fresh).unwrap();
            let before = crate::speech::load(&p.workspace, "test").unwrap();
            let error = publish(&source, change == "cancel").unwrap_err();
            if change == "cancel" {
                assert_eq!(error, crate::jobs::CANCELLED);
            }
            assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), before, "{change}");
        }
        write();
        assert!(!publish(&CheckSource::capture(take_audio(&file).unwrap()).unwrap(), false).unwrap());
        let mut expected = project.clone();
        expected.chapters[0].blocks[0].takes[0].qc = Some(result[0].1.clone());
        assert_eq!(crate::speech::load(&p.workspace, "test").unwrap(), expected);
    }

    #[test]
    fn only_a_current_uncancelled_check_publishes_one_revision() {
        use crate::audio::qc::Check;
        use std::fs;

        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("ws"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
        };
        for (pid, review, pinned, selected) in [("ordinary", "", None, 2), ("approved", "approved", None, 1), ("pinned", "", Some(1), 1)] {
            let mut project = sp::from_text("Test", "Hello.", "Narrator");
            let key = key_for_text(&p, &project, &project.chapters[0].blocks[0], "Hello.");
            let block = &mut project.chapters[0].blocks[0];
            block.review = review.into();
            block.active = Some(1);
            block.pinned = pinned;
            let old = Check { heard: "old".into(), ..Default::default() };
            for n in [1, 2] {
                block.takes.push(Take {
                    n, file: format!("take-{n}.wav"), key: key.clone(), text: block.text.clone(), duration: 1.0,
                    qc: Some(old.clone()), ..Default::default()
                });
            }
            let dir = p.workspace.join(pid);
            let file = takes_dir(&p, pid).join("take-2.wav");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            write_mono_f32(&file, &vec![0.3; SR as usize], SR).unwrap();
            crate::speech::save(&p.workspace, pid, &project).unwrap();
            let original = crate::speech::load(&p.workspace, pid).unwrap();
            let first = &original.chapters[0].blocks[0];
            let stale = CheckInput::prepare(&first.takes[1], file.clone(), true, read).unwrap();
            let cut = Some([0.1, 0.9]);
            crate::speech::edit(&p.workspace, pid, |fresh| fresh.chapters[0].blocks[0].takes[1].cut = cut).unwrap();

            let snapshot = || (fs::read(dir.join("project.json")).unwrap(), fs::read(dir.join(".project.rev")).unwrap());
            let before = snapshot();
            let revision = crate::app::project_revision_at(&dir).unwrap();
            let checks = [(2, Check { passed: true, heard: "hello".into(), ..Default::default() })];
            let unchanged = || {
                assert_eq!(snapshot(), before);
                assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
                let stored = crate::speech::load(&p.workspace, pid).unwrap();
                let block = &stored.chapters[0].blocks[0];
                assert_eq!(block.active, Some(1));
                assert_eq!(block.takes[1].cut, cut);
                assert_eq!(block.takes[1].qc.as_ref(), Some(&old));
            };
            let error = save_checks(&p, pid, first, &key, &[stale], &checks, || Ok(())).unwrap_err();
            assert!(error.contains("take 2 changed"), "{error}");
            unchanged();

            let current = crate::speech::load(&p.workspace, pid).unwrap();
            let b = &current.chapters[0].blocks[0];
            let inputs = [CheckInput::prepare(&b.takes[1], file.clone(), true, read).unwrap()];
            let cancel = || Err(crate::jobs::CANCELLED.to_string());
            assert_eq!(save_checks(&p, pid, b, &key, &inputs, &checks, cancel), Err(crate::jobs::CANCELLED.into()));
            unchanged();
            write_mono_f32(&file, &vec![0.4; SR as usize + 1], SR).unwrap();
            let error = save_checks(&p, pid, b, &key, &inputs, &checks, || Ok(())).unwrap_err();
            assert!(error.contains("audio changed"), "{error}");
            unchanged();

            let inputs = [CheckInput::prepare(&b.takes[1], file, true, read).unwrap()];
            assert!(!save_checks(&p, pid, b, &key, &inputs, &checks, crate::jobs::check_cancelled).unwrap());
            assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision + 1);
            assert_eq!(snapshot().1, (revision + 1).to_string().as_bytes());
            let saved = crate::speech::load(&p.workspace, pid).unwrap();
            let block = &saved.chapters[0].blocks[0];
            assert_eq!(block.takes[1].qc.as_ref(), Some(&checks[0].1));
            assert_eq!((block.active, block.review.as_str(), block.pinned), (Some(selected), review, pinned));
        }
    }

    #[test]
    fn rejected_or_cancelled_checks_leave_no_cut_or_stale_result() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.wav");
        write_mono_f32(&path, &vec![0.5; SR as usize], SR).unwrap();
        let take = Take { duration: 1.0, cut: Some([0.2, 0.8]), ..Default::default() };
        for cut in [[-0.1, 0.5], [0.1, 1.1], [0.5, 0.5], [0.7, 0.3], [0.0, 0.000001], [f64::NAN, 0.5], [0.0, f64::INFINITY]] {
            let bad = Take { cut: Some(cut), ..take.clone() };
            assert!(CheckInput::prepare(&bad, path.clone(), true, read).is_err());
        }
        let short = Take { duration: 1.5, cut: Some([0.1, 1.2]), ..take.clone() };
        assert!(CheckInput::prepare(&short, path.clone(), true, read).is_err());
        let unused = CheckInput::prepare(&take, path.clone(), false, |_| panic!("no check reads this")).unwrap();
        assert_eq!(unused.retained.file, path);
        let mut temp = PathBuf::new();
        let mut run = || -> Result<(), String> {
            let input = CheckInput::prepare(&take, path.clone(), true, read)?;
            temp = input.retained.file.clone();
            let mut block = Block { takes: vec![take.clone()], ..Default::default() };
            let slots = take_slots(&block);
            input.verify(&block, &slots)?;
            block.takes[0].cut = None;
            assert!(input.verify(&block, &slots).is_err());
            block.takes[0] = Take { key: "other".into(), ..take.clone() };
            assert!(input.verify(&block, &slots).is_err());
            block.takes[0] = take.clone();
            write_mono_f32(&path, &[0.1; 200], SR)?;
            assert!(input.verify(&block, &slots).is_err());
            input.judge(
                spec("hello", &["edge".into()]), None,
                |_| unreachable!(), |_| Err("cancelled".into()), |_| unreachable!(), |_| unreachable!(),
            )?;
            Ok(())
        };
        assert_eq!(run(), Err("cancelled".into()));
        assert!(!temp.exists() && !temp.parent().unwrap().exists());
    }

    #[test]
    fn rounding_stays_inside_the_cut_and_only_real_sound_makes_a_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tail.wav");
        let cut = [1.0004, 3.9996];
        let take = Take { duration: 4.0, cut: Some(cut), text: "hello".into(), ..Default::default() };
        let mut heard = Heard { text: "hello".into(), words: vec![Word { word: "hello".into(), start: 0.0, end: 3.0 }] };
        let mut check = crate::audio::qc::Check::default();
        record_words(&take, &mut check, &heard).unwrap();
        assert_eq!(check.timed, [("hello".into(), cut[0], cut[1])]);
        heard.words[0].end = 0.6;
        for tail in [false, true] {
            let n = SR as usize;
            let mut samples = vec![0.4; 4 * n];
            if !tail {
                samples[n + n * 6 / 10..].fill(0.0);
            }
            write_mono_f32(&path, &samples, SR).unwrap();
            let input = CheckInput::prepare(&take, path.clone(), true, read).unwrap();
            let check = input.judge(
                spec("hello", &[]), Some(&heard),
                |_| Ok(false), |_| unreachable!(), |_| unreachable!(), |_| Ok(None),
            ).unwrap();
            assert_eq!(check.timed, [("hello".into(), cut[0], 1.6)]);
            assert_eq!(check.issues.contains(&"tail".to_string()), tail);
        }
    }

    #[test]
    fn fit_repair_and_trim_spend_the_inserted_silence_once() {
        let text = "yes [pause 3s] no";
        let take = Take { text: text.into(), duration: 3.0, fit_stretch: 1.5, inserted_silence: Some(3.0), ..Default::default() };
        let pauses = stx::written_pause(text);
        let edit = crate::speech::take_fix::Edit::Cut { from: 0.5, to: 1.0 };
        let left = surviving_inserted(&take, pauses, &[edit]);
        assert_eq!(left, 2.25);
        let repaired = Take { inserted_silence: Some(left), ..take.clone() };
        assert_eq!(checked_pauses(&repaired, text).inserted_inner_s, 1.5);
        let mut x = vec![0.3; SR as usize * 3];
        x[SR as usize / 2..SR as usize * 5 / 2].fill(0.0);
        let words = [Word { word: "yes".into(), start: 0.0, end: 0.5 }, Word { word: "no".into(), start: 2.5, end: 3.0 }];
        let want = ["long_pause".into()];
        let inspect = |take: &Take, samples: &[f32]| {
            let mut check = crate::audio::qc::Check::default();
            let (_, flags, after) = sound_flags(take, &spec("yes no", &want), samples, &words, &mut check);
            (check.inserted_inner_s.unwrap(), flags, crate::audio::qc::timing_at(&words, 3.0, |i| after[i]))
        };
        assert_eq!(inspect(&take, &x), (2.0, vec![], vec![]));
        let legacy = Take { inserted_silence: None, ..take.clone() };
        assert_eq!(inspect(&legacy, &x), (2.0, vec![], vec![]));
        assert_eq!(inspect(&repaired, &x), (1.5, vec!["long_pause".into()], vec![]));
        let removed = Take { inserted_silence: Some(0.0), ..take.clone() };
        assert_eq!(inspect(&removed, &x), (0.0, vec!["long_pause".into()], vec!["gap".into()]));
        let trimmed = Take { cut: Some([2.5, 3.0]), ..take.clone() };
        assert_eq!(inspect(&trimmed, &x[SR as usize * 5 / 2..]).0, 0.0);
        let edges = Take { duration: 6.0, cut: Some([1.5, 5.0]), fit_stretch: 1.5, ..Default::default() };
        let pauses = checked_pauses(&edges, "[pause 3s] yes [pause 3s]");
        assert_eq!((pauses.inserted_s, pauses.trailing_s, pauses.inserted_inner_s), (1.5, 1.0, 0.0));
    }
}
