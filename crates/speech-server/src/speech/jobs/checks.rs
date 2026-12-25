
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
        let same = project.voice_of(b).as_deref() == voice;
        for (q, syl, pauses) in b.takes.iter().filter_map(|t| {
            t.qc.as_ref().map(|q| (q, q.syllables.unwrap_or_else(|| crate::audio::flags::syllables(&t.text)), checked_pauses(t, &t.text)))
        }) {
            if let Some(s) = q.speech_secs.filter(|_| syl >= 6) {
                // the recorded speech length counted the pauses the text wrote inside the take, while the syllables of
                // the baseline are the words alone: the pace of the voice is the words' own. Only silence the synthesis
                // inserts is in the audio: an ellipsis asks for a pause without writing one, and subtracting its timing
                // allowance would teach a faster voice than the take has - and a repaired take keeps only the inserted
                // silence its sound really carries.
                let s = (s - pauses.inserted_inner_s).max(0.1);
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
fn asked_pace(project: &SpeechProject, b: &Block) -> f64 {
    let speeds = crate::engines::get(project.engine_of(b)).is_some_and(|m| m.params.iter().any(|s| s.key == "speed"));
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
    match take.inserted_silence {
        Some(recorded) if take.cut.is_none() => recorded.max(0.0),
        Some(recorded) => recorded.max(0.0).min(pauses.inserted_inner_s),
        None if take.cut.is_some() => pauses.inserted_inner_s,
        None => pauses.inserted_s,
    }
}

/// The pauses a check may charge a take for: its text's, bounded by the inserted silence its sound really carries (a
/// repaired patch keeps its source text but not the pauses its cuts removed).
fn checked_pauses(take: &Take, text: &str) -> crate::text::markup::WrittenPause {
    let mut pauses = stx::written_pause(text);
    if let Some(recorded) = take.inserted_silence {
        pauses.inserted_s = pauses.inserted_s.min(recorded);
        pauses.inserted_inner_s = pauses.inserted_inner_s.min(recorded);
    }
    pauses
}

/// The inserted silence a repaired take's audio still carries: a cut takes silence where it cuts, but only the written
/// pauses it reaches are lost - a tail cut takes the end pause (a small kept margin stays), a gap cut takes a pause
/// between phrases, at most the longest written one, and never a pause elsewhere. A sentence voiced again keeps the
/// pauses of its own text (the trailing pause is put back by the repair), so only the cuts change the count.
fn surviving_inserted(before: &Take, pauses: crate::text::markup::WrittenPause, edits: &[crate::speech::take_fix::Edit]) -> f64 {
    let mut gap = 0.0;
    let mut tail = false;
    for edit in edits {
        if let crate::speech::take_fix::Edit::Cut { from, to } = edit {
            if *to >= before.duration - 1e-6 {
                tail = true;
            } else {
                // a gap cut joins the phrases of one written pause: it can take no more than the longest pause the text asks
                gap += (to - from).max(0.0).min(pauses.max_s.max(0.0));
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
            let kept_trailing = if tail { trailing_before.min(crate::speech::take_fix::KEEP) } else { trailing_before };
            let taken_gap = gap.min((recorded - trailing_before).max(0.0));
            return (recorded - trailing_before - taken_gap + kept_trailing).max(0.0);
        }
    }
    if before.cut.is_some() {
        return (base - gap.min(base)).max(0.0);
    }
    let trailing = if tail { pauses.trailing_s.max(0.0).min(crate::speech::take_fix::KEEP) } else { pauses.trailing_s.max(0.0) };
    let inner = (pauses.inserted_inner_s.max(0.0) - gap).max(0.0);
    // pauses at the edges of the take are part of the count but neither inner nor trailing
    let edges = (base - pauses.inserted_inner_s.max(0.0) - pauses.trailing_s.max(0.0)).max(0.0);
    inner + trailing + edges
}

/// The take's sound measured and the flags of `want` it raises (Dub Studio's synthesis defect first), over the part of
/// the take the project uses; its expected length is counted on `spoken`, the take's text as the engine was given it,
/// at the `pace` it was asked at (`asked_pace`), as the voicing guard counts it.
fn sound_flags(take: &Take, spoken: &str, lang: &str, pace: f64, file: &Path, want: &[String], norm: crate::audio::flags::Norm) -> Result<(crate::audio::flags::Features, Vec<String>), String> {
    const SR: u32 = 24_000;
    let tmp = tempfile::Builder::new().prefix("flags-").tempdir().map_err(|e| e.to_string())?;
    let wav = tmp.path().join("take.wav");
    crate::audio::media::extract_audio(file, &wav, SR, 1)?;
    let (all, _) = crate::audio::wavio::read_mono_f32(&wav)?;
    let samples = match take.cut {
        Some([a, z]) => {
            let a = ((a * SR as f64) as usize).min(all.len());
            all[a..((z * SR as f64) as usize).clamp(a, all.len())].to_vec()
        }
        None => all,
    };
    let on = |k: &str| want.iter().any(|w| w == k);
    let features = crate::audio::flags::measure(&samples, SR, on("whistle"), on("audio_repeat"));
    // a written pause ([pause 5s] or an ellipsis) is silence the take is meant to carry: it is neither little speech,
    // nor a pause to mend, nor length to measure the words by, nor a runaway or cutoff of the model
    let pause = checked_pauses(take, &take.text);
    let mut raised = crate::audio::flags::flags(&features, want, spoken, norm, pause);
    if on("defect") {
        let chars = stx::visible(spoken).chars().filter(|c| c.is_alphanumeric()).count();
        // the samples are the take's kept part: a written pause the cut removed is not silence they carry
        let written_silence = retained_pause(take, pause);
        if let Some(d) = tts_host::defect(&samples, SR as i32, chars, lang, pace, written_silence) {
            raised.insert(0, d.to_string());
        }
    }
    Ok((features, raised))
}

/// The language a block's take is checked in: the block's own, or under «auto» the one its text is read in
/// (`block_lang`: Russian for a Cyrillic text, as its stresses and numbers are). The check knows the words it expects,
/// so it does not leave their language to be guessed from the sound: a Russian phrase in a voice with an accent was
/// heard as Ukrainian and failed the check. «auto» stays for a text the rules name no language for.
fn take_language(project: &SpeechProject, b: &Block) -> String {
    Some(crate::text::prep::block_lang(&b.text, project.lang_of(b))).filter(|l| !l.is_empty()).unwrap_or_else(|| "auto".into())
}

/// The text a cloud provider is given: the visible words of every spoken piece of the prepared text, pauses left out.
/// The dictionary rules are already applied in `prepared.text`, so the QC reference and the heuristic counts speak the
/// same words the provider was asked for.
fn cloud_visible(prepared: &crate::text::prep::Prepared) -> String {
    stx::pieces(&prepared.text)
        .into_iter()
        .filter_map(|piece| match piece {
            Piece::Say(text) => {
                let say = stx::visible(&text);
                (!say.trim().is_empty()).then_some(say)
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `preparation::prepare` с адаптером, который выбрал вызывающий: `speech_engines::prepare` адаптер принимает
/// только свой, а проверке нужен `check_adapter` (без знака ударения), а облаку — `adapter` (без тегов движков).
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
    let entries = dictionary(p, project);
    prepare_with(text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), project.voice_of(b).as_deref(), &entries, stress), stx::adapter(project.engine_of(b)))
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
fn engine_text_of(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str) -> Result<String, String> {
    // the verdict compares words, where the stress mark and ё are levelled; the check must not fail on a machine where
    // RUAccent was removed since the take was voiced, so it prepares the text without the stress model
    checked_text_of(p, project, b, text, false)
}

/// The words the check compares the sound against: the engine's projection, but a stress mark the engine would read as an
/// acute is dropped instead of written as one — recognition never hears it, whatever language the block names.
fn checked_text_of(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str, stress: bool) -> Result<String, String> {
    let entries = dictionary(p, project);
    prepare_with(text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), project.voice_of(b).as_deref(), &entries, stress), stx::check_adapter(project.engine_of(b)))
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

/// `recognise` checks the text by recognition whatever the project's settings say.
pub(crate) fn check_takes(p: &SpeechPaths, pid: &str, made: &BTreeMap<String, Vec<u32>>, recognise: bool, progress: &dyn Fn(Value)) -> Result<Vec<String>, String> {
    crate::jobs::check_cancelled()?;
    tts_host::make_room(&p.models_root);
    let project_at_check = crate::speech::load(&p.workspace, pid)?;
    let settings = project_at_check.settings.clone();
    let asr_on = recognise || settings.qc.asr_check || settings.qc.takes > 1;
    let sim_on = settings.qc.similarity;
    let want = settings.qc.heuristics.clone();
    crate::app::ensure_job_components(&p.repo_root, &p.models_root, sim_on, false, &|ev| progress(ev))?;
    if asr_on {
        crate::app::recognition::ensure(&p.repo_root, &p.models_root, "", &|ev| progress(ev))?;
        let vad = crate::engines::vad::missing(&p.models_root);
        crate::app::ensure_components(&p.repo_root, &vad.iter().map(String::as_str).collect::<Vec<_>>(), &|ev| progress(ev))?;
    }
    // a kept recording is its own reference: a check of only recordings must not load the similarity model, whose
    // absence would otherwise abort the recording's mandatory check
    let needs_similarity = sim_on
        && {
            made.iter().any(|(id, takes)| {
                project_at_check.blocks().find(|b| &b.id == id).is_some_and(|b| b.takes.iter().filter(|t| takes.contains(&t.n)).any(|t| t.source != "own"))
            })
        };
    let mut embedder = if needs_similarity {
        Some(dub_faces::VoiceEmbedder::load(&dub_faces::wespeaker_path(&p.models_root)).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let threshold = dub_faces::voice_cos_threshold() as f64;
    // every new take recognised up front, a language's takes in one batch, instead of one after another below
    let mut heard_all = if asr_on {
        let project = crate::speech::load(&p.workspace, pid)?;
        let mut files = Vec::new();
        for (id, takes) in made {
            let Some(b) = project.blocks().find(|b| &b.id == id) else { continue };
            for take in b.takes.iter().filter(|t| takes.contains(&t.n)) {
                files.push((takes_dir(p, pid).join(&take.file), take_language(&project, b), b.id.clone()));
            }
        }
        crate::jobs::check_cancelled()?;
        progress(json!({ "type": "progress", "stage": "speech_qc", "msg": t!("render-qc-start", count = files.len() as i64) }));
        crate::app::recognition::transcribe_many(&p.repo_root, &p.models_root, &files)?
    } else {
        Default::default()
    };
    let mut refs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
    // A take voiced from a text that has since changed is stale, not broken: judging its sound against the new text would
    // mark the block failed after every text edit. Its verdict stays as it was, and voicing the block anew is the mending.
    let current_keys = {
        let project = crate::speech::load(&p.workspace, pid)?;
        keys(p, &project)
    };
    let mut failed = Vec::new();
    for (i, (id, takes)) in made.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        progress(json!({ "type": "progress", "stage": "speech_qc", "msg": t!("speech-qc-block", n = (i + 1) as i64, total = made.len() as i64), "pct": (i * 100 / made.len().max(1)) as i64 }));
        let project = crate::speech::load(&p.workspace, pid)?;
        let Some(b) = project.blocks().find(|b| &b.id == id).cloned() else { continue };
        let lang = take_language(&project, &b);
        let strictness = project.settings.qc.strictness.clone();
        let voice = project.voice_of(&b).filter(|v| preset_of(project.engine_of(&b), Some(v)).is_none());
        let norm = voice_norm(&project, project.voice_of(&b).as_deref());
        let reference = match (&mut embedder, voice.as_deref()) {
            (Some(emb), Some(v)) => match refs.get(v) {
                Some(e) => Some(e.clone()),
                None => {
                    let audio = crate::voices::audio_path(&p.voices_dir, v).ok_or_else(|| t!("voice-missing", name = v.to_string()))?;
                    let e = voice_embedding(emb, &audio)?;
                    refs.insert(v.to_string(), e.clone());
                    Some(e)
                }
            },
            _ => None,
        };
        let mut checks: Vec<(u32, crate::audio::qc::Check)> = Vec::new();
        let current_key = current_keys.get(id).map(String::as_str).unwrap_or_default();
        for take in judged_takes(&b, takes, current_key) {
            let file = takes_dir(p, pid).join(&take.file);
            // The sound is measured before the recognition verdict, so the tail is judged by where the sound ends and
            // not by where the engine file ends; the flags themselves are applied after the check.
            let sound = if measures_sound(&want, asr_on) {
                let spoken = engine_text_of(p, &project, &b, &take.text)?;
                let flags = sound_flags(take, &spoken, &lang, asked_pace(&project, &b), &file, &want, norm)?;
                Some((spoken, flags))
            } else {
                None
            };
            let mut check = if asr_on {
                let heard = heard_all.remove(&file).ok_or_else(|| format!("{}: not recognised", file.display()))??;
                let expected = engine_text_of(p, &project, &b, &b.text)?;
                let (expected, heard_said) = crate::audio::qc::said_alike(&expected, &heard.text, &crate::text::prep::block_lang(&b.text, &lang))?;
                let mut c = crate::audio::qc::check(&expected, &heard_said, &strictness, &lang);
                c.heard = heard.text.clone();
                c.issues = crate::audio::qc::timing_issues(&heard.words, used_sound_end(take, sound.as_ref().map(|(_, (f, _))| f)), stx::written_pause(&b.text).max_s);
                if crate::audio::qc::repeated(&crate::audio::qc::normalize_in(&expected, &lang), &crate::audio::qc::normalize_in(&heard_said, &lang)) {
                    c.issues.push("repeat".to_string());
                }
                if non_speech(p, &file)? {
                    c.issues.push("noise".to_string());
                }
                c.timed = heard.words.iter().map(|w| (w.word.clone(), (w.start * 1000.0).round() / 1000.0, (w.end * 1000.0).round() / 1000.0)).collect();
                c
            } else {
                crate::audio::qc::Check { passed: true, ..Default::default() }
            };
            if let Some((spoken, (features, raised))) = sound {
                check.speech_secs = Some(features.trimmed_s);
                check.syllables = Some(crate::audio::flags::syllables(&spoken));
                check.lufs = features.lufs;
                let mut suspects = Vec::new();
                for flag in raised {
                    match crate::audio::flags::role(&flag) {
                        crate::audio::flags::Role::Defect => check.issues.push(flag),
                        crate::audio::flags::Role::Note => check.notes.push(flag),
                        crate::audio::flags::Role::Suspect => suspects.push(flag),
                    }
                }
                if !suspects.is_empty() {
                    // a suspect is recognised by the pair, as in Game Dub: the studio's model and the other one when it is here
                    let first = if asr_on {
                        check.heard.clone()
                    } else {
                        crate::app::recognition::ensure(&p.repo_root, &p.models_root, "", &|ev| progress(ev))?;
                        let heard = crate::app::recognition::transcribe(&p.repo_root, &p.models_root, &file, &lang, &b.id)?;
                        check.timed = heard.words.iter().map(|w| (w.word.clone(), (w.start * 1000.0).round() / 1000.0, (w.end * 1000.0).round() / 1000.0)).collect();
                        check.heard = heard.text.clone();
                        heard.text
                    };
                    let second = crate::app::recognition::second_opinion(&p.repo_root, &p.models_root, &file, &lang)?.map(|h| h.text);
                    // numbers are written alike on both sides before the texts are compared: a recogniser writes
                    // «18.30» and «150» where the take's text says them in words, and that is not mush
                    let said_lang = crate::text::prep::block_lang(&b.text, &lang);
                    let written = engine_text_of(p, &project, &b, &take.text)?;
                    let text_said = crate::audio::qc::said_alike(&written, "", &said_lang)?.0;
                    let heard_said: Vec<String> = std::iter::once(first.as_str())
                        .chain(second.as_deref())
                        .map(|h| crate::audio::qc::said_alike(&written, h, &said_lang).map(|pair| pair.1))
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
                if let (Some(emb), Some(r)) = (&mut embedder, &reference) {
                    let e = voice_embedding(emb, &file)?;
                    let cos: f64 = e.iter().zip(r).map(|(a, b)| (*a as f64) * (*b as f64)).sum();
                    check.similarity = Some(cos);
                    check.similar = Some(cos >= threshold);
                }
            }
            checks.push((take.n, check));
        }
        let rank = |c: &crate::audio::qc::Check| (!c.ok(), c.wer, -c.similarity.unwrap_or(0.0));
        let bad = crate::speech::edit(&p.workspace, pid, |fresh| {
            let block = fresh.block_mut(id)?;
            for (n, c) in &checks {
                if let Some(t) = block.takes.iter_mut().find(|t| t.n == *n) {
                    t.qc = marked(Some(c.clone()), &t.flawed);
                }
            }
            let best = checks.iter().min_by(|a, b| rank(&a.1).partial_cmp(&rank(&b.1)).unwrap_or(std::cmp::Ordering::Equal))?;
            if block.pinned.is_none() {
                block.active = Some(best.0);
            }
            Some(!best.1.ok())
        })?;
        if bad == Some(true) {
            failed.push(id.clone());
        }
    }
    Ok(failed)
}
