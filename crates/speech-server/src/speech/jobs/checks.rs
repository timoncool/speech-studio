
/// Распознать новые дубли блоков, выбрать лучший по WER; блоки, где проверку не прошёл ни один, — в ответе.
/// Голос рефа и дубля в одном пространстве WeSpeaker: эмбеддинг 16 кГц моно.
fn voice_embedding(embedder: &mut dub_faces::VoiceEmbedder, audio: &Path) -> Result<Vec<f32>, String> {
    let dir = tempfile::Builder::new().prefix("emb-").tempdir().map_err(|e| e.to_string())?;
    let wav = dir.path().join("16k.wav");
    crate::audio::media::to_16k_mono(audio, &wav)?;
    embedder.embed_wav(&wav).map_err(|e| e.to_string())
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
        let local = project.voice_of(b);
        for (t, q, syl) in b.takes.iter().filter_map(|t| {
            t.qc.as_ref().map(|q| (t, q, q.syllables.unwrap_or_else(|| crate::audio::flags::syllables(t.spoken_text.as_deref().unwrap_or(&t.text)))))
        }) {
            let same = if crate::engines::is_cloud(take_engine(project, b, t)) {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckAsr {
    Disabled,
    Listen,
    Enabled,
}

struct CheckInput<'a> {
    take: &'a Take,
    asr: CheckAsr,
    settings: Option<&'a sp::QcSettings>,
    source: Option<TakeAudio>,
    review_source: Option<&'a TakeAudio>,
    file: PathBuf,
    read: fn(&Path) -> Result<Vec<f32>, String>,
    _work: Option<tempfile::TempDir>,
}

impl<'a> CheckInput<'a> {
    fn prepare(take: &'a Take, file: PathBuf, needed: bool, decode: fn(&Path) -> Result<Vec<f32>, String>) -> Result<Self, String> {
        if !needed {
            return Ok(Self { take, asr: CheckAsr::Disabled, settings: None, source: None, review_source: None, file, read: decode, _work: None });
        }
        let source = take_audio(&file)?;
        if source.len == 0 || (take.bytes != 0 && source.len != take.bytes) {
            return Err(format!("{}: empty or modified take", file.display()));
        }
        let [start, end] = take.cut.unwrap_or([0.0, take.duration]);
        if !(take.duration.is_finite() && 0.0 <= start && start < end && end <= take.duration) {
            return Err(format!("{}: invalid check range [{start}, {end})", file.display()));
        }
        if take.cut.is_none() {
            return Ok(Self { take, asr: CheckAsr::Enabled, settings: None, source: Some(source), review_source: None, file, read: decode, _work: None });
        }
        // Use the export's half-open sample indices, before any conversion to the models' 16 kHz.
        let samples = decode(&file)?;
        let a = (start * SR as f64) as usize;
        let z = (end * SR as f64) as usize;
        if a >= z || z > samples.len() {
            return Err(format!("{}: invalid sample range [{a}, {z}) of {}", file.display(), samples.len()));
        }
        let work = tempfile::Builder::new().prefix("qc-").tempdir().map_err(|e| e.to_string())?;
        let file = work.path().join("kept.wav");
        crate::audio::wavio::write_mono_f32(&file, &samples[a..z], SR)?;
        let read = |file: &Path| crate::audio::wavio::read_mono_f32(file).map(|(samples, _)| samples);
        Ok(Self { take, asr: CheckAsr::Enabled, settings: None, source: Some(source), review_source: None, file, read, _work: Some(work) })
    }

    fn verify(&self, block: &Block) -> Result<(), String> {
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

fn record_words(take: &Take, check: &mut crate::audio::qc::Check, heard: &crate::app::recognition::Heard) -> Result<Vec<crate::voices::ref_pick::Word>, String> {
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

fn sound_flags(
    take: &Take, spec: &CheckSpec, samples: &[f32], words: &[crate::voices::ref_pick::Word], check: &mut crate::audio::qc::Check,
) -> (crate::audio::flags::Features, Vec<String>, Vec<f64>) {
    let CheckSpec { spoken, lang, pace, want, norm, .. } = *spec;
    let on = |k: &str| want.iter().any(|w| w == k);
    let features = crate::audio::flags::measure(samples, SR, on("whistle"), on("audio_repeat"));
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

/// The takes the check judges: a stale take keeps the verdict it got. Its old sound judged against the new text would
/// fail the block after every text edit, and voicing the block anew is the mending.
fn judged_takes<'a>(b: &'a Block, takes: &'a [u32], current_key: &'a str) -> impl Iterator<Item = &'a Take> + 'a {
    takes.iter().filter_map(move |n| b.takes.iter().find(|t| t.n == *n)).filter(move |t| !stale(t, current_key))
}

struct CheckSpec<'a> {
    spoken: &'a str,
    expected: &'a str,
    lang: &'a str,
    strictness: &'a str,
    pace: f64,
    want: &'a [String],
    norm: crate::audio::flags::Norm,
}

impl<'a> CheckSpec<'a> {
    fn for_take(project: &'a SpeechProject, b: &Block, take: &Take, words: &'a str, lang: &'a str, norm: crate::audio::flags::Norm) -> Self {
        let qc = &project.settings.qc;
        Self {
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

fn judge_input(
    input: &CheckInput,
    spec: CheckSpec,
    primary: Option<&crate::app::recognition::Heard>,
    noise: impl FnOnce(&Path) -> Result<bool, String>,
    recognise: impl FnOnce(&Path) -> Result<crate::app::recognition::Heard, String>,
    second_opinion: impl FnOnce(&Path) -> Result<Option<crate::app::recognition::Heard>, String>,
    similarity: impl FnOnce(&Path) -> Result<Option<f64>, String>,
) -> Result<crate::audio::qc::Check, String> {
    let take = input.take;
    let file = input.file.as_path();
    let said_lang = crate::text::prep::block_lang(&take.text, spec.lang);
    let mut check = crate::audio::qc::Check { passed: true, ..Default::default() };
    if input.asr == CheckAsr::Listen {
        check.notes.push("listen".into());
    }
    if measures_sound(spec.want, primary.is_some()) {
        let samples = (input.read)(file)?;
        if samples.is_empty() {
            return Err(format!("{}: empty audio", take.file));
        }
        let repeated = if let Some(heard) = primary {
            let (expected, heard_said) = crate::audio::qc::said_alike(spec.expected, &heard.text, &said_lang)?;
            check = crate::audio::qc::check(&expected, &heard_said, spec.strictness, spec.lang);
            crate::audio::qc::repeated(&crate::audio::qc::normalize_in(&expected, spec.lang), &crate::audio::qc::normalize_in(&heard_said, spec.lang))
        } else {
            false
        };
        let local = primary.map_or(&[][..], |h| h.words.as_slice());
        let (features, raised, after) = sound_flags(take, &spec, &samples, local, &mut check);
        if let Some(heard) = primary {
            let words = record_words(take, &mut check, heard)?;
            check.issues = crate::audio::qc::timing_at(&words, used_sound_end(take, Some(&features)), |i| after[i]);
            if repeated {
                check.issues.push("repeat".to_string());
            }
            if noise(file)? {
                check.issues.push("noise".to_string());
            }
        }
        check.speech_secs = Some(features.trimmed_s);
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

struct TakePlan<'a> {
    index: usize,
    block: &'a Block,
    take: &'a Take,
    lang: String,
    asr: CheckAsr,
    last: bool,
}

fn check_plan<'a>(
    p: &SpeechPaths, project: &'a SpeechProject, made: &'a BTreeMap<String, Vec<u32>>,
    keys: &'a BTreeMap<String, String>, recognise: bool,
) -> Result<(Vec<TakePlan<'a>>, Option<crate::app::recognition::CheckModel>), String> {
    let qc = &project.settings.qc;
    let mut model: Option<crate::app::recognition::CheckModel> = None;
    let mut plan = Vec::new();
    let blocks: std::collections::HashMap<_, _> = project.blocks()
        .filter(|b| made.contains_key(&b.id))
        .map(|b| (&b.id, b)).collect();
    for (index, (id, numbers)) in made.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        let Some(&block) = blocks.get(id) else { continue };
        let takes: Vec<_> = judged_takes(block, numbers, &keys[id]).collect();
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
    let engine = project.engine_of(item.block);
    if !project.settings.qc.similarity || item.take.source == "own" || crate::engines::is_cloud(engine) {
        return None;
    }
    project.voice_of(item.block).filter(|v| preset_of(engine, Some(v)).is_none())
}

pub(super) fn check_recording(
    p: &SpeechPaths, pid: &str, pending: &Block, take: &Take,
    #[cfg(test)] recognise: Option<fn(&Path) -> Result<crate::app::recognition::Heard, String>>,
) -> Result<(), String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let id = &pending.id;
    let block = project.blocks().find(|b| &b.id == id).ok_or_else(|| t!("speech-recording-edited"))?;
    let keys = selected_keys(p, &project, &[id.as_str()].into_iter().collect())?;
    if !same_selection(block, pending) || !block.takes.contains(take) || keys.get(id) != Some(&take.key)
        || take.pending_recording.is_none()
    {
        return Err(t!("speech-recording-edited"));
    }
    let source = take_audio(&takes_dir(p, pid).join(&take.file))?;
    if crate::setup::sha256_file(&source.path, &|| false).map_err(|e| e.to_string())? != take.pending_recording {
        return Err(t!("speech-recording-edited"));
    }
    let batch = ReviewBatch {
        made: BTreeMap::from([(id.clone(), vec![take.n])]),
        sources: BTreeMap::from([(id.clone(), source)]),
        #[cfg(test)]
        recognise,
    };
    let (count, _) = run_checks(p, pid, &project, &batch.made, &keys, true, &|_| {}, None, Some(&batch))?;
    if count != 1 {
        return Err(t!("speech-recording-edited"));
    }
    Ok(())
}

/// `recognise` checks the text by recognition whatever the project's settings say.
pub(crate) fn check_takes(p: &SpeechPaths, pid: &str, made: &BTreeMap<String, Vec<u32>>, recognise: bool, progress: &dyn Fn(Value)) -> Result<Vec<String>, String> {
    check_takes_for(p, pid, made, recognise, progress, None)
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

fn check_takes_for(
    p: &SpeechPaths, pid: &str, made: &BTreeMap<String, Vec<u32>>, recognise: bool,
    progress: &dyn Fn(Value), series: Option<&mut BTreeMap<String, RenderSeries>>,
) -> Result<Vec<String>, String> {
    crate::jobs::check_cancelled()?;
    let project_at_check = crate::speech::load(&p.workspace, pid)?;
    let ids = made.keys().map(String::as_str).collect();
    let current_keys = selected_keys(p, &project_at_check, &ids)?;
    let project = &project_at_check;
    let eligible;
    let made = if let Some(expected) = &series {
        eligible = project.blocks().filter_map(|b| {
            let numbers = made.get(&b.id)?;
            expected[&b.id].current(b, &current_keys[&b.id]).then(|| (b.id.clone(), numbers.clone()))
        }).collect();
        &eligible
    } else {
        made
    };
    run_checks(p, pid, project, made, &current_keys, recognise, progress, series, None).map(|(_, failed)| failed)
}

fn run_checks(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, made: &BTreeMap<String, Vec<u32>>,
    current_keys: &BTreeMap<String, String>, recognise: bool, progress: &dyn Fn(Value),
    mut series: Option<&mut BTreeMap<String, RenderSeries>>, review: Option<&ReviewBatch>,
) -> Result<(usize, Vec<String>), String> {
    let owner = crate::jobs::current();
    let (plan, model) = check_plan(p, project, made, current_keys, recognise)?;
    if plan.is_empty() {
        return Ok((0, Vec::new()));
    }
    #[cfg(test)]
    let simulated = review.and_then(|batch| batch.recognise).is_some();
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
    let needs_similarity = plan.iter().any(|item| similarity_voice(project, item).is_some());
    if needs_similarity || (count > 0 && !simulated) {
        tts_host::make_room(&p.models_root);
        crate::app::ensure_job_components(&p.repo_root, &p.models_root, needs_similarity, false, &|ev| progress(ev))?;
    }
    let guard = || verify(count > 0 && !simulated);
    if count > 0 && !simulated {
        verify(false)?;
        crate::app::recognition::ensure(&p.repo_root, &p.models_root, "", &|ev| progress(ev))?;
        guard()?;
        let vad = crate::engines::vad::missing(&p.models_root);
        crate::app::ensure_components(&p.repo_root, &vad.iter().map(String::as_str).collect::<Vec<_>>(), &|ev| progress(ev))?;
        progress(json!({ "type": "progress", "stage": "speech_qc", "msg": t!("render-qc-start", count = count as i64) }));
    }
    guard()?;
    let mut embedder = if needs_similarity {
        Some(dub_faces::VoiceEmbedder::load(&dub_faces::wespeaker_path(&p.models_root)).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let legacy_entries = std::cell::OnceCell::new();
    let mut refs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
    let mut checked = 0;
    let mut failed = Vec::new();
    let mut errors = Vec::new();
    let mut group = Vec::new();
    let mut checks = Vec::new();
    let mut incomplete = false;
    let manual = std::cell::RefCell::new(std::collections::HashSet::new());
    let verify_target = |fresh: &SpeechProject, before: &Block| -> Result<(), String> {
        let changed = || format!("{}: block changed during check", before.id);
        let block = fresh.blocks().find(|b| b.id == before.id).ok_or_else(changed)?;
        if fresh.settings.qc != project.settings.qc || !same_check_target(block, before)
            || (review.is_some() && !same_selection(block, before)) {
            return Err(changed());
        }
        // A choice seen in any portion ends automatic ranking even if later undone.
        if !same_selection(block, before) {
            manual.borrow_mut().insert(before.id.clone());
        }
        Ok(())
    };
    let mut remaining = plan.as_slice();
    while !remaining.is_empty() {
        let (batch, rest) = remaining.split_at(portion_len(remaining));
        remaining = rest;
        let revision = std::cell::Cell::new(None);
        let batch_guard = || {
            guard()?;
            let current = crate::app::project_revision_at(&p.workspace.join(pid))?;
            if revision.get() != Some(current) {
                let fresh = crate::speech::load(&p.workspace, pid)?;
                for item in batch {
                    verify_target(&fresh, item.block)?;
                }
                revision.set(Some(current));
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
            let prepared = CheckInput::prepare(take, takes_dir(p, pid).join(&take.file), needed, decode_for_check)
                .map(|mut input| {
                    input.asr = item.asr;
                    input.settings = Some(&project.settings.qc);
                    input.review_source = review.map(|batch| &batch.sources[&b.id]);
                    let slot = enabled.then(|| {
                        files.push((input.file.clone(), item.lang.clone(), b.id.clone()));
                        files.len() - 1
                    });
                    (input, slot)
                });
            inputs.push((item, voice, prepared));
        }
        guard()?;
        let answers = if files.is_empty() {
            Vec::new()
        } else {
            let transcribe = || model.as_ref().ok_or("missing QC model")?.transcribe(&p.models_root, &files, &batch_guard);
            #[cfg(test)]
            let answers = match review.and_then(|batch| batch.recognise) {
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
                    Some(index) => Some(answers.get(index).ok_or("missing QC response")?.as_ref().map_err(Clone::clone)?),
                    None => None,
                };
                let fresh = crate::speech::load(&p.workspace, pid)?;
                verify_target(&fresh, b)?;
                input.verify(b)?;
                let norm = voice_norm(&fresh, effective_voice(p, project, b)?.as_deref());
                let spoken = if !measures_sound(want, primary.is_some()) {
                    String::new()
                } else {
                    let entries = if input.take.spoken_text.is_none() {
                        legacy_entries.get_or_init(|| checked_dictionary(p, project)).as_ref().map_err(Clone::clone)?.as_slice()
                    } else {
                        &[]
                    };
                    take_transcript(p, project, b, input.take, entries)?
                };
                let check = judge_input(
                    &input,
                    CheckSpec::for_take(project, b, input.take, &spoken, lang, norm),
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
                        if !refs.contains_key(v) {
                            let audio = crate::voices::audio_path(&p.voices_dir, v).ok_or_else(|| t!("voice-missing", name = v.to_string()))?;
                            refs.insert(v.to_string(), voice_embedding(emb, &audio)?);
                        }
                        guard()?;
                        let e = voice_embedding(emb, file)?;
                        Ok(Some(e.iter().zip(&refs[v]).map(|(a, b)| (*a as f64) * (*b as f64)).sum()))
                    },
                )?;
                // A block may span portions. Keep its source snapshot, not the decoded cut, until ranking.
                input._work = None;
                Ok((input, check))
            });
            guard()?;
            match result {
                Ok((input, check)) => {
                    checks.push((input.take.n, check));
                    group.push(input);
                }
                Err(e) => {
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
                    if publish_checks(p, pid, b, &current_keys[id], &group, &checks, guard, expected, rank)? {
                        failed.push(id.clone());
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
    publish_checks(p, pid, b, current_key, group, checks, check_cancelled, None, true)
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
) -> Result<bool, String> {
    let id = &b.id;
    let rank = |c: &crate::audio::qc::Check| (!c.ok(), c.wer, -c.similarity.unwrap_or(0.0));
    for input in group {
        if let Some(digest) = &input.take.pending_recording {
            if input.review_source.is_none() || input.take.source != "own"
                || crate::setup::sha256_file(&input.file, &|| false).map_err(|e| e.to_string())?.as_ref() != Some(digest)
            {
                return Err(t!("speech-recording-edited"));
            }
        }
    }
    crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
        let changed = || format!("{id}: block changed during check");
        let block = fresh.blocks().find(|block| &block.id == id).ok_or_else(changed)?;
        if block.text != b.text
            || group.len() != checks.len()
            || group.iter().zip(checks).any(|(input, (n, _))| input.take.n != *n)
            || block_key(p, fresh, block)? != current_key
        {
            return Err(changed());
        }
        for input in group {
            if input.settings.is_some_and(|settings| settings != &fresh.settings.qc) {
                return Err(changed());
            }
            input.verify(block)?;
        }
        if !same_check_target(block, b) {
            return Err(changed());
        }
        if group.iter().any(|input| input.review_source.is_some()) {
            let [(n, check)] = checks else { return Err(changed()) };
            if group[0].take.pending_recording.is_some() {
                if !same_selection(block, b) || !check.text_checked || group[0].source.is_none()
                    || stale(group[0].take, current_key) || (block.active != Some(*n) && block.pinned.is_none())
                {
                    return Err(changed());
                }
                if sp::says_nothing(&check.heard) {
                    return Err(t!("speech-recording-no-text"));
                }
                let block = fresh.block_mut(id).ok_or_else(changed)?;
                let take = block.takes.iter_mut().find(|t| t.n == *n).ok_or_else(changed)?;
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
                || stale(group[0].take, current_key) || sp::silent_for(fresh, block) || block.hidden
            {
                return Err(changed());
            }
            let block = fresh.block_mut(id).ok_or_else(changed)?;
            let take = block.takes.iter_mut().find(|t| t.n == *n).ok_or_else(changed)?;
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
        let select = allow_rank && auto_select(block) && same_selection(block, b);
        let block = fresh.block_mut(id).ok_or_else(changed)?;
        for (n, c) in checks {
            let t = block.takes.iter_mut().find(|t| t.n == *n).ok_or_else(changed)?;
            t.qc = marked(Some(c.clone()), &t.flawed);
        }
        let best = checks.iter().min_by(|a, b| rank(&a.1).partial_cmp(&rank(&b.1)).unwrap_or(std::cmp::Ordering::Equal)).ok_or_else(changed)?;
        if select {
            block.active = Some(best.0);
        }
        check_cancelled()?;
        if let Some(expected) = series {
            if !select {
                return Ok(false);
            }
            expected.block = block.clone();
        }
        Ok(!best.1.ok())
    })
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
        let check = judge_input(&input, spec, Some(&heard), |_| Ok(false), |_| unreachable!(), |_| unreachable!(), |_| Ok(None)).unwrap();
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
        CheckSpec { spoken, expected: spoken, lang: "en", strictness: "strict", pace: 1.0, want, norm: Default::default() }
    }

    #[test]
    fn recorded_gigaam_languages_are_planned_before_download_or_audio_access() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("ws"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
        };
        std::fs::create_dir(&p.models_root).unwrap();
        let selection = p.models_root.join("active.json");
        std::fs::write(&selection, r#"{"asr_backend":"cpu","asr_engine":"gigaam","asr":"v4"}"#).unwrap();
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
        let (plan, _) = check_plan(&p, &project, &made, &keys, false).unwrap();
        assert_eq!(plan.iter().map(|t| (t.lang.as_str(), t.asr)).collect::<Vec<_>>(),
            [("de", CheckAsr::Listen), ("ru", CheckAsr::Enabled)]);
        assert!(check_plan(&p, &project, &made, &keys, true).is_err());
        project.settings.qc.takes = 2;
        assert!(check_plan(&p, &project, &made, &keys, false).is_err());
        project.settings.qc.takes = 1;
        project.settings.qc.asr_check = false;
        project.chapters[0].blocks[1].takes[0].source = "own".into();
        assert!(check_plan(&p, &project, &made, &keys, false).is_err());
        project.chapters[0].blocks[1].takes[0].source = "synth".into();
        assert!(check_plan(&p, &project, &made, &keys, false).unwrap().1.is_none());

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
            input.asr = mode;
            let checked = judge_input(&input, spec("hello", &["edge".into(), "clipping".into()]), None,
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
        let paths: std::collections::HashSet<_> = inputs.iter().map(|input| input.file.clone()).collect();
        assert_eq!(paths.len(), 4);
        assert_eq!(inputs[3].file, path);
        for input in &inputs {
            let [a, z] = input.take.cut.unwrap_or([0.0, 3.0]);
            let expected = &source[a as usize * n..z as usize * n];
            let noisy = expected.contains(&1.0);
            let listen = |file: &Path| {
                let x = read(file).unwrap();
                assert_eq!(x, expected);
                let word = if x.contains(&1.0) { "noise" } else { "hello" };
                Heard { text: word.into(), words: vec![Word { word: word.into(), start: 0.0, end: x.len() as f64 / SR as f64 }] }
            };
            for asr in [true, false] {
                let primary = asr.then(|| listen(&input.file));
                let want = ["clipping".into(), "edge".into()];
                let calls = std::cell::Cell::new(0);
                let check = judge_input(
                    input, spec("hello", &want), primary.as_ref(),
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
        drop(inputs);
        for file in paths.iter().filter(|f| **f != path) {
            assert!(!file.exists());
        }
        assert_eq!(read(&path).unwrap(), source);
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
        let publish = |source: &TakeAudio, cancel: bool| {
            let mut input = CheckInput::prepare(&b.takes[0], file.clone(), true, read)?;
            input.settings = Some(&project.settings.qc);
            input.review_source = Some(source);
            publish_checks(&p, "test", b, &key, &[input], &result,
                || if cancel { Err(crate::jobs::CANCELLED.into()) } else { Ok(()) }, None, false)
        };
        let source = take_audio(&file).unwrap();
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
        assert!(!publish(&take_audio(&file).unwrap(), false).unwrap());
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
        assert_eq!(unused.file, path);
        let mut temp = PathBuf::new();
        let mut run = || -> Result<(), String> {
            let input = CheckInput::prepare(&take, path.clone(), true, read)?;
            temp = input.file.clone();
            let mut block = Block { takes: vec![take.clone()], ..Default::default() };
            input.verify(&block)?;
            block.takes[0].cut = None;
            assert!(input.verify(&block).is_err());
            block.takes[0] = Take { key: "other".into(), ..take.clone() };
            assert!(input.verify(&block).is_err());
            block.takes[0] = take.clone();
            write_mono_f32(&path, &[0.1; 200], SR)?;
            assert!(input.verify(&block).is_err());
            judge_input(
                &input, spec("hello", &["edge".into()]), None,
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
            let check = judge_input(
                &input, spec("hello", &[]), Some(&heard),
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
