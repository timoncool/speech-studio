
pub(super) struct Rendered<'a> {
    pub take: &'a Take,
    pub at: usize,
    pub samples: Vec<f32>,
    pub words: Vec<(String, f64, f64)>,
}

pub(super) fn render_block<'a>(
    p: &SpeechPaths, pid: &str, work: &Path, placer: &mut Placer<'a>, b: &'a Block,
) -> Result<Rendered<'a>, String> {
    let project = placer.project;
    let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).ok_or_else(|| t!("speech-export-not-ready", count = 1))?;
    let src = takes_dir(p, pid).join(&take.file);
    let wav = work.join("decoded.wav");
    crate::audio::media::extract_audio(&src, &wav, SR, 1)?;
    let (samples, _) = crate::audio::wavio::read_mono_f32(&wav)?;
    let samples = match take.cut {
        Some([a, z]) => {
            let a = ((a * SR as f64) as usize).min(samples.len());
            samples[a..((z * SR as f64) as usize).clamp(a, samples.len())].to_vec()
        }
        None => samples,
    };
    let tidied = project.settings.tidy_pauses.then(|| {
        if crate::text::markup::has_explicit_pause(&b.text) {
            crate::audio::trim::tidy_keeping_pauses(&samples, SR)
        } else {
            crate::audio::trim::tidy(&samples, SR)
        }
    });
    let place = |secs: f64| tidied.as_ref().map_or(secs, |t| t.at(secs));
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
    let from = take.cut.map_or(0.0, |cut| cut[0]);
    let mut words = Vec::new();
    let mut previous = 0.0;
    for (word, a, z) in take.qc.iter().flat_map(|q| &q.timed) {
        if word.trim().is_empty() || !a.is_finite() || !z.is_finite() || *a < from || z <= a
            || take.cut.is_some_and(|cut| *z > cut[1]) {
            continue;
        }
        let start = place(a - from);
        let end = place(z - from);
        if start >= previous && end > start && end <= samples.len() as f64 / SR as f64 {
            let offset = at as f64 / SR as f64;
            words.push((word.clone(), offset + start, offset + end));
            previous = end;
        }
    }
    Ok(Rendered { take, at, samples, words })
}

pub(super) fn retain_before(words: &mut Vec<(String, f64, f64)>, cut: usize) {
    words.retain(|w| w.2 <= cut as f64 / SR as f64);
}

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

fn export_blocks<'a>(p: &SpeechPaths, pid: &str, project: &'a SpeechProject, opts: &ExportOpts) -> Result<(Vec<&'a Block>, usize), String> {
    let (mut blocks, check) = export_selection(p, pid, project, opts.chapter.as_deref())?;
    // allow_unvoiced lets the done part export: a block with no usable take (not voiced, failed, or its take file
    // gone) is left out of the file and counted; "duration" (a take that is there but too long) is allow_duration's.
    let skip_unvoiced: std::collections::HashSet<String> = if opts.allow_unvoiced {
        check
            .iter()
            .filter(|x| x["state"] != "duration" && x["state"] != "modified")
            .filter_map(|x| x["block"].as_str().map(str::to_string))
            .collect()
    } else {
        std::collections::HashSet::new()
    };
    let problems: Vec<Value> = check
        .into_iter()
        .filter(|x| !(opts.allow_duration && x["state"] == "duration"))
        .filter(|x| !(opts.allow_unvoiced && x["state"] != "duration"))
        .collect();
    if !problems.is_empty() {
        return Err(t!("speech-export-not-ready", count = problems.len() as i64));
    }
    blocks.retain(|b| !skip_unvoiced.contains(&b.id));
    if blocks.is_empty() {
        return Err(t!("speech-export-empty"));
    }
    Ok((blocks, skip_unvoiced.len()))
}

/// Склеить проект в файл `exports/<имя>.<формат>`.
pub fn export(p: &SpeechPaths, pid: &str, opts: &ExportOpts, progress: &dyn Fn(Value)) -> Result<Value, String> {
    if !crate::audio::media::EXPORT_FORMATS.contains(&opts.format.as_str()) {
        return Err(t!("media-bad-format", format = opts.format.clone()));
    }
    let project = crate::speech::load(&p.workspace, pid)?;
    let (blocks, skipped) = export_blocks(p, pid, &project, opts)?;
    let dir = p.workspace.join(pid);
    let work = tempfile::Builder::new().prefix("export-").tempdir_in(&dir).map_err(|e| e.to_string())?;
    if opts.per_block {
        return export_clips(p, pid, &project, &blocks, opts, work.path(), progress);
    }
    let mut mix: Vec<f32> = Vec::new();
    let mut placer = Placer::new(&project, SR);
    let mut marks: Vec<Value> = Vec::new();
    let mut prev_audio: Option<(usize, Vec<f32>)> = None;
    let mut cues: Vec<(f64, f64, String, String)> = Vec::new();
    // each block's place in the file and the words recognition timed in its take, for synced text
    let mut timed: Vec<(f64, f64, String, String, Vec<(String, f64, f64)>)> = Vec::new();
    let chapter_of: std::collections::HashMap<&str, usize> = project.chapters.iter().enumerate().flat_map(|(ci, c)| c.blocks.iter().map(move |b| (b.id.as_str(), ci))).collect();
    let mut chapter_starts: Vec<(usize, f64)> = Vec::new();
    let mut prev_end: Option<usize> = None;
    // how each block was voiced, for the recipe written next to the file
    let mut made: Vec<(f64, Value)> = Vec::new();
    let mut stems: std::collections::BTreeMap<String, Vec<f32>> = std::collections::BTreeMap::new();
    let mut prev_speaker = String::new();
    for (i, b) in blocks.iter().enumerate() {
        progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-block", n = (i + 1) as i64, total = blocks.len() as i64), "pct": (i * 90 / blocks.len()) as i64 }));
        let Rendered { take, at, samples, words } = render_block(p, pid, work.path(), &mut placer, b)?;
        if let Some((prev_at, prev)) = prev_audio.as_ref().filter(|(pa, pv)| b.cut_previous && at < pa + pv.len()) {
            cut_tail(&mut mix, *prev_at, prev, at);
            if let Some(track) = stems.get_mut(&prev_speaker) {
                cut_tail(track, *prev_at, prev, at);
            }
            let cut = at as f64 / SR as f64;
            if let Some(m) = marks.last_mut() {
                m["end"] = json!(cut);
            }
            if let Some(c) = cues.last_mut() {
                c.1 = cut;
            }
            if let Some(t) = timed.last_mut() {
                t.1 = cut;
                retain_before(&mut t.4, at);
            }
            prev_end = Some(at);
        }
        marks.push(json!({ "block": b.id, "start": at as f64 / SR as f64, "end": (at + samples.len()) as f64 / SR as f64 }));
        if let Some(ci) = chapter_of.get(b.id.as_str()) {
            if chapter_starts.last().is_none_or(|(last, _)| last != ci) {
                chapter_starts.push((*ci, at as f64 / SR as f64));
            }
        }
        cues.push((at as f64 / SR as f64, (at + samples.len()) as f64 / SR as f64, b.speaker.clone(), crate::speech::text::visible(&b.text)));
        made.push((at as f64 / SR as f64, recipe_block(b, take)));
        timed.push((at as f64 / SR as f64, (at + samples.len()) as f64 / SR as f64, b.speaker.clone(), crate::speech::text::visible(&b.text), words));
        if mix.len() < at + samples.len() {
            mix.resize(at + samples.len(), 0.0);
        }
        if let Some(end) = prev_end.filter(|_| project.settings.breaths) {
            let gap = at.saturating_sub(end) as f64 / SR as f64;
            if (0.40..=1.80).contains(&gap) {
                let level = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt();
                let b = breath(SR, i, level);
                let margin = (0.04 * SR as f64) as usize;
                let b_at = at.saturating_sub(b.len() + margin).max(end + margin);
                for (k, s) in b.iter().enumerate().take(at.saturating_sub(b_at)) {
                    mix[b_at + k] += *s;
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
        for (k, s) in samples.iter().enumerate() {
            mix[at + k] += *s;
        }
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
            mix.resize(mix.len() + (SR as i64 * own.max(0) / 1000) as usize, 0.0);
        }
        prev_audio = Some((at, samples));
    }
    if !project.tracks.is_empty() && opts.chapter.is_none() {
        crate::speech::tracks::mix_in(&p.workspace, pid, &project, SR, &mut mix, work.path(), opts.stems.then_some(&mut stems))?;
    }
    progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-loudness"), "pct": 92 }));
    let unlevelled = opts.stems.then(|| mix.clone());
    let levelled = match loudness(&project.settings.loudness) {
        Some((i, tp, _)) => Some(crate::audio::loudness::level(&mut mix, SR, i, peak_for(&opts.format, tp), project.settings.loudness != "acx")?),
        None => None,
    };
    let acx = project.settings.loudness == "acx";
    if acx {
        let head = 0.8;
        crate::speech::acx::room_tone(&mut mix, SR, head, 2.0);
        chapter_starts.iter_mut().for_each(|c| c.1 += head);
        cues.iter_mut().for_each(|c| {
            c.0 += head;
            c.1 += head;
        });
        made.iter_mut().for_each(|m| m.0 += head);
        timed.iter_mut().for_each(|t| {
            t.0 += head;
            t.1 += head;
            t.4.iter_mut().for_each(|w| {
                w.1 += head;
                w.2 += head;
            });
        });
    } else if project.settings.room_tone {
        crate::speech::acx::room_tone(&mut mix, SR, 0.0, 0.0);
    }
    let acx_report = if acx { Some(crate::speech::acx::report(&mix, SR)?) } else { None };
    if let Some(before) = &unlevelled {
        let after = &mix[if acx { (0.8 * SR as f64) as usize } else { 0 }..];
        let head = mix.len() - after.len();
        let gains = gain_envelope(before, after);
        for track in stems.values_mut() {
            track.resize(before.len(), 0.0);
            track.iter_mut().zip(&gains).for_each(|(s, g)| *s *= g);
            track.splice(0..0, std::iter::repeat_n(0.0, head));
            track.resize(mix.len(), 0.0);
        }
    }
    let exports = dir.join("exports");
    std::fs::create_dir_all(&exports).map_err(|e| format!("{}: {e}", exports.display()))?;
    let base = file_stem(&project.name, opts.chapter.as_deref().and_then(|id| project.chapters.iter().find(|c| c.id == id)).map(|c| c.title.as_str()));
    let total = mix.len() as f64 / SR as f64;
    let chapters: Vec<(f64, f64, String)> = chapter_starts
        .iter()
        .enumerate()
        .map(|(k, (ci, a))| {
            let z = chapter_starts.get(k + 1).map(|n| n.1).unwrap_or(total);
            let title = project.chapters[*ci].title.trim();
            (*a, z, if title.is_empty() { t!("speech-chapter-n", n = (k + 1) as i64) } else { title.to_string() })
        })
        .collect();
    let cuts = match opts.part_minutes.filter(|m| *m > 0 && total > *m as f64 * 60.0) {
        _ if opts.per_chapter => chapters.iter().skip(1).map(|c| c.0).collect(),
        Some(m) => part_cuts(total, m as f64 * 60.0, &chapters.iter().map(|c| c.0).collect::<Vec<_>>(), &cues.iter().map(|c| c.0).collect::<Vec<_>>()),
        None => Vec::new(),
    };
    let bounds: Vec<(f64, f64)> = std::iter::once(0.0).chain(cuts.iter().copied()).zip(cuts.iter().copied().chain(std::iter::once(total))).collect();
    let voice = project.settings.voice.clone().unwrap_or_default();
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    if bounds.len() > 1 && !project.settings.export_name.is_empty() {
        let keys = name_keys(&project.settings.export_name, &EXPORT_NAME_KEYS)?;
        let numbered = keys.iter().any(|key| *key == "n" || sequence_width(key).is_some());
        if !numbered && !(opts.per_chapter && keys.contains(&"chapter")) {
            return Err(t!("speech-name-template-same", template = project.settings.export_name.clone(), count = bounds.len() as i64));
        }
    }
    let mut outputs = Vec::new();
    let mut tag_problems: Vec<String> = Vec::new();
    for (k, (a, z)) in bounds.iter().enumerate() {
        let chapter_title = (opts.per_chapter && bounds.len() > 1).then(|| chapters[k].2.clone());
        let name = match &chapter_title {
            _ if !project.settings.export_name.is_empty() => {
                let chapter = chapter_title.clone().or_else(|| chapters.iter().find(|c| c.0 >= *a - 1e-6).map(|c| c.2.clone())).unwrap_or_default();
                fill_name(&project.settings.export_name, &[("project", &project.name), ("chapter", &chapter), ("n", &format!("{:02}", k + 1)), ("date", &today)])
            }
            Some(title) => format!("{:02} {}", k + 1, file_stem(&project.name, Some(title))),
            None if bounds.len() > 1 => format!("{base} ({})", t!("speech-part-n", n = (k + 1) as i64)),
            None => base.clone(),
        };
        let within = |s: f64| s >= *a - 1e-6 && s < *z - 1e-6;
        let part_chapters: Vec<(f64, f64, String)> = chapters.iter().filter(|c| within(c.0)).map(|(s, e, t)| (s - a, e.min(*z) - a, t.clone())).collect();
        let part_cues: Vec<(f64, f64, String, String)> = cues.iter().filter(|c| within(c.0)).map(|(s, e, w, t)| (s - a, e - a, w.clone(), t.clone())).collect();
        let part_timed: Vec<(f64, f64, String, String, Vec<(String, f64, f64)>)> = timed
            .iter()
            .filter(|t| within(t.0))
            .map(|(s, e, w, t, words)| (s - a, e - a, w.clone(), t.clone(), words.iter().map(|(x, ws, we)| (x.clone(), ws - a, we - a)).collect()))
            .collect();
        let from = (a * SR as f64) as usize;
        let to = ((z * SR as f64) as usize).min(mix.len());
        let file = format!("{name}.{}", opts.format);
        let target = exports.join(&file);
        let meta = crate::audio::media::AudioMeta {
            title: match &chapter_title {
                Some(title) => title.clone(),
                None if bounds.len() > 1 => format!("{} ({})", project.name, t!("speech-part-n", n = (k + 1) as i64)),
                None => project.name.clone(),
            },
            artist: project.book.as_ref().map(|b| b.author.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| voice.clone()),
            album: project.book.as_ref().map(|b| b.title.clone()).unwrap_or_default(),
            comment: format!("Speech Studio · {}", crate::engines::get(&project.settings.engine).map(|e| e.name).unwrap_or("")),
            genre: if project.book.is_some() { "Audiobook".into() } else { String::new() },
            chapters: if part_chapters.len() > 1 { part_chapters.clone() } else { Vec::new() },
            cover: project.book.as_ref().and_then(|b| b.cover.as_ref()).map(|c| dir.join(c)),
            lyrics: lrc(&part_timed),
        };
        progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-encoding", n = (k + 1) as i64, total = bounds.len() as i64), "pct": 94 + (k * 5 / bounds.len()) as i64 }));
        // the file is made beside its place and takes it only when it is whole: a failed encoding leaves the file
        // exported before under this name as it was
        let unfinished = exports.join(format!("{name}.part.{}", opts.format));
        let encoded = (|| -> Result<(), String> {
            match opts.format.as_str() {
                // FLAC and MP3 as the music studios write them: libFLAC 24-bit and LAME from audio-post, tags by lofty
                "flac" | "mp3" if !(opts.format == "flac" && opts.quality.bits == Some(16)) => {
                    let fail = |e: String| format!("{}: {e}", target.display());
                    let mut file = std::fs::File::options().read(true).write(true).create(true).truncate(true).open(&unfinished).map_err(|e| fail(e.to_string()))?;
                    if opts.format == "mp3" {
                        let (rate, kbps) = if acx { (44_100, MP3_KBPS) } else { (opts.quality.rate.unwrap_or(48_000), opts.quality.kbps.unwrap_or(MP3_KBPS)) };
                        let mut sink = std::io::BufWriter::new(&mut file);
                        audio_post::encode::mp3_dual_mono(&mix[from..to], SR, rate, kbps, &mut sink).map_err(|e| fail(e.to_string()))?;
                        std::io::Write::flush(&mut sink).map_err(|e| fail(e.to_string()))
                    } else {
                        audio_post::encode::flac_dual_mono(&mix[from..to], SR, opts.quality.rate.unwrap_or(SR), &mut file).map_err(|e| fail(e.to_string()))
                    }
                }
                _ => {
                    let joined = work.path().join(format!("part-{k}.wav"));
                    crate::audio::wavio::write_mono_f32(&joined, &mix[from..to], SR)?;
                    crate::audio::media::encode_audio_meta(&joined, &unfinished, &opts.format, acx, &meta, &opts.quality)
                }
            }
        })();
        if let Err(e) = encoded.and_then(|()| {
            crate::jobs::check_cancelled()?;
            std::fs::rename(&unfinished, &target).map_err(|e| format!("{}: {e}", target.display()))
        }) {
            if unfinished.exists() {
                if let Err(gone) = std::fs::remove_file(&unfinished) {
                    tracing::error!("[ERROR] the unfinished export {} is left: {gone}", unfinished.display());
                }
            }
            return Err(e);
        }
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
        let chapter_list = (part_chapters.len() > 1).then(|| format!("{name}.chapters.txt"));
        if let Some(list) = &chapter_list {
            let text: String = part_chapters.iter().map(|(s, _, t)| format!("{}\t{t}\n", hms(*s))).collect();
            std::fs::write(exports.join(list), text).map_err(|e| format!("{list}: {e}"))?;
        }
        let subtitles = format!("{name}.srt");
        std::fs::write(exports.join(&subtitles), srt(&part_cues)).map_err(|e| format!("{subtitles}: {e}"))?;
        let rows: Vec<crate::listening::subtitles::Row> = part_cues.iter().map(|(a, z, who, text)| crate::listening::subtitles::Row { start: *a, end: *z, speaker: who.clone(), text: text.clone(), words: Vec::new() }).collect();
        let mut subtitle_files = vec![subtitles.clone()];
        for format in ["vtt", "ass"] {
            let text = crate::listening::subtitles::render_rows(&rows, format, &crate::listening::subtitles::Opts { speakers: true, times: true, rules: None, digits: false }).unwrap_or_default();
            let file = format!("{name}.{format}");
            std::fs::write(exports.join(&file), text).map_err(|e| format!("{file}: {e}"))?;
            subtitle_files.push(file);
        }
        let table = format!("{name}.csv");
        let rows: Vec<(&(f64, f64, String, String), &(f64, Value))> = cues.iter().zip(made.iter()).filter(|(c, _)| within(c.0)).collect();
        std::fs::write(exports.join(&table), lines_csv(&rows, &chapters, *a)?).map_err(|e| format!("{table}: {e}"))?;
        let lyrics = format!("{name}.lrc");
        std::fs::write(exports.join(&lyrics), lrc(&part_timed)).map_err(|e| format!("{lyrics}: {e}"))?;
        subtitle_files.push(lyrics);
        let recipe = format!("{file}.recipe.json");
        let body = json!({
            "made_with": format!("Speech Studio {}", crate::app::service::app_version()),
            "project": project.name,
            "file": file,
            "export": { "format": opts.format, "quality": opts.quality, "chapter": opts.chapter, "part": (bounds.len() > 1).then_some(k + 1), "parts": bounds.len() },
            "settings": project.settings,
            "blocks": made.iter().filter(|m| within(m.0)).map(|(s, m)| { let mut m = m.clone(); m["start"] = json!(s - a); m }).collect::<Vec<_>>(),
        });
        std::fs::write(exports.join(&recipe), serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?).map_err(|e| format!("{recipe}: {e}"))?;
        let timings = format!("{name}.timings.json");
        let timed_blocks = json!(part_timed.iter().map(|(s, e, who, text, words)| json!({ "start": s, "end": e, "speaker": who, "text": text, "words": words.iter().map(|(w, ws, we)| json!({ "word": w, "start": ws, "end": we })).collect::<Vec<_>>() })).collect::<Vec<_>>());
        let body = json!({ "file": file, "blocks": timed_blocks });
        std::fs::write(exports.join(&timings), serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?).map_err(|e| format!("{timings}: {e}"))?;
        let player = format!("{name}.player.html");
        std::fs::write(exports.join(&player), crate::speech::read_along::player_html(&project.name, &file, &timed_blocks)).map_err(|e| format!("{player}: {e}"))?;
        outputs.push(json!({ "file": file, "table": table, "subtitles": subtitles, "subtitle_files": subtitle_files, "timings": timings, "player": player, "recipe": recipe, "chapters": chapter_list, "path": target.to_string_lossy(), "duration": z - a }));
    }
    let stems_zip = if opts.stems && !stems.is_empty() {
        progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-stems", count = stems.len() as i64), "pct": 99 }));
        let zip_name = format!("{base} - {}.zip", t!("speech-by-speaker"));
        let path = exports.join(&zip_name);
        let file = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut zip = zip::ZipWriter::new(file);
        // FLAC is compressed already, and a track is mostly silence it squeezes well
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (k, (speaker, track)) in stems.iter().enumerate() {
            let bytes = audio_post::encode::flac(&audio_post::Stereo::new(track.clone(), track.clone(), SR)).map_err(|e| e.to_string())?;
            zip.start_file(format!("{:02} {}.flac", k + 1, file_stem(speaker, None)), options).map_err(|e| e.to_string())?;
            std::io::Write::write_all(&mut zip, &bytes).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
        Some(zip_name)
    } else {
        None
    };
    let mut built: Vec<String> = Vec::new();
    for out in &outputs {
        for key in ["file", "table", "timings", "player", "recipe", "chapters"] {
            built.extend(out[key].as_str().map(str::to_string));
        }
        built.extend(out["subtitle_files"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string));
    }
    built.extend(stems_zip.clone());
    let manifest = format!("{base}.sha256");
    std::fs::write(exports.join(&manifest), sha256_manifest(&exports, &built)?).map_err(|e| format!("{manifest}: {e}"))?;
    let first = outputs.first().cloned().unwrap_or(Value::Null);
    Ok(json!({ "manifest": manifest, "stems": stems_zip, "table": first["table"], "file": first["file"], "subtitles": first["subtitles"], "subtitle_files": first["subtitle_files"], "timings": first["timings"], "player": first["player"], "recipe": first["recipe"], "chapters": first["chapters"], "path": first["path"], "parts": if outputs.len() > 1 { Value::Array(outputs) } else { Value::Null }, "tag_problems": tag_problems, "acx": acx_report, "duration": total, "marks": marks, "skipped": skipped, "lufs_before": levelled.map(|l| l.before), "lufs": levelled.map(|l| l.after) }))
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
    let mut cuts = Vec::new();
    let mut start = 0.0;
    while total - start > limit {
        let inside = |marks: &[f64]| marks.iter().copied().filter(|m| *m > start + 1e-6 && *m <= start + limit).fold(None, |best: Option<f64>, m| Some(best.map_or(m, |b| b.max(m))));
        let cut = inside(chapters).or_else(|| inside(blocks)).or_else(|| blocks.iter().copied().find(|m| *m > start + 1e-6));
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
fn export_clips(p: &SpeechPaths, pid: &str, project: &SpeechProject, blocks: &[&Block], opts: &ExportOpts, work: &Path, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let base = file_stem(&project.name, None);
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let folder = p.workspace.join(pid).join("exports").join(&base);
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut files = Vec::new();
    let mut made = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-block", n = (i + 1) as i64, total = blocks.len() as i64), "pct": (i * 100 / blocks.len()) as i64 }));
        let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).ok_or_else(|| t!("speech-export-not-ready", count = 1))?;
        let wav = work.join(format!("{i}.wav"));
        crate::audio::media::extract_audio(&takes_dir(p, pid).join(&take.file), &wav, SR, 1)?;
        let (samples, _) = crate::audio::wavio::read_mono_f32(&wav)?;
        let samples = if project.settings.tidy_pauses {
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
        if let Some((target, tp, _)) = loudness(&project.settings.loudness) {
            crate::audio::loudness::level(&mut samples, SR, target, peak_for(&opts.format, tp), project.settings.loudness != "acx")?;
        }
        crate::audio::wavio::write_mono_f32(&wav, &samples, SR)?;
        let label = if b.note.trim().is_empty() { crate::speech::text::visible(&b.text).chars().take(40).collect::<String>() } else { b.note.trim_end_matches(".txt").to_string() };
        let stem = if project.settings.clip_name.is_empty() {
            format!("{:03} {}", i + 1, file_stem(&label, None))
        } else {
            let chapter = project.chapters.iter().find(|c| c.blocks.iter().any(|x| x.id == b.id)).map(|c| c.title.as_str()).unwrap_or_default();
            fill_name(&project.settings.clip_name, &[("project", &project.name), ("chapter", chapter), ("n", &format!("{:03}", i + 1)), ("date", &today), ("speaker", &b.speaker), ("text", &label), ("block", &b.id)])
        };
        if files.contains(&format!("{base}/{stem}.{}", opts.format)) {
            return Err(t!("speech-name-template-same", template = project.settings.clip_name.clone(), count = blocks.len() as i64));
        }
        let name = format!("{stem}.{}", opts.format);
        let meta = crate::audio::media::AudioMeta { title: crate::speech::text::visible(&b.text), artist: project.voice_of(b).unwrap_or_default(), album: project.name.clone(), ..Default::default() };
        crate::audio::media::encode_audio_meta(&wav, &folder.join(&name), &opts.format, project.settings.loudness == "acx", &meta, &opts.quality)?;
        let mut how = recipe_block(b, take);
        how["file"] = json!(name);
        made.push(how);
        files.push(format!("{base}/{name}"));
    }
    let body = json!({
        "made_with": format!("Speech Studio {}", crate::app::service::app_version()),
        "project": project.name,
        "export": { "format": opts.format, "quality": opts.quality, "chapter": opts.chapter, "per_block": true },
        "settings": project.settings,
        "blocks": made,
    });
    let recipe = folder.join("recipe.json");
    std::fs::write(&recipe, serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", recipe.display()))?;
    Ok(json!({ "files": files, "recipe": format!("{base}/recipe.json"), "folder": folder.to_string_lossy() }))
}

fn hms(t: f64) -> String {
    let s = t.max(0.0).round() as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn srt_time(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// Synced text in LRC: a line per block at its start, word by word (enhanced LRC `<mm:ss.xx>`) where its take was timed.
fn lrc(timed: &[(f64, f64, String, String, Vec<(String, f64, f64)>)]) -> String {
    let at = |s: f64| {
        let cs = (s.max(0.0) * 100.0).round() as u64;
        format!("{:02}:{:02}.{:02}", cs / 6000, cs / 100 % 60, cs % 100)
    };
    timed
        .iter()
        .map(|(a, _, _, text, words)| {
            if words.is_empty() {
                format!("[{}]{}", at(*a), text.replace('\n', " "))
            } else {
                format!("[{}]{}", at(*a), words.iter().map(|(w, s, _)| format!("<{}>{w}", at(*s))).collect::<Vec<_>>().join(" "))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn srt(cues: &[(f64, f64, String, String)]) -> String {
    let many = cues.iter().map(|c| &c.2).collect::<std::collections::BTreeSet<_>>().len() > 1;
    cues.iter()
        .enumerate()
        .map(|(i, (a, z, who, text))| {
            let next = cues.get(i + 1).map(|c| c.0);
            let z = match next {
                Some(n) if n < *z && *z - n <= SUBTITLE_OVERLAP_TRIM => n.max(*a),
                _ => *z,
            };
            let line = if many { format!("{who}: {text}") } else { text.clone() };
            format!("{}\n{} --> {}\n{line}\n", i + 1, srt_time(*a), srt_time(z))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Перекрытие соседних субтитров не длиннее этого — следствие сдвига реплики в паузу, а не перебивания: конец
/// предыдущей подрезается до начала следующей, чтобы плеер не показывал две строки.
const SUBTITLE_OVERLAP_TRIM: f64 = 0.5;

/// A file name by a template: each `{key}` takes its value, the result made safe for file systems as `file_stem`.
pub fn fill_name(template: &str, values: &[(&str, &str)]) -> String {
    let sequence = values.iter().find(|(key, _)| *key == "n")
        .and_then(|(_, value)| value.parse::<usize>().ok());
    let mut filled = String::new();
    let mut rest = template;
    while let Some((head, tail)) = rest.split_once('{') {
        let Some((key, next)) = tail.split_once('}') else { break };
        filled.push_str(head);
        if let Some((_, value)) = values.iter().find(|(name, _)| *name == key) {
            filled.push_str(value);
        } else if let Some((width, number)) = sequence_width(key).zip(sequence) {
            filled.push_str(&format!("{number:0width$}"));
        } else {
            filled.push('{');
            filled.push_str(key);
            filled.push('}');
        }
        rest = next;
    }
    filled.push_str(rest);
    file_stem(&filled, None)
}

/// Имя файла экспорта по проекту и главе: без символов, которых не любят файловые системы.
pub fn file_stem(project: &str, chapter: Option<&str>) -> String {
    let raw = match chapter.filter(|c| !c.trim().is_empty()) {
        Some(c) => format!("{project} - {c}"),
        None => project.to_string(),
    };
    let clean: String = raw.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { ' ' } else { c }).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = clean.chars().take(100).collect();
    if clean.trim().is_empty() { "speech".into() } else { clean.trim().trim_end_matches('.').to_string() }
}
