
#[cfg(test)]
mod tests {
    #[test]
    fn fragment_decodes_the_verified_copy_and_rejects_same_length_changes() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.wav");
        let original = crate::audio::wavio::encode_wav(&vec![0.2; 24000], 24000, 1);
        let other = crate::audio::wavio::encode_wav(&vec![0.4; 24000], 24000, 1);
        fs::write(&path, &original).unwrap();
        let source = CheckSource::capture(take_audio(&path).unwrap()).unwrap();
        let decoded = source.decode_private(|private| {
            assert_ne!(private, path);
            fs::write(&path, &other).unwrap();
            let heard = crate::audio::wavio::read_mono_f32(private)?;
            fs::write(&path, &original).unwrap();
            Ok(heard)
        }).unwrap();
        assert_eq!(decoded, crate::audio::wavio::read_mono_f32(&path).unwrap());
        fs::write(&path, &other).unwrap();
        assert!(source.decode_private::<()>(|_| panic!("replacement reached decoder")).is_err());
        fs::write(&path, &original).unwrap();
        assert!(source.decode_private(|private| {
            fs::write(&path, &other).unwrap();
            crate::audio::wavio::read_mono_f32(private)
        }).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        assert_eq!(fs::read(path).unwrap(), other);
    }

    #[test]
    fn fragment_writer_rejects_aba_and_removes_only_unclaimed_candidates() {
        use crate::audio::wavio;
        use std::fs;
        for action in ["aba", "delete", "late", "cancel", "reuse", "phrase"] {
            let root = tempfile::tempdir().unwrap();
            let p = SpeechPaths {
                repo_root: root.path().into(), workspace: root.path().join("workspace"),
                models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
            };
            let book = p.timed_recordings("book");
            let before = &book.chapters[0].blocks[0];
            let id = &before.id;
            let active = &before.takes[1];
            let reference = before.own_ref.as_ref().unwrap();
            let source = FragmentSource::timed(&p, "book", &book, before, &before.text, active.n,
                &active.file, &reference.file, &active.key, active.cut).unwrap();
            let dir = takes_dir(&p, "book");
            let old = dir.join(&active.file);
            let original = fs::read(&old).unwrap();
            let blocked = p.workspace.join("book/project.json.tmp");
            let reached = std::cell::Cell::new(false);
            let result = revoice_with(&p, "book", id, 4, 7, "dos", Some(&source), &|_| {},
                |project, one, _, _| {
                    let samples = (0..SR).map(|i| (i as f32 * 0.47).sin() * 0.25).collect();
                    Ok((samples, Value::Null, Take {
                        engine: engine_tag(&p, project, project.engine_of(one)), voice: format!("ref:{}", reference.file),
                        spoken_text: Some("dos".into()), ..Default::default()
                    }))
                },
                |private| {
                    assert_ne!(private, old);
                    assert_eq!(fs::read(private).unwrap(), original);
                    wavio::read_mono_f32(private).map(|r| r.0)
                },
                |samples, path| {
                    assert_ne!(path.parent().unwrap(), dir);
                    wavio::write_mono_f32(path, samples, SR)?;
                    match action {
                        "aba" => {
                            for text in ["Temporary.", &before.text] {
                                crate::speech::edit(&p.workspace, "book", |fresh| {
                                    fresh.block_mut(id).unwrap().text = text.to_owned();
                                })?;
                            }
                        }
                        "delete" => crate::speech::edit(&p.workspace, "book", |fresh| { fresh.chapters[0].blocks.remove(0); })?,
                        "late" => fs::create_dir(&blocked).unwrap(),
                        _ => {}
                    }
                    reached.set(true);
                    Ok(())
                },
                |n| {
                    assert!(matches!(action, "cancel" | "reuse" | "phrase"));
                    if action != "cancel" {
                        crate::speech::edit(&p.workspace, "book", |fresh| {
                            let b = fresh.block_mut(id).unwrap();
                            let candidate = b.takes.iter().find(|take| take.n == n).unwrap().clone();
                            if action == "reuse" {
                                fresh.chapters[0].blocks[1].takes.push(Take {
                                    n: 1, source: "ab".into(), file: candidate.file, duration: candidate.duration, ..Default::default()
                                });
                            } else {
                                b.text = "Later.".into();
                            }
                        })?;
                    }
                    Err(crate::jobs::CANCELLED.into())
                });
            assert!(reached.get() && result.is_err(), "{action}: {result:?}");
            if matches!(action, "cancel" | "reuse" | "phrase") {
                assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
            }
            if action == "late" {
                fs::remove_dir(&blocked).unwrap();
            }
            let saved = crate::speech::load(&p.workspace, "book").unwrap();
            if action == "delete" {
                assert!(!saved.blocks().any(|b| b.id == *id));
            } else {
                let mut expected = before.clone();
                if action == "phrase" {
                    expected.text = "Later.".into();
                }
                assert_eq!(saved.chapters[0].blocks[0], expected, "{action}");
            }
            assert_eq!(fs::read(&old).unwrap(), original);
            if action == "reuse" {
                let other = &saved.chapters[0].blocks[1].takes[0];
                assert!(dir.join(&other.file).is_file());
            }
            assert_eq!(fs::read_dir(&dir).unwrap().count(), if action == "reuse" { 3 } else { 2 });
        }
    }

    #[test]
    fn stress_response_must_match_the_requested_seed_and_have_clean_audio() {
        let mut response = tts_host::Synth {
            samples: vec![0.1; 2400], sr: SR as i32, seed: 9, temperature: 0.5, seconds: 1.0,
            defects: Vec::new(), flawed: None, reference_digest: None,
        };
        assert!(stress_pcm(&mut response, 10).is_err());
        response.flawed = Some("cut");
        assert!(stress_pcm(&mut response, 9).is_err());
        response.flawed = None;
        response.samples[0] = f32::NAN;
        assert!(stress_pcm(&mut response, 9).is_err());
        response.samples[0] = 0.1;
        assert_eq!(stress_pcm(&mut response, 9).unwrap().len(), 2400);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn ordinary_drama_bind_after_rejected_probe_uses_plain_admission() {
        use crate::engines::{drama_abi, models::DRAMA_TTS};
        use crate::jobs::{JobKind, JobMeta, JobQueue};

        let temp = tempfile::tempdir().unwrap();
        let (paths, _, _) = manual_choice_tests::fixture(temp.path());
        let models = paths.models_root.clone();
        let queue = JobQueue::new();
        let (_, probe) = queue.enqueue_awaitable(JobMeta::probe(None), Box::new(move |_| {
            let mode = drama_abi::Mode { ru_ipa_compat: Some(false), zh_pinyin: false };
            let before = drama_abi::NATIVE_LOADS.get();
            let error = tts_host::drama_with_mode(&models, mode).err().unwrap();
            assert_eq!(error, "drama_runtime_unverified");
            assert_eq!(drama_abi::NATIVE_LOADS.get(), before);
            Ok(Value::Null)
        })).await.unwrap();
        probe.await.unwrap().unwrap();

        let (_, ordinary) = queue.enqueue_awaitable(JobMeta::new(JobKind::Synth, None), Box::new(move |_| {
            let mut book = sp::from_lines("Book", "Hello.", "Narrator");
            book.settings.engine = DRAMA_TTS.into();
            let block = book.blocks().next().unwrap();
            let selected = JobSnapshot::capture(&paths, &book, block, &mut VoxInputs::default())?.unwrap();
            let JobSnapshot::Host(host) = selected else { panic!("expected Drama host") };
            let before = drama_abi::NATIVE_LOADS.get();
            let error = host.bind(&paths.repo_root, DRAMA_TTS, None).err().unwrap();
            assert_eq!(error, t!("render-drama-missing"));
            assert_eq!(drama_abi::NATIVE_LOADS.get(), before);
            Ok(Value::Null)
        })).await.unwrap();
        ordinary.await.unwrap().unwrap();
    }

    #[test]
    fn seed_base_drives_cached_keys_and_confirmed_next_attempt() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = manual_choice_tests::fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        project.settings.params.seed = 19;
        let key = |project: &SpeechProject| {
            let b = &project.chapters[0].blocks[0];
            let cached = keys_cached(&p, project);
            let render = block_identity(&p, project, b).unwrap().into_render();
            assert_eq!(cached["line"], render);
            render
        };
        let max = tts_host::SEED_RANGE - 1;
        for (mode, base, seed) in [("inc", max - 1, 0), ("dec", 1, max)] {
            let b = project.block_mut("line").unwrap();
            b.params = Some(tts_host::Params { seed_mode: mode.into(), seed: 7, ..Default::default() });
            b.seed_override = Some(Some(base));
            let original = key(&project);
            let view = sp::with_status(&project, &keys_cached(&p, &project));
            assert_eq!(view["status"]["line"]["next_seed"], json!({
                "base": base, "mode": mode, "take": 3, "seed": seed
            }));
            project.settings.params.seed = base;
            assert_eq!(key(&project), original);
            project.block_mut("line").unwrap().seed_override = Some(Some(0));
            assert_ne!(key(&project), original);
            project.block_mut("line").unwrap().seed_override = Some(None);
            assert_eq!(key(&project), original);
            project.settings.params.seed = 17;
            assert_ne!(key(&project), original);
            project.block_mut("line").unwrap().seed_override = None;
            let legacy = key(&project);
            project.block_mut("line").unwrap().seed_override = Some(Some(7));
            assert_eq!(key(&project), legacy);
        }
        project.block_mut("line").unwrap().params.as_mut().unwrap().seed_mode = "random".into();
        let random = key(&project);
        project.block_mut("line").unwrap().seed_override = Some(Some(0));
        assert_eq!(key(&project), random);
        let view = sp::with_status(&project, &keys_cached(&p, &project));
        assert!(view["status"]["line"].get("next_seed").is_none());
        project.block_mut("line").unwrap().engine = Some("google".into());
        let b = &project.chapters[0].blocks[0];
        assert!(block_identity(&p, &project, b).unwrap_err().contains("seed_override"));
        assert!(keys_cached(&p, &project)["line"].starts_with('!'));
    }

    #[test]
    fn retry_uses_the_admitted_base_and_persists_the_host_seed() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = manual_choice_tests::fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.settings.auto_stress = false;
            project.settings.params.seed = 1;
            let b = project.block_mut("line").unwrap();
            b.params = Some(tts_host::Params { seed_mode: "dec".into(), seed: 77, ..Default::default() });
            b.seed_override = Some(None);
            b.takes[0].seed = 1234;
        }).unwrap();
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        let key = block_identity(&p, &project, b).unwrap().into_render();
        let mut series = BTreeMap::from([(b.id.clone(), RenderSeries {
            block: b.clone(), key: key.clone(), higgs: plan_higgs(&p, &project, b),
        })]);
        let render = |mode: &'static str, seed: u64, actual: u64, spoken: Option<&'static str>| {
            let (p, pid, project) = (p.clone(), pid.clone(), project.clone());
            render_snapshot_tests::RENDER.set(Some(Box::new(move |selected, n| {
                let b = &project.chapters[0].blocks[0];
                let snapshot = JobSnapshot::Host(selected.clone());
                let mut phrases = 0;
                let (samples, ignored, take, _) = synth_local_using(
                    &p, &pid, &project, b, n, &[], spoken, Some(&snapshot),
                    |_| Ok(()), |_, _| panic!("no reference"), |_, req, _| {
                        assert_eq!((req.params.seed_mode.as_str(), req.params.seed), (mode, seed));
                        phrases += 1;
                        Ok(tts_host::Synth {
                            samples: vec![0.1; 4800], sr: SR as i32,
                            seed: if phrases == 1 { actual } else { 42 }, temperature: 1.0,
                            seconds: 0.2, defects: Vec::new(), flawed: None, reference_digest: None,
                        })
                    }, |_, _| Ok(selected.tag()), |samples| fit_to_cue(&project, b, samples),
                )?;
                if spoken.is_some() {
                    assert_eq!(phrases, 2);
                    assert_eq!(take.seed, 0, "a later phrase must not replace a real zero seed");
                }
                Ok((samples, ignored, take))
            })));
        };
        render("dec", tts_host::SEED_RANGE - 1, 33, None);
        let again = retry_failed_series(&project, &scope, &[b.id.clone()], &mut series, |id, series| {
            render_series(&p, &pid, id, 1, "retry", &|_| {}, Some(&scope), series)
        }).unwrap();
        assert_eq!(again.made["line"], [3]);
        let repeat = Scope { seed: Some(0), ..scope.clone() };
        let _repeat = ScopedSeed::enter(&repeat);
        render("fixed", 0, 0, Some("[pause 50ms] First. [pause 50ms] Second."));
        assert_eq!(voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(&repeat)).unwrap(), [4]);
        let saved = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = &saved.chapters[0].blocks[0];
        assert_eq!(block.takes[..2], b.takes);
        assert_eq!((block.takes[2].source.as_str(), block.takes[2].seed), ("retry", 33));
        assert_eq!(block.takes[2].key, key);
        assert_eq!(block.takes[3].seed, 0);
        assert_eq!(block.seed_override, Some(None));
    }

    #[test]
    fn concurrent_seed_edit_discards_a_retry_before_publication() {
        use std::{cell::Cell, rc::Rc};
        for change_project in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, scope) = manual_choice_tests::fixture(root.path());
            crate::speech::edit(&p.workspace, &pid, |project| {
                project.settings.params.seed = 12;
                let b = project.block_mut("line").unwrap();
                b.params = Some(tts_host::Params { seed_mode: "inc".into(), ..Default::default() });
                b.seed_override = Some(None);
            }).unwrap();
            let before = crate::speech::load(&p.workspace, &pid).unwrap();
            let calls = Rc::new(Cell::new(0));
            let (workspace, id) = (p.workspace.clone(), pid.clone());
            manual_choice_tests::mock_render(&calls, move || {
                crate::speech::edit(&workspace, &id, |project| {
                    if change_project {
                        project.settings.params.seed = 13;
                    } else {
                        project.block_mut("line").unwrap().seed_override = Some(Some(12));
                    }
                }).unwrap();
            });
            let made = voice_block_in_scope(&p, &pid, "line", 1, "retry", &|_| {}, Some(&scope)).unwrap();
            assert_eq!(calls.get(), 1);
            assert!(made.is_empty());
            let saved = crate::speech::load(&p.workspace, &pid).unwrap();
            let b = &saved.chapters[0].blocks[0];
            assert_eq!(b.active, Some(1));
            assert_eq!(b.takes, before.chapters[0].blocks[0].takes);
            assert_eq!(saved.settings.params.seed, if change_project { 13 } else { 12 });
            assert_eq!(b.seed_override, if change_project { Some(None) } else { Some(Some(12)) });
        }
    }

    #[test]
    fn admitted_voice_reaches_phrases_and_rejects_changed_generation() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("ws"),
            models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
        };
        let dir = &p.voices_dir;
        fs::create_dir(dir).unwrap();
        let audio = dir.join("Anna.wav");
        let replace = |frequency: f32| {
            let samples: Vec<_> = (0..16000).map(|i| (i as f32 * frequency).sin() * 0.3).collect();
            crate::audio::wavio::write_mono_f32(&audio, &samples, 16000).unwrap();
            fs::File::options().write(true).open(&audio).unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1700000000)).unwrap();
        };
        let mut book = sp::from_lines("Test", "Hello.", "Narrator");
        book.settings.engine = crate::engines::models::DRAMA_TTS.into();
        book.settings.voice = Some("Anna".into());
        book.settings.auto_stress = false;
        let b = book.blocks().next().unwrap();
        let key = || keys_cached(&p, &book)[&b.id].clone();
        let missing = key();
        let mut own = book.clone();
        own.chapters[0].blocks[0].own_ref = Some(sp::OwnRef {
            file: "local.wav".into(), text: "Local.".into(), whole: true,
        });
        let own_key = keys(&p, &own);
        replace(0.05);
        fs::copy(&audio, dir.join("Parent.wav")).unwrap();
        crate::voices::write_card(dir, "Anna", &crate::voices::VoiceCard {
            variant_of: "Parent".into(), ..Default::default()
        }).unwrap();
        crate::voices::write_transcript(dir, "Anna", "Sample.").unwrap();
        let first = key();
        assert_ne!(first, missing);
        crate::voices::write_words(dir, "Anna", &[crate::voices::ref_pick::Word {
            word: "Sample.".into(), start: 0.1, end: 0.8,
        }]).unwrap();
        let timed = key();
        assert_ne!(first, timed);
        crate::voices::write_transcript(dir, "Parent", "Changed.").unwrap();
        let parent = key();
        assert_ne!(timed, parent);
        let mut batch = KeyBatch::new(&p, &book).unwrap();
        assert_eq!(batch.key(b, None), parent);
        let before = batch.render_generation(b).unwrap().unwrap();
        replace(0.08);
        assert!(before.render(dir, "Anna", 12.0, 1).is_err());
        assert_ne!(key(), parent);
        let pid = sp::new_id();
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let mut batch = KeyBatch::new(&p, &book).unwrap();
        let admitted = batch.key(b, None);
        let voice = batch.render_generation(b).unwrap().unwrap();
        let reopened = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(keys(&p, &reopened)[&b.id], admitted);
        let mut called = false;
        let result = synth_using_bound(&p, &pid, &book, b, 1, &[], None, None, Some(&voice),
            |_| Ok(()), |_, _| panic!("unexpected conversion"), |_, req, _| {
                assert_eq!(req.ref_text, Some("Sample."));
                let (samples, _) = crate::audio::wavio::read_mono_f32(req.ref_wav.unwrap())?;
                assert!((samples[8000] - (8000.0_f32 * 0.08).sin() * 0.3).abs() < 0.001);
                assert!(!called, "a changed recording cannot enter a fit retry");
                called = true;
                Ok(tts_host::Synth {
                    samples, sr: 16000, seed: 1, temperature: 1.0, seconds: 0.1,
                    defects: Vec::new(), flawed: None, reference_digest: None,
                })
            }, |_, _| panic!("unbound engine"), |samples| {
                let mut fitted = fit_to_cue(&book, b, samples)?;
                fitted.over = true;
                replace(0.11);
                Ok(fitted)
            });
        assert!(called, "{:?}", result.err());
        assert!(result.is_err());
        assert!(voice.publication(dir).is_err());
        assert_ne!(key(), admitted);
        assert_eq!(keys(&p, &own), own_key);
    }


    #[test]
    fn a_long_book_is_cut_at_chapters_then_blocks() {
        // 3 h book, chapters at 0, 50, 100, 150 min; parts of at most 2 h cut at the 100 min chapter
        let ch = [0.0, 3000.0, 6000.0, 9000.0];
        let blocks: Vec<f64> = (0..108).map(|k| k as f64 * 100.0).collect();
        assert_eq!(part_cuts(10800.0, 7200.0, &ch, &blocks), vec![6000.0]);
        // no chapters: the last block start within the limit
        assert_eq!(part_cuts(10800.0, 7200.0, &[], &blocks), vec![7200.0]);
        // short enough: one part
        assert!(part_cuts(3000.0, 7200.0, &ch, &blocks).is_empty());
    }

    #[test]
    fn synced_text_is_lrc_with_words_where_timed() {
        let timed = vec![
            (1.5, 3.0, "A".to_string(), "Привет мир".to_string(), vec![("Привет".to_string(), 1.5, 2.0), ("мир".to_string(), 2.1, 2.6)]),
            (65.25, 67.0, "B".to_string(), "Без слов".to_string(), Vec::new()),
        ];
        assert_eq!(lrc(&timed), "[00:01.50]<00:01.50>Привет <00:02.10>мир\n[01:05.25]Без слов");
    }

    use super::*;

    #[test]
    fn a_short_overlap_is_trimmed_and_an_interruption_stays() {
        let cue = |a: f64, z: f64, who: &str| (a, z, who.to_string(), "x".to_string());
        let out = srt(&[cue(0.0, 3.0, "A"), cue(2.88, 5.0, "A"), cue(4.0, 6.0, "B")]);
        assert!(out.contains("00:00:00,000 --> 00:00:02,880"), "{out}");
        assert!(out.contains("00:00:02,880 --> 00:00:05,000"), "a second of overlap is an interruption: {out}");
        assert!((peak_for("mp3", -1.0) + 2.0).abs() < 1e-9 && (peak_for("flac", -1.0) + 1.0).abs() < 1e-9);
    }

    #[test]
    fn export_names_drop_what_file_systems_refuse() {
        assert_eq!(file_stem("Глава: 1/2?", None), "Глава 1 2");
        assert_eq!(file_stem("Книга", Some("Пролог")), "Книга - Пролог");
        assert_eq!(file_stem("  ", None), "speech");
    }

    #[test]
    fn speakers_tracks_take_the_mixs_gain_sample_by_sample_and_add_up_to_it() {
        let a: Vec<f32> = (0..2400).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let b: Vec<f32> = (0..2400).map(|i| if i > 1200 { (i as f32 * 0.11).sin() * 0.5 } else { 0.0 }).collect();
        let before: Vec<f32> = a.iter().zip(&b).map(|(x, y)| x + y).collect();
        let mut after = before.clone();
        after.iter_mut().enumerate().for_each(|(n, s)| *s *= if n < 1500 { 2.0 } else { 0.5 });
        let g = gain_envelope(&before, &after);
        for n in 0..before.len() {
            let sum = a[n] * g[n] + b[n] * g[n];
            assert!((sum - after[n]).abs() < 1e-4, "{n}: {sum} {}", after[n]);
        }
    }

    #[test]
    fn the_lines_table_quotes_what_needs_it_and_times_lines_within_the_part() {
        let cues = [(61.5, 63.25, "Анна".to_string(), "Да, \"конечно\", приходи".to_string()), (64.0, 65.0, "Олег".to_string(), "Иду".to_string())];
        let made = [(61.5, json!({ "block": "b1", "take": 2, "engine": "higgs", "voice": "anna" })), (64.0, json!({ "block": "b2", "take": 1, "engine": "higgs", "voice": "" }))];
        let rows: Vec<_> = cues.iter().zip(made.iter()).collect();
        let chapters = [(0.0, 62.0, "Глава 1".to_string()), (62.0, 70.0, "Глава 2".to_string())];
        let bytes = lines_csv(&rows, &chapters, 60.0).unwrap();
        assert!(bytes.starts_with(b"\xEF\xBB\xBF"));
        let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "n,start,end,chapter,speaker,text,take,engine,voice,block");
        assert_eq!(lines[1], r#"1,00:00:01.500,00:00:03.250,Глава 1,Анна,"Да, ""конечно"", приходи",2,higgs,anna,b1"#);
        assert_eq!(lines[2], "2,00:00:04.000,00:00:05.000,Глава 2,Олег,Иду,1,higgs,,b2");
    }

    #[test]
    fn a_name_template_takes_its_keys_and_refuses_what_it_cannot_name() {
        assert_eq!(name_keys("{n} {project} - {chapter}", &EXPORT_NAME_KEYS).unwrap(), vec!["n", "project", "chapter"]);
        assert!(name_keys("{speaker}", &EXPORT_NAME_KEYS).unwrap_err().contains("{speaker}"));
        assert!(name_keys("{n", &EXPORT_NAME_KEYS).is_err());
        assert!(name_keys("{speaker}_{n}", &crate::speech::naming::CLIP_NAME_KEYS).is_ok());
        assert_eq!(fill_name("{n}. {project}: {chapter}", &[("n", "02"), ("project", "Книга"), ("chapter", "Глава/2?")]), "02. Книга Глава 2");
    }

    #[test]
    fn an_approved_block_exports_although_its_text_changed_since() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let block = Block { id: "a".into(), speaker: "A".into(), text: "Текст.".into(), ..Default::default() };
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![block] }];
        let dir = takes_dir(&p, "pid");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a-1.flac"), b"flac!").unwrap();
        // The take was made for other text: its key is not the key of the text as it is now.
        project.chapters[0].blocks[0].takes.push(Take { n: 1, file: "a-1.flac".into(), key: "old-key".into(), bytes: 5, ..Default::default() });
        project.chapters[0].blocks[0].active = Some(1);
        assert_eq!(export_check(&p, "pid", &project)[0]["state"], "stale", "a changed text would be voiced again");
        project.chapters[0].blocks[0].review = "approved".into();
        assert!(export_check(&p, "pid", &project).is_empty(), "the take the person approved is exported whatever the text became");
    }

    #[test]
    fn a_saved_project_reuses_the_keys_of_the_blocks_that_did_not_change() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "First paragraph.\n\nSecond paragraph.", "Narrator");
        let first = project.chapters[0].blocks[0].id.clone();
        let second = project.chapters[0].blocks[1].id.clone();
        let before = keys_cached(&p, &project);
        project.chapters[0].blocks[1].text = "Second paragraph, changed.".into();
        let after = keys_cached(&p, &project);
        assert_eq!(after[&first], before[&first], "an untouched block keeps its key");
        assert_ne!(after[&second], before[&second], "the changed block is counted anew");
        project.settings.params.temperature = 0.7;
        let settings_changed = keys_cached(&p, &project);
        assert_ne!(settings_changed[&first], before[&first], "a changed setting reaches every block");
        project.dictionary.push(crate::text::pron_dict::Entry { id: "first".into(), find: "First".into(), say: "First!".into(), ..Default::default() });
        let dict_changed = keys_cached(&p, &project);
        assert_ne!(dict_changed[&first], settings_changed[&first], "a changed dictionary reaches the blocks it speaks in");
    }

    #[test]
    fn a_leading_space_counts_again_though_the_trimmed_text_does_not() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "cot", "Narrator");
        project.dictionary.push(crate::text::pron_dict::Entry { id: "cot".into(), kind: "regex".into(), find: "^cot$".into(), say: "cat".into(), ..Default::default() });
        let block = project.chapters[0].blocks[0].id.clone();
        let before = keys_cached(&p, &project);
        // Preparation anchors the rule to the raw text, where the leading space breaks the match; the key alone hashes
        // the trimmed text and would reuse the prepared take of the block without the space.
        project.chapters[0].blocks[0].text = " cot".into();
        assert_eq!(project.chapters[0].blocks[0].text.trim(), "cot", "the key sees no change in the trimmed text");
        let after = keys_cached(&p, &project);
        assert_ne!(after[&block], before[&block], "the raw text preparation reads is part of the cache comparison");
    }

    #[test]
    fn the_key_cache_follows_the_installed_stress_model() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "Привет, замок.", "Narrator");
        project.settings.lang = "ru".into();
        project.settings.engine = crate::engines::qwen_tts::ENGINE_STRESS.into();
        let block = project.chapters[0].blocks[0].id.clone();
        let tiny = keys_cached(&p, &project);
        // RUAccent switches to big_poetry once it is installed; active.json does not change, the prepared text does.
        let big = p.models_root.join("ruaccent/nn/nn_omograph/big_poetry");
        std::fs::create_dir_all(&big).unwrap();
        std::fs::write(big.join("model.onnx"), b"").unwrap();
        std::fs::write(big.join("tokenizer.json"), b"").unwrap();
        let big_poetry = keys_cached(&p, &project);
        assert_ne!(big_poetry[&block], tiny[&block], "the stress model that preparation used is part of the key");
    }

    /// A block explicitly read in another language is not stressed even in a Russian project: automatic stress must not
    /// enter its key, or a take voiced without stress would be invalidated as though stress had shaped it.
    #[test]
    fn auto_stress_in_the_key_follows_the_blocks_own_language() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "Привет, замок.", "Narrator");
        project.settings.lang = "ru".into();
        project.settings.engine = crate::engines::qwen_tts::ENGINE_STRESS.into();
        project.settings.auto_stress = true;
        project.chapters[0].blocks[0].lang = "en".into();
        let block = project.chapters[0].blocks[0].id.clone();
        let stressed = keys(&p, &project);
        project.settings.auto_stress = false;
        let unstressed = keys(&p, &project);
        assert_eq!(stressed[&block], unstressed[&block], "stress is off for a block read in English");
        project.chapters[0].blocks[0].lang.clear();
        let russian = keys(&p, &project);
        project.settings.auto_stress = true;
        assert_ne!(keys(&p, &project)[&block], russian[&block], "the same text in the project's Russian is stressed");
    }

    /// The key a corrected text is written under is the key `keys` computes once the block holds that text: a kept
    /// recording or fragment is not born stale when the correction crosses the stress boundary.
    #[test]
    fn a_text_key_matches_the_blocks_key_once_it_holds_that_text() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "Hello world.", "Narrator");
        project.settings.lang = "auto".into();
        project.settings.engine = crate::engines::qwen_tts::ENGINE_STRESS.into();
        project.settings.auto_stress = true;
        let block = project.chapters[0].blocks[0].clone();
        let corrected = "Привет, мир.";
        let written = key_for_text(&p, &project, &block, corrected);
        project.chapters[0].blocks[0].text = corrected.into();
        assert_eq!(written, keys(&p, &project)[&block.id]);
    }

    #[test]
    fn the_key_cache_forgets_the_project_read_longest_ago_not_the_one_just_read() {
        fn ids(cache: &[(String, KeyCache)]) -> Vec<&str> {
            cache.iter().map(|(id, _)| id.as_str()).collect()
        }
        let entry = KeyCache::default;
        let mut cache: Vec<(String, KeyCache)> = Vec::new();
        for n in 0..5 {
            remember_keys(&mut cache, format!("book-{n}"), entry());
        }
        assert_eq!(ids(&cache), ["book-1", "book-2", "book-3", "book-4"], "the fifth project pushes out the one read first, and keeps its own keys");
        remember_keys(&mut cache, "book-1".into(), entry());
        assert_eq!(ids(&cache), ["book-2", "book-3", "book-4", "book-1"], "a project read again becomes the newest answer");
    }

    #[test]
    fn resampling_keeps_the_length_in_time() {
        let x = vec![0.5f32; 48_000];
        assert_eq!(resample_to(x.clone(), 48_000).len(), 24_000);
        assert_eq!(resample_to(x, 24_000).len(), 48_000);
    }

    #[test]
    fn export_check_names_a_changed_take_file_and_a_take_too_long_for_its_cue() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let block = |id: &str| Block { id: id.into(), speaker: "A".into(), text: "Текст.".into(), ..Default::default() };
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![block("a"), block("b"), block("c"), block("d")] }];
        let keys = keys(&p, &project);
        let dir = takes_dir(&p, "pid");
        std::fs::create_dir_all(&dir).unwrap();
        for (i, b) in project.chapters[0].blocks.iter_mut().enumerate() {
            let file = format!("{}-1.flac", b.id);
            std::fs::write(dir.join(&file), b"flac!").unwrap();
            let bytes = match i { 1 => 9, 3 => 0, _ => 5 };
            b.takes.push(Take { n: 1, file, key: keys[&b.id].clone(), bytes, fit_over: i == 2, ..Default::default() });
            b.active = Some(1);
        }
        let states: Vec<(String, String)> = export_check(&p, "pid", &project).iter().map(|x| (x["block"].as_str().unwrap().to_string(), x["state"].as_str().unwrap().to_string())).collect();
        assert_eq!(states, vec![("b".to_string(), "modified".to_string()), ("c".to_string(), "duration".to_string())], "a take of an old project has no size and is not compared");
        std::fs::remove_file(dir.join("a-1.flac")).unwrap();
        assert_eq!(export_check(&p, "pid", &project)[0]["state"], "missing");
    }

    /// A whole book exported as the window exports it with «skip the unvoiced»: `BOOK` — the book's file, `BOOK_WORK` —
    /// an empty folder for its project, cut into blocks as 0.3.5 cut it (scene breaks are blocks); every hundredth
    /// block is left unvoiced, every other block with words gets a take as long as its text read at `BOOK_CHARS_PER_SEC` letters a second (14), times `BOOK_SCALE` (1).
    /// `BOOK_FORMAT` — the export's format (mp3), `BOOK_CHAPTERS` — only the book's first chapters.
    #[test]
    #[ignore]
    fn a_whole_book_exports_with_its_unvoiced_blocks_skipped() {
        let book = std::env::var("BOOK").expect("BOOK");
        let work = PathBuf::from(std::env::var("BOOK_WORK").expect("BOOK_WORK"));
        let rate: f64 = std::env::var("BOOK_CHARS_PER_SEC").ok().and_then(|s| s.parse().ok()).unwrap_or(14.0);
        let scale: f64 = std::env::var("BOOK_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0);
        let format = std::env::var("BOOK_FORMAT").unwrap_or_else(|_| "mp3".into());
        let p = SpeechPaths { repo_root: work.clone(), workspace: work.join("ws"), voices_dir: work.join("voices"), models_root: work.join("models") };
        let parsed = crate::speech::book_import::parse(&book, &std::fs::read(&book).unwrap()).unwrap();
        let mut project = SpeechProject { name: parsed.title.clone(), ..Default::default() };
        let chapters: usize = std::env::var("BOOK_CHAPTERS").ok().and_then(|s| s.parse().ok()).unwrap_or(usize::MAX);
        for c in parsed.chapters.iter().take(chapters) {
            let blocks = sp::split_text_lines(&c.text, "n", None).into_iter().map(|(speaker, text)| Block { id: sp::new_id(), speaker, text, ..Default::default() }).collect();
            project.chapters.push(sp::Chapter { id: sp::new_id(), title: c.title.clone(), blocks });
        }
        let pid = sp::new_id();
        let keys = keys(&p, &project);
        let dir = takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        let (mut voiced, mut left, mut audio) = (0, 0, 0.0);
        for b in project.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()) {
            if crate::audio::qc::normalize(&b.text).is_empty() || (voiced + left) % 100 == 99 {
                left += 1;
                continue;
            }
            let secs = (b.text.chars().filter(|c| c.is_alphanumeric()).count() as f64 / rate * scale).max(0.2);
            let tone: Vec<f32> = (0..(secs * SR as f64) as usize).map(|i| 0.1 * (i as f32 * 0.05).sin()).collect();
            let file = format!("{}-1.flac", b.id);
            crate::audio::wavio::write_mono_f32(&dir.join(&file), &tone, SR).unwrap();
            let bytes = std::fs::metadata(dir.join(&file)).unwrap().len();
            b.takes.push(Take { n: 1, file, key: keys[&b.id].clone(), bytes, duration: secs, ..Default::default() });
            b.active = Some(1);
            voiced += 1;
            audio += secs;
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let states: std::collections::BTreeMap<String, usize> = export_check(&p, &pid, &project).iter().fold(Default::default(), |mut m, x| {
            *m.entry(x["state"].as_str().unwrap_or_default().to_string()).or_default() += 1;
            m
        });
        eprintln!("blocks voiced {voiced}, left as imported {left}, takes {:.2} h; export check: {states:?}", audio / 3600.0);
        let opts = ExportOpts { format, chapter: None, per_block: false, part_minutes: None, per_chapter: false, stems: false, allow_duration: false, allow_unvoiced: true, quality: Default::default() };
        let started = std::time::Instant::now();
        let made = export(&p, &pid, &opts, &|_| {}).unwrap();
        eprintln!("exported in {:.0} s: skipped {}, duration {}, file {}", started.elapsed().as_secs_f64(), made["skipped"], made["duration"], made["file"]);
    }

    /// A take the voicing guard kept with a defect (every attempt had one) is marked with it whatever the project
    /// checks: with no checks on, and after a check that did not raise it.
    #[test]
    fn a_take_kept_with_a_defect_is_marked_for_a_person_to_listen() {
        assert_eq!(marked(None, &[]), None);
        let alone = marked(None, &["runaway".to_string()]).expect("marked with no checks on");
        assert_eq!(alone.issues, ["runaway"]);
        assert!(!alone.ok());
        let clean = crate::audio::qc::Check { passed: true, ..Default::default() };
        assert_eq!(marked(Some(clean), &["clipping".to_string()]).unwrap().issues, ["clipping"]);
        let raised = crate::audio::qc::Check { passed: true, issues: vec!["clipping".into()], ..Default::default() };
        assert_eq!(marked(Some(raised), &["clipping".to_string()]).unwrap().issues, ["clipping"], "named once");
    }

    /// Blocks with no voice for an engine that speaks only library voices are named before voicing starts, with what to
    /// do when the library has no voice; a scene break with nothing to say is not one of them.
    #[test]
    fn blocks_without_a_voice_are_told_before_voicing_with_the_step_to_take() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        std::fs::create_dir_all(&p.voices_dir).unwrap();
        let mut project = sp::from_text("Книга", "Первая фраза.\n\n* * *\n\nВторая фраза.", "n");
        project.chapters[0].blocks.push(Block { id: sp::new_id(), speaker: "n".into(), text: "* * *".into(), ..Default::default() });
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        let all = wanted(&project, &Scope::default());
        let empty = no_voice(&p, &project, &all).expect("no voice");
        assert!(empty.contains("1 «") && empty.contains("2 «") && !empty.contains("3 «"), "{empty}");
        std::fs::write(p.voices_dir.join("Vera.wav"), b"RIFF").unwrap();
        let some = no_voice(&p, &project, &all).unwrap();
        assert!(some.contains("1 «") && some.contains("2 «"), "{some}");
        assert_ne!(some, empty, "with a voice in the library the step is to choose it, not to add one");
        project.settings.voice = Some("Vera".into());
        assert_eq!(no_voice(&p, &project, &all), None);
    }

    /// An engine not downloaded is told before voicing starts, as the window greys it; a block of pauses alone is
    /// nothing to voice, not an error, and not something to wait for.
    #[test]
    fn what_keeps_voicing_from_starting_is_told_before_it() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        std::fs::create_dir_all(&p.models_root).unwrap();
        let mut project = sp::from_text("Книга", "Первая фраза.", "n");
        project.settings.engine = "higgs".into();
        let all = wanted(&project, &Scope::default());
        let (code, why) = not_ready(&p, &project, &all).expect("Higgs is not downloaded here");
        assert_eq!(code, "model_missing");
        assert!(why.contains("Higgs"), "{why}");
        let pauses = Block { id: sp::new_id(), text: "[pause 2s] [pause 500ms]".into(), ..Default::default() };
        assert!(sp::says_nothing(&pauses.text));
        assert_eq!(sp::status(&pauses, "k"), "skipped");
        project.chapters[0].blocks = vec![pauses];
        assert_eq!(not_ready(&p, &project, &wanted(&project, &Scope::default())), None, "nothing to voice: nothing to be ready for");
    }

    /// A take is checked in the language of its block's text: under «auto» a Russian text is heard in Russian, not in
    /// whatever its sound is guessed to be; a project's or a block's own language stands; a Latin text stays «auto».
    #[test]
    fn a_take_is_checked_in_the_language_of_its_text() {
        let mut project = sp::from_text("Книга", "Проверка сборки. Распознавание после озвучки должно работать.", "n");
        assert_eq!(project.settings.lang, "auto");
        let b = project.chapters[0].blocks[0].clone();
        assert_eq!(take_language(&project, &b), "ru");
        let latin = Block { text: "The check after voicing has to work.".into(), ..Default::default() };
        assert_eq!(take_language(&project, &latin), "auto");
        project.settings.lang = "uk".into();
        assert_eq!(take_language(&project, &b), "uk");
    }

    #[test]
    fn both_export_recipes_identify_the_running_studio() {
        use crate::app::{agent, diagnostics, service};
        use crate::speech::{bench, package};

        const CHILD: &str = "SPEECH_TEST_EXPORT_VERSION_CHILD";
        const DONE: &str = "both export recipes verified";
        const VERSION: &str = "9.8.7-preview.4+LOCAL";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "speech::jobs::tests::both_export_recipes_identify_the_running_studio", "--nocapture"])
                .env(CHILD, "1")
                .output().unwrap();
            assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains(DONE), "{output:?}");
            return;
        }

        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        let config: Value = serde_json::from_str(include_str!("../../../../../desktop/src-tauri/tauri.conf.json")).unwrap();
        assert_ne!(config["version"], VERSION);
        assert_eq!(service::health_json(root).unwrap()["version"], config["version"]);
        assert_eq!(agent::app_version(), config["version"].as_str().unwrap());
        service::set_app_version("");
        service::set_app_version("  ");
        assert_eq!(config["version"], service::app_version());
        service::set_app_version(VERSION);
        service::set_app_version("1.2.3");
        let health = service::health_json(root).unwrap();
        assert_eq!(health["version"], VERSION);
        assert_eq!(agent::app_version(), VERSION);
        diagnostics::assert_diagnostic_version(VERSION);
        let run = bench::live_bench(root, "floor", 1).unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(run["file"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(run["version"], VERSION);
        assert_eq!(saved["version"], VERSION);

        let p = SpeechPaths {
            repo_root: root.into(), workspace: root.join("ws"), voices_dir: root.join("voices"), models_root: root.join("models"),
        };
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "First phrase.\n\nSecond phrase.", "n");
        let keys = keys(&p, &project);
        let dir = takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        let tone: Vec<f32> = (0..SR as usize).map(|i| 0.1 * (i as f32 * 0.05).sin()).collect();
        for (i, block) in project.chapters[0].blocks.iter_mut().enumerate() {
            block.note = format!("Clip{}", i + 1);
            let file = format!("{}-1.flac", block.id);
            crate::audio::wavio::write_mono_f32(&dir.join(&file), &tone, SR).unwrap();
            let bytes = std::fs::metadata(dir.join(&file)).unwrap().len();
            block.takes.push(Take { n: 1, file, key: keys[&block.id].clone(), bytes, duration: 1.0, ..Default::default() });
            block.active = Some(1);
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let exports = p.workspace.join(&pid).join("exports");
        let (archive, _) = package::pack(&p, &pid, false).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(exports.join(archive)).unwrap()).unwrap();
        let manifest: Value = serde_json::from_reader(zip.by_name("manifest.json").unwrap()).unwrap();
        assert_eq!(manifest["version"], package::VERSION);
        assert_eq!(manifest["app_version"], health["version"]);

        let opts = ExportOpts {
            format: "mp3".into(), chapter: None, per_block: false, part_minutes: None, per_chapter: false,
            stems: false, allow_duration: false, allow_unvoiced: false, quality: Default::default(),
        };
        let book = export(&p, &pid, &opts, &|_| {}).unwrap();
        let clips = export(&p, &pid, &ExportOpts { per_block: true, ..opts }, &|_| {}).unwrap();
        assert_eq!(book["file"], "Book.mp3");
        assert_eq!(book["recipe"], "Book.mp3.recipe.json");
        assert_eq!(clips["recipe"], "Book/recipe.json");
        assert!(std::fs::metadata(exports.join(book["file"].as_str().unwrap())).unwrap().len() > 0);
        let read_recipe = |result: &Value| -> Value {
            let path = exports.join(result["recipe"].as_str().unwrap());
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
        };
        let whole = read_recipe(&book);
        let split = read_recipe(&clips);
        assert_eq!(whole["file"], book["file"]);
        assert!(whole["export"].get("per_block").is_none());
        assert!(split.get("file").is_none());
        assert_eq!(split["export"]["per_block"], true);
        assert_eq!(clips["files"].as_array().unwrap().len(), 2);
        for recipe in [&whole, &split] {
            assert_eq!(recipe["blocks"].as_array().unwrap().len(), 2);
            assert_eq!(recipe["made_with"], "Speech Studio 9.8.7-preview.4+LOCAL");
            assert_eq!(recipe["made_with"], format!("Speech Studio {}", manifest["app_version"].as_str().unwrap()));
        }
        for (i, block) in project.blocks().enumerate() {
            assert_eq!(whole["blocks"][i]["block"], block.id);
            assert_eq!(split["blocks"][i]["block"], block.id);
            let name = format!("{:03} {}.mp3", i + 1, block.note);
            assert_eq!(split["blocks"][i]["file"], name);
            assert_eq!(clips["files"][i], format!("Book/{name}"));
            assert!(std::fs::metadata(exports.join(clips["files"][i].as_str().unwrap())).unwrap().len() > 0);
        }
        println!("{DONE}");
    }

    /// An export that fails while it encodes leaves the file exported before under the same name as it was, and no
    /// piece of its own.
    #[test]
    fn a_failed_export_keeps_the_file_exported_before() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        let mut project = sp::from_text("Книга", "Первая фраза книги.\n\nВторая фраза книги.", "n");
        let pid = sp::new_id();
        let keys = keys(&p, &project);
        let dir = takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        let tone: Vec<f32> = (0..SR as usize).map(|i| 0.1 * (i as f32 * 0.05).sin()).collect();
        for b in project.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()) {
            let file = format!("{}-1.flac", b.id);
            crate::audio::wavio::write_mono_f32(&dir.join(&file), &tone, SR).unwrap();
            let bytes = std::fs::metadata(dir.join(&file)).unwrap().len();
            b.takes.push(Take { n: 1, file, key: keys[&b.id].clone(), bytes, duration: 1.0, ..Default::default() });
            b.active = Some(1);
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let opts = ExportOpts { format: "mp3".into(), chapter: None, per_block: false, part_minutes: None, per_chapter: false, stems: false, allow_duration: false, allow_unvoiced: false, quality: Default::default() };
        let made = export(&p, &pid, &opts, &|_| {}).unwrap();
        let path = PathBuf::from(made["path"].as_str().unwrap());
        let before = std::fs::read(&path).unwrap();
        let broken = ExportOpts { quality: crate::audio::media::Quality { rate: Some(22_050), ..Default::default() }, ..opts };
        assert!(export(&p, &pid, &broken, &|_| {}).is_err(), "MP3 has no 22.05 kHz: the writer fails");
        assert!(std::fs::read(&path).unwrap() == before, "the file exported before is as it was");
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains(".part.")).collect();
        assert!(left.is_empty(), "{left:?}");
    }

    /// A renamed library voice stays the project's voice and its takes stay voiced; before, the project kept the old
    /// name and voicing failed with «There is no voice named …».
    #[test]
    fn a_renamed_voice_is_followed_by_its_projects_and_their_takes() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        std::fs::create_dir_all(&p.voices_dir).unwrap();
        std::fs::write(p.voices_dir.join("Designed voice.wav"), b"RIFF0000WAVE").unwrap();
        let mut project = SpeechProject::default();
        project.settings.voice = Some("Designed voice".into());
        project.cast.insert("A".into(), "Designed voice".into());
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![Block { id: "a".into(), speaker: "A".into(), text: "Текст.".into(), ..Default::default() }] }];
        let before = keys(&p, &project);
        project.chapters[0].blocks[0].takes.push(Take { n: 1, key: before["a"].clone(), voice: "Designed voice".into(), ..Default::default() });
        project.chapters[0].blocks[0].active = Some(1);
        let pid = "0123456789";
        crate::speech::save(&p.workspace, pid, &project).unwrap();

        rename_voice(&p, "Designed voice", "Narrator", || crate::voices::rename(&p.voices_dir, "Designed voice", "Narrator")).unwrap();

        let after = crate::speech::load(&p.workspace, pid).unwrap();
        assert_eq!(after.settings.voice.as_deref(), Some("Narrator"));
        assert_eq!(after.cast["A"], "Narrator");
        let b = &after.chapters[0].blocks[0];
        assert_eq!(b.takes[0].voice, "Narrator");
        assert_eq!(sp::status(b, &keys(&p, &after)["a"]), "ready", "the take made with the old name is still the block's voice");
    }

    #[test]
    fn the_timeline_places_blocks_as_the_export_does_and_names_an_interruption() {
        let block = |id: &str, speaker: &str, pause: Option<i64>, secs: f64| Block {
            id: id.into(),
            speaker: speaker.into(),
            text: "Текст.".into(),
            pause_ms: pause,
            takes: vec![Take { n: 1, duration: secs, ..Default::default() }],
            active: Some(1),
            ..Default::default()
        };
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![block("a", "A", Some(-500), 2.0), block("b", "B", Some(300), 2.0), block("c", "B", None, 1.0)] }];
        let rows = timeline(&project);
        let at = |i: usize, k: &str| rows[i][k].as_f64().unwrap();
        assert_eq!((at(0, "start"), at(1, "start"), at(2, "start")), (0.0, 1.5, 3.8));
        assert_eq!(rows[1]["overlap"], json!({ "with": "a", "secs": 0.5 }));
        assert!(rows[2]["overlap"].is_null());
        project.chapters[0].blocks[1].cut_previous = true;
        let rows = timeline(&project);
        assert_eq!((rows[0]["end"].as_f64(), rows[1]["overlap"]["secs"].as_f64()), (Some(1.5), Some(0.5)), "the cut reply ends where the interruption starts");

        let mut mix = vec![1.0f32; 2000];
        cut_tail(&mut mix, 0, &[1.0; 2000], 1000);
        let fade = SR as usize * 30 / 1000;
        assert_eq!((mix[999], mix[1000]), (1.0, 1.0));
        assert!(mix[1000 + fade / 2] > 0.4 && mix[1000 + fade / 2] < 0.6);
        assert!(mix[1000 + fade..].iter().all(|v| v.abs() < 1e-6));
    }

    #[test]
    fn a_written_pause_lengthens_the_timeline_as_it_lengthens_the_export() {
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![Block {
                id: "a".into(),
                speaker: "A".into(),
                text: "Да. [pause 2s] Нет.".into(),
                takes: vec![Take { n: 1, duration: 1.6, tidy: Some(1.6), ..Default::default() }],
                active: Some(1),
                ..Default::default()
            }],
        }];
        let end = |project: &SpeechProject| timeline(project)[0]["end"].as_f64().unwrap();
        // an old take stored only the plain tidy length: its abnormal pause was shortened to 0.6 s, the export keeps 2 s
        assert_eq!(end(&project), 3.0);
        // a repaired take has no tidy of its own and its duration already includes the whole pause: nothing is added
        project.chapters[0].blocks[0].takes[0].tidy = None;
        project.chapters[0].blocks[0].takes[0].duration = 3.0;
        assert_eq!(end(&project), 3.0);
        // a pause under the 1.2 s the tidy treats as abnormal was never shortened, so it adds nothing
        project.chapters[0].blocks[0].takes[0].tidy = Some(1.6);
        project.chapters[0].blocks[0].text = "Да. [pause 1s] Нет.".into();
        assert_eq!(end(&project), 1.6);
        // a pause at the edge is edge silence, which both trimmers cut alike: nothing is put back for it either
        project.chapters[0].blocks[0].text = "[pause 2s] Да.".into();
        assert_eq!(end(&project), 1.6);
        // a take fitted to its cue measures the pause after its speed: 2 s at 1.25× is 1.6 s, of which the tidy kept 0.6
        project.chapters[0].blocks[0].text = "Да. [pause 2s] Нет.".into();
        project.chapters[0].blocks[0].takes[0].tidy = Some(1.4);
        project.chapters[0].blocks[0].takes[0].fit_stretch = 1.25;
        assert_eq!(end(&project), 2.4);
        // a take made with the preserving policy carries the length the export uses
        project.chapters[0].blocks[0].takes[0].tidy_pauses = Some(2.3);
        assert_eq!(end(&project), 2.3);
    }

    /// A take is stored as FLAC, which the WAV reader cannot read: the timeline decodes it as the export does instead of
    /// failing; a take that cannot be decoded is still an error, not a silent estimate.
    #[test]
    fn a_legacy_flac_take_is_decoded_before_it_is_measured() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "0123456789";
        let take = takes_dir(&p, pid).join("a-1.flac");
        let samples: Vec<f32> = (0..SR as usize * 5 / 2).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        write_flac(&samples, &take).unwrap();
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![Block {
                id: "a".into(),
                speaker: "A".into(),
                text: "Да. [pause 2s] Нет.".into(),
                takes: vec![Take { n: 1, file: "a-1.flac".into(), duration: 1.6, tidy: Some(1.6), ..Default::default() }],
                active: Some(1),
                ..Default::default()
            }],
        }];
        let rows = timeline_for(&p, pid, &project).expect("a FLAC take is decoded, not read as WAV");
        let end = rows[0]["end"].as_f64().unwrap();
        assert!((end - 2.5).abs() < 0.05, "the decoded take is 2.5 s, not the 3.0 s the written pauses estimate: {end}");
        std::fs::write(&take, b"not audio").unwrap();
        let e = timeline_for(&p, pid, &project).unwrap_err();
        assert!(e.contains("a-1.flac"), "a take that cannot be decoded is timeline_failed: {e}");
    }

    /// The timeline is asked for on every edit, so a legacy take is decoded once: its measurement is kept by the audio
    /// it was made from, and a rewritten file is a different audio and is measured again.
    #[test]
    fn a_legacy_take_is_measured_once_while_its_audio_is_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "0123456789";
        let take = takes_dir(&p, pid).join("a-1.flac");
        let samples = |secs: f64| -> Vec<f32> { (0..(SR as f64 * secs) as usize).map(|i| (i as f32 * 0.05).sin() * 0.3).collect() };
        write_flac(&samples(2.5), &take).unwrap();
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![Block {
                id: "a".into(),
                speaker: "A".into(),
                text: "Да. [pause 2s] Нет.".into(),
                takes: vec![Take { n: 1, file: "a-1.flac".into(), duration: 1.6, tidy: Some(1.6), ..Default::default() }],
                active: Some(1),
                ..Default::default()
            }],
        }];
        let end = |project: &SpeechProject| timeline_for(&p, pid, project).unwrap()[0]["end"].as_f64().unwrap();
        assert!((end(&project) - 2.5).abs() < 0.05, "the take is decoded and measured");
        // a different length answers for the audio, so only a kept measurement can be its source
        measured_legacy_takes().lock().unwrap_or_else(|e| e.into_inner()).insert(take_audio(&take).unwrap(), 7.25);
        assert_eq!(end(&project), 7.25, "the unchanged take's kept measurement is used, not decoded again");
        // the same path with new audio is not the audio the kept measurement belongs to
        write_flac(&samples(1.25), &take).unwrap();
        assert!((end(&project) - 1.25).abs() < 0.05, "a rewritten take is measured again");
    }

    #[test]
    fn a_text_too_long_for_its_cue_is_spoken_faster_ahead() {
        let block = |id: &str, text: &str, start: f64, end: f64| Block { id: id.into(), speaker: "A".into(), text: text.into(), start: Some(start), end: Some(end), ..Default::default() };
        let mut project = SpeechProject::default();
        project.settings.timeline = true;
        project.settings.lang = "ru".into();
        project.chapters = vec![sp::Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![block("a", "Да.", 0.0, 2.0), block("b", "Очень длинная реплика, которая никак не помещается в одну секунду эфира.", 2.0, 3.0), block("c", "Нет.", 3.0, 4.0)],
        }];
        assert_eq!(tempo_ahead(&project, &project.chapters[0].blocks[0]), None);
        let faster = tempo_ahead(&project, &project.chapters[0].blocks[1]).expect("too long for one second");
        assert!(faster > 1.0 && faster <= SPEED_MAX, "{faster}");
        project.settings.timeline = false;
        assert_eq!(tempo_ahead(&project, &project.chapters[0].blocks[1]), None, "without cues there is nothing to fit");
    }

    #[test]
    fn loudness_presets_are_the_documented_ones() {
        assert_eq!(loudness("video"), Some((-14.0, -1.0, 11.0)));
        assert_eq!(loudness("acx").map(|l| l.1), Some(-3.0));
        assert_eq!(loudness("off"), None);
    }

    /// A take's audio is read as the words its engine was given, not as what the block's engine says today: a Higgs
    /// take in a block switched to Drama is projected with Higgs, keeping the remark its audio speaks.
    #[test]
    fn a_continuation_transcript_uses_the_engine_the_take_was_voiced_with() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        let mut project = sp::from_text("Книга", "He said (with a smirk) it was fine.", "n");
        project.settings.lang = "en".into();
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        let b = project.chapters[0].blocks[0].clone();
        let entries = dictionary(&p, &project);
        let said = "He said (with a smirk) it was fine.";
        let take = Take { n: 1, text: b.text.clone(), engine: "higgs:q8_0".into(), ..Default::default() };
        assert_eq!(take_transcript(&p, &project, &b, &take, &entries).unwrap(), said);
    }

    /// A Drama take is voiced without the remark in brackets: its projection leaves the remark out even when its block
    /// now speaks with an engine that would keep it.
    #[test]
    fn a_continuation_transcript_leaves_out_a_remark_the_drama_take_does_not_say() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        let mut project = sp::from_text("Книга", "He said (with a smirk) it was fine.", "n");
        project.settings.lang = "en".into();
        let b = project.chapters[0].blocks[0].clone();
        let entries = dictionary(&p, &project);
        let take = Take { n: 1, text: b.text.clone(), engine: crate::engines::models::DRAMA_TTS.into(), ..Default::default() };
        let said = take_transcript(&p, &project, &b, &take, &entries).unwrap();
        assert_eq!(said, "He said it was fine.");
        assert!(!said.contains("(with a smirk)"), "the cue is not in the take's audio: {said}");
    }

    /// A Drama take voiced before the adapter revision no longer matches its block's key: the remark the adapter now
    /// takes off made another sound, so the take is stale and is voiced again.
    #[test]
    fn a_drama_take_voiced_under_the_old_text_rules_is_stale() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        let mut project = sp::from_text("Книга", "He said (with a smirk) it was fine.", "n");
        project.settings.lang = "en".into();
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        let b = project.chapters[0].blocks[0].clone();
        let key = keys(&p, &project).remove(&b.id).unwrap();
        // the key a take carried under the old text rules: the same block, voice and tag, no adapter revision
        let tag = crate::speech::voice_tag(&p.voices_dir, project.voice_of(&b).as_deref());
        let old = sp::synth_key(&project, &b, &tag, &engine_tag(&p, &project, project.engine_of(&b)), ref_limit(&p.models_root), "");
        assert_ne!(old, key, "the adapter revision must reach the key");
        let mut voiced = b.clone();
        voiced.takes.push(Take { n: 1, key: old, ..Default::default() });
        voiced.active = Some(1);
        assert_eq!(sp::status(&voiced, &key), "stale", "a take of the old text rules needs a new render");
        // an engine whose adapter did not change keeps the key it had, and its takes stay ready
        project.settings.engine = "higgs".into();
        let b = project.chapters[0].blocks[0].clone();
        let key = keys(&p, &project).remove(&b.id).unwrap();
        assert_eq!(key, sp::synth_key(&project, &b, &crate::speech::voice_tag(&p.voices_dir, None), &engine_tag(&p, &project, "higgs"), ref_limit(&p.models_root), ""));
    }

    #[test]
    fn a_tail_is_where_the_sound_ends_in_the_kept_part() {
        let take = Take { n: 1, duration: 4.0, cut: Some([0.5, 3.0]), ..Default::default() };
        // the sound was measured from the start of the kept part: 0.8 s into it is 1.3 s of the take
        let kept = crate::audio::flags::Features { speech_end_s: 0.8, ..Default::default() };
        assert!((used_sound_end(&take, Some(&kept)) - 1.3).abs() < 1e-9, "the start of the cut is added to the sound end");
        let words = [crate::voices::ref_pick::Word { word: "да".into(), start: 0.0, end: 0.2 }];
        assert_eq!(
            crate::audio::qc::timing_issues(&words, used_sound_end(&take, Some(&kept)), 0.0),
            ["tail".to_string()],
            "the sound goes on 1.1 s past the word"
        );
        let words = [crate::voices::ref_pick::Word { word: "да".into(), start: 0.0, end: 1.2 }];
        assert!(crate::audio::qc::timing_issues(&words, used_sound_end(&take, Some(&kept)), 0.0).is_empty());
        let long = crate::audio::flags::Features { speech_end_s: 2.8, ..Default::default() };
        assert!((used_sound_end(&take, Some(&long)) - 3.0).abs() < 1e-9, "the sound end is not past the cut");
        let whole = Take { cut: None, ..take.clone() };
        assert!(crate::audio::qc::timing_issues(&words, used_sound_end(&whole, Some(&kept)), 0.0).is_empty(), "тишина после последнего слова — не звук");
        assert_eq!(crate::audio::qc::timing_issues(&words, whole.duration, 0.0), ["tail".to_string()], "старый вызов по длине файла дал бы ложный хвост");
    }

    #[test]
    fn an_empty_want_still_measures_the_sound_when_the_tail_is_judged() {
        let none: Vec<String> = Vec::new();
        assert!(!measures_sound(&none, false), "no flag and no words read the sound");
        assert!(measures_sound(&none, true), "recognition judges the tail by where the sound ends, not by the file end");
        assert!(measures_sound(&["little_speech".into()], false), "a flag is read from the sound");
        let take = Take { duration: 4.0, ..Default::default() };
        let words = [crate::voices::ref_pick::Word { word: "да".into(), start: 0.0, end: 1.1 }];
        let measured = crate::audio::flags::Features { speech_end_s: 1.2, ..Default::default() };
        assert!(crate::audio::qc::timing_issues(&words, used_sound_end(&take, Some(&measured)), 0.0).is_empty(), "the measured sound ends after the last word");
        assert_eq!(crate::audio::qc::timing_issues(&words, used_sound_end(&take, None), 0.0), ["tail".to_string()], "the file end of an unmeasured take is the false tail");
    }

    #[test]
    fn a_patched_sentence_keeps_the_pause_written_inside_it() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        let text = "Привет [pause 2s] мир. Потом ушли.";
        let b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        let prepared = prepared_text_of(&p, &project, &b, text, false).unwrap();
        assert_eq!(prepared.engine_text, "Привет мир. Потом ушли.", "the engine is not given the pause");
        let check = crate::audio::qc::Check {
            text_checked: true,
            passed: false,
            timed: vec![("привет".into(), 0.0, 0.4), ("был".into(), 0.5, 0.8), ("потом".into(), 1.0, 1.3), ("ушли".into(), 1.3, 1.6)],
            ..Default::default()
        };
        // сверка сравнивала слова движка, а озвучивается заново написанное предложение — с его паузой и без второй
        // подготовки: иначе словарь сработал бы на уже заменённом тексте
        let pauses = stx::written_pause(text);
        let plan = crate::speech::take_fix::plan_from(&prepared.engine_text, text, "ru", &check, 2.0, pauses.max_s, pauses.trailing_s);
        match plan.edits.as_slice() {
            [crate::speech::take_fix::Edit::Revoice { sentence: 0, .. }] => {}
            other => panic!("{other:?}"),
        }
        assert!(plan.sentences[0].contains("[pause 2s]"), "the written sentence voiced again has its pause: {:?}", plan.sentences);
    }

    #[test]
    fn a_dictionary_replacement_is_not_a_missed_word_in_a_repair() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        project.dictionary = vec![crate::text::pron_dict::Entry { id: "e1".into(), find: "Alice".into(), say: "Maria".into(), ..Default::default() }];
        let text = "Hello Alice. Good night.";
        let b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        let source: Vec<String> = crate::speech::text::sentences(&b.text).into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let projected: Vec<String> = source.iter().map(|s| prepared_text_of(&p, &project, &b, s, false).unwrap().engine_text).collect();
        assert_eq!(projected[0], "Hello Maria.", "the engine says the rule's word");
        let check = crate::audio::qc::Check {
            text_checked: true,
            passed: true,
            timed: vec![("hello".into(), 0.0, 0.4), ("maria".into(), 0.4, 0.9), ("good".into(), 1.2, 1.5), ("night.".into(), 1.5, 2.0)],
            ..Default::default()
        };
        let plan = crate::speech::take_fix::plan_projected(&b.text, &projected, "en", &check, 2.2, 0.0, 0.0);
        assert!(!plan.whole);
        assert!(plan.edits.is_empty(), "the heard rule's word is not a defect: {:?}", plan.edits);
    }

    #[test]
    fn a_repair_by_sentence_is_whole_when_a_sentence_alone_says_other_words() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        // `^` anchors the rule to the start of what is prepared: inside the block it does not fire, alone it does
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        project.dictionary = vec![crate::text::pron_dict::Entry { id: "e1".into(), kind: "regex".into(), find: "^Cat".into(), say: "Kitten".into(), ..Default::default() }];
        let text = "Hello there. Cat slept. Dog barked.";
        let b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        let whole = prepared_text_of(&p, &project, &b, text, false).unwrap().engine_text;
        assert_eq!(whole, "Hello there. Cat slept. Dog barked.", "the rule is anchored to the block's start and does not fire inside it");
        let source: Vec<String> = crate::speech::text::sentences(&b.text).into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let projected: Vec<String> = source.iter().map(|s| prepared_text_of(&p, &project, &b, s, false).unwrap().engine_text).collect();
        assert_eq!(projected[1], "Kitten slept.", "alone, the sentence starts where the rule looks");
        assert!(!sentence_projections_add_up(&projected, &whole));
        // a pause after the last sentence projects to an empty sentence: its space is not a different projection
        assert!(sentence_projections_add_up(&["Hello there.".into(), "Good night.".into(), String::new()], "Hello there. Good night."));
        // only a plan that voices a sentence again depends on those words: a cut of the existing sound is kept
        assert!(
            !projection_mismatch_needs_whole(&projected, &whole, &[crate::speech::take_fix::Edit::Cut { from: 1.0, to: 2.0 }]),
            "a cut-only plan does not depend on the sentence projection"
        );
        assert!(projection_mismatch_needs_whole(
            &projected,
            &whole,
            &[crate::speech::take_fix::Edit::Revoice { sentence: 1, from: 1.0, to: 2.0 }]
        ));
    }

    #[test]
    fn rechecking_existing_audio_does_not_need_the_stress_model() {
        let root = tempfile::tempdir().unwrap();
        // no RUAccent under models_root: it was removed since the take was voiced
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = SpeechProject::default();
        project.settings.lang = "ru".into();
        project.settings.auto_stress = true;
        let b = Block { id: "b".into(), text: "Привет, мир.".into(), ..Default::default() };
        assert_eq!(engine_text_of(&p, &project, &b, &b.text).unwrap(), "Привет, мир.", "the words are read without the stress model");
    }

    #[test]
    fn an_english_block_under_auto_is_checked_without_its_engine_stress_mark() {
        // Supertonic reads `c+at` as `cát`: the check projection drops the mark the engine would be given, and recognition
        // saying `cat` is then no substitution — under «auto» there is no language that could make the mark a letter
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = SpeechProject::default();
        project.settings.lang = "auto".into();
        project.settings.auto_stress = false;
        project.settings.engine = crate::engines::supertonic::ENGINE.into();
        let b = Block { id: "b".into(), text: "c+at the cat".into(), ..Default::default() };
        let expected = engine_text_of(&p, &project, &b, &b.text).unwrap();
        assert_eq!(expected, "cat the cat", "the checked words carry no acute the engine alone would take");
        let checked = crate::audio::qc::check(&expected, "cat the cat", "normal", "auto");
        assert!(checked.passed && checked.wer == 0.0, "{checked:?}");
    }

    #[test]
    fn a_cloud_request_says_what_the_recognition_verdict_expects() {
        // a direction note is not speech: the adapter drops it from the request and from the expected words alike
        assert_eq!(cloud_say("[speaking softly] Hello.", "en", "openrouter"), "Hello.");
        // a local engine's expression tag is not sent to a provider that has no tags of its own
        assert_eq!(cloud_say("<|emotion:awe|>Hello.", "en", "google"), "Hello.");
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        project.settings.engine = "openrouter".into();
        let text = "[speaking softly] <|emotion:awe|>Hello there. [pause 1s] Dog barked.";
        let b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        let prepared = prepared_text_of(&p, &project, &b, text, false).unwrap();
        let lang = crate::text::prep::block_lang(&b.text, project.lang_of(&b));
        let sent: Vec<String> = stx::pieces(&prepared.text)
            .into_iter()
            .filter_map(|piece| match piece {
                Piece::Say(text) => Some(cloud_say(&text, &lang, project.engine_of(&b))),
                _ => None,
            })
            .filter(|say| !say.trim().is_empty())
            .collect();
        assert_eq!(sent.join(" "), prepared.engine_text, "the request and the check are built through the same adapter");
    }

    #[test]
    fn a_repair_records_the_inserted_silence_its_patch_still_carries() {
        let pauses = stx::written_pause("Привет [pause 5s]");
        let old = Take { n: 1, duration: 10.0, text: "Привет [pause 5s]".into(), ..Default::default() };
        // a tail cut takes the written end pause down to the margin it keeps
        let cut = [crate::speech::take_fix::Edit::Cut { from: 7.0, to: 10.0 }];
        assert!((surviving_inserted(&old, pauses, &cut) - crate::speech::take_fix::KEEP).abs() < 1e-9);
        // a sentence voiced again keeps the pauses of its own text, the trailing pause included
        let revoice = [crate::speech::take_fix::Edit::Revoice { sentence: 0, from: 0.0, to: 10.0 }];
        assert!((surviving_inserted(&old, pauses, &revoice) - 5.0).abs() < 1e-9);
        // a tail cut takes no pause elsewhere in the take
        let internal = stx::written_pause("Раз [pause 3s] два");
        let short = Take { n: 2, duration: 8.0, text: "Раз [pause 3s] два".into(), ..Default::default() };
        let tail = [crate::speech::take_fix::Edit::Cut { from: 7.0, to: 8.0 }];
        assert!((surviving_inserted(&short, internal, &tail) - 3.0).abs() < 1e-9);
        // a gap cut takes the pause in the gap it joins
        let gap = [crate::speech::take_fix::Edit::Cut { from: 1.0, to: 5.5 }];
        assert_eq!(surviving_inserted(&short, internal, &gap), 0.0);
        // a later repair keeps the predecessor's deductions for the regions it does not touch
        let repaired = Take { n: 5, duration: 8.0, text: "Раз [pause 3s] два".into(), inserted_silence: Some(0.0), ..Default::default() };
        let voiced_again = [crate::speech::take_fix::Edit::Revoice { sentence: 0, from: 0.0, to: 3.0 }];
        assert_eq!(surviving_inserted(&repaired, internal, &voiced_again), 0.0);
        assert_eq!(surviving_inserted(&repaired, internal, &tail), 0.0);
        // a take that recorded its own inserted silence tells the check that, not what its text asks for
        let recorded = Take { n: 3, cut: None, inserted_silence: Some(0.5), ..Default::default() };
        assert_eq!(retained_pause(&recorded, pauses), 0.5);
        // trimming a patched take afterwards must not bring the source text's paces back
        let trimmed_patch = Take { n: 4, cut: Some([0.1, 2.7]), inserted_silence: Some(0.0), ..Default::default() };
        assert_eq!(retained_pause(&trimmed_patch, pauses), 0.0);
    }

    #[test]
    fn an_ellipsis_asks_for_no_inserted_silence_to_subtract() {
        // an ellipsis asks for a pause in the timing checks but writes no silence: a take's own count is zero
        let pauses = stx::written_pause("Было... тихо... было... тихо.");
        assert_eq!(pauses.inserted_s, 0.0);
        let old = Take { n: 1, text: "Было... тихо... было... тихо.".into(), ..Default::default() };
        assert_eq!(surviving_inserted(&old, pauses, &[]), 0.0);
        assert_eq!(retained_pause(&old, pauses), 0.0);
    }

    #[test]
    fn a_repaired_take_is_not_charged_for_pauses_its_audio_lost() {
        // the text still asks for the pause, the patch's record says its audio does not carry it
        let patch = Take { text: "Раз [pause 3s] два".into(), inserted_silence: Some(0.0), ..Default::default() };
        let pauses = checked_pauses(&patch, &patch.text);
        assert_eq!((pauses.inserted_s, pauses.inserted_inner_s), (0.0, 0.0));
        assert_eq!(retained_pause(&patch, stx::written_pause(&patch.text)), 0.0);
        // an untouched take keeps its text's pauses
        let untouched = Take { text: "Раз [pause 3s] два".into(), inserted_silence: Some(3.0), ..Default::default() };
        assert_eq!(checked_pauses(&untouched, &untouched.text).inserted_inner_s, 3.0);
    }

    #[test]
    fn a_repaired_take_teaches_the_pace_of_the_sound_it_carries() {
        // five patches still carry [pause 3s] in their text but recorded that their sound carries none: their pace must be
        // the words' own, not 0.1 s of words for a 2 s take
        let mut project = SpeechProject { name: "t".into(), ..Default::default() };
        let mut chapter = crate::speech::project::Chapter { id: "c".into(), title: String::new(), blocks: Vec::new(), ..Default::default() };
        for n in 0..5 {
            let take = Take {
                n: 1,
                text: "Раз [pause 3s] два".into(),
                inserted_silence: Some(0.0),
                qc: Some(crate::audio::qc::Check { speech_secs: Some(2.0), syllables: Some(8), ..Default::default() }),
                ..Default::default()
            };
            chapter.blocks.push(crate::speech::project::Block { id: format!("b{n}"), text: "Раз [pause 3s] два".into(), takes: vec![take], ..Default::default() });
        }
        project.chapters.push(chapter);
        let norm = voice_norm(&project, None);
        assert!((norm.secs_per_syllable.unwrap() - 0.25).abs() < 1e-9, "{norm:?}");
    }

    #[test]
    fn a_trimmed_take_is_not_charged_for_the_pause_the_cut_removed() {
        let pauses = stx::written_pause("Спокойной ночи. [pause 5s]");
        let whole = Take { n: 1, ..Default::default() };
        assert_eq!(retained_pause(&whole, pauses), 5.0, "the whole take carries the written pause");
        let trimmed = Take { n: 1, cut: Some([0.0, 1.4]), ..Default::default() };
        assert_eq!(retained_pause(&trimmed, pauses), 0.0, "the cut took the written pause away: the kept sound is not charged for it");
        let inner = stx::written_pause("Спокойной ночи. [pause 5s] И снова ночь.");
        let trimmed = Take { n: 1, cut: Some([0.5, 4.0]), ..Default::default() };
        assert_eq!(retained_pause(&trimmed, inner), 5.0, "a pause between the phrases stays in the kept part");
    }

    #[test]
    fn the_voice_pace_baseline_leaves_written_pauses_out() {
        let text = "Раз [pause 3s] два.";
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        let mut b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        for n in 1..=5 {
            // проверка мерила длину речи вместе с заказанной паузой: 2 с слов и 3 с тишины на 8 слогов
            b.takes.push(Take { n, text: text.into(), qc: Some(crate::audio::qc::Check { speech_secs: Some(5.0), syllables: Some(8), ..Default::default() }), ..Default::default() });
        }
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![b] }];
        let rate = voice_norm(&project, None).secs_per_syllable.expect("the voice has a pace");
        assert!((rate - 0.25).abs() < 1e-9, "the written 3 s of silence is not part of the words' pace: {rate}");
    }

    #[test]
    fn the_voice_pace_baseline_does_not_subtract_an_ellipsis_allowance() {
        // an ellipsis asks for a pause in the checks but writes no silence in the sound: subtracting its 0.8 s allowance
        // from five takes with three ellipses each would teach a ten-times faster voice
        let text = "Ну... да... и... всё.";
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        let mut b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        for n in 1..=5 {
            b.takes.push(Take { n, text: text.into(), qc: Some(crate::audio::qc::Check { speech_secs: Some(2.0), syllables: Some(8), ..Default::default() }), ..Default::default() });
        }
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![b] }];
        let rate = voice_norm(&project, None).secs_per_syllable.expect("the voice has a pace");
        assert!((rate - 0.25).abs() < 1e-9, "an ellipsis writes no silence to subtract: {rate}");
    }

    #[test]
    fn a_stale_take_keeps_its_verdict_and_is_not_judged() {
        let mut b = Block { id: "b".into(), text: "Привет.".into(), ..Default::default() };
        b.takes.push(Take { n: 1, key: "old".into(), qc: Some(crate::audio::qc::Check::default()), ..Default::default() });
        b.takes.push(Take { n: 2, key: "new".into(), ..Default::default() });
        let judged: Vec<u32> = judged_takes(&b, &[1, 2], "new").map(|t| t.n).collect();
        assert_eq!(judged, [2], "only the take voiced from the current text is judged");
        assert!(b.takes[0].qc.is_some(), "the stale take keeps the verdict it got");
    }
}
