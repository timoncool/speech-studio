use std::fs;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use super::{library, prepare_reference, ref_pick::Word};

const NAME: &str = "Speaker";

fn voice(seconds: f64, sr: u32, channels: u16) -> (tempfile::TempDir, Vec<f32>) {
    let dir = tempfile::tempdir().unwrap();
    let samples: Vec<f32> = (0..(seconds * sr as f64) as usize)
        .map(|i| 0.4 * (i as f32 * std::f32::consts::TAU * 220.0 / sr as f32).sin())
        .collect();
    let spec = hound::WavSpec {
        channels,
        sample_rate: sr,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut out = hound::WavWriter::create(dir.path().join(format!("{NAME}.wav")), spec).unwrap();
    for &sample in &samples {
        if channels == 2 {
            out.write_sample(sample * 0.5).unwrap();
            out.write_sample(sample * 1.5).unwrap();
        } else {
            out.write_sample(sample).unwrap();
        }
    }
    out.finalize().unwrap();
    (dir, samples)
}

fn timed_voice(rotate: bool) -> (tempfile::TempDir, Vec<f32>) {
    let (dir, mut samples) = voice(14.0, 16_000, 1);
    let words = [
        Word {
            word: "First.".into(),
            start: 0.5,
            end: 2.5,
        },
        Word {
            word: "Best.".into(),
            start: 4.5,
            end: 7.5,
        },
        Word {
            word: "Last.".into(),
            start: 9.5,
            end: 12.0,
        },
    ];
    for (i, sample) in samples.iter_mut().enumerate() {
        let at = i as f64 / 16_000.0;
        if !words.iter().any(|w| w.start <= at && at < w.end) || (i / 1600) % 2 == 0 {
            *sample *= 0.0001;
        }
    }
    crate::audio::wavio::write_mono_f32(&dir.path().join(format!("{NAME}.wav")), &samples, 16_000).unwrap();
    library::write_words(dir.path(), NAME, &words).unwrap();
    library::write_transcript(dir.path(), NAME, "The full transcript must not be used for a fragment.").unwrap();
    library::write_card(
        dir.path(),
        NAME,
        &library::VoiceCard {
            rotate,
            ..Default::default()
        },
    )
    .unwrap();
    (dir, samples)
}

fn assert_format(path: &Path, sr: u32, seconds: f64) {
    let reader = hound::WavReader::open(path).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.channels, 1);
    assert_eq!(spec.sample_rate, sr);
    assert_eq!(spec.bits_per_sample, 16);
    assert_eq!(spec.sample_format, hound::SampleFormat::Int);
    assert!(
        (reader.duration() as f64 - seconds * sr as f64).abs() <= 1.0,
        "{}: {} frames",
        path.display(),
        reader.duration()
    );
    assert_eq!(&fs::read(path).unwrap()[20..22], &[1, 0], "the engine needs a simple PCM header");
}

fn assert_excerpt(path: &Path, source: &[f32], sr: u32, start: f64, end: f64) {
    assert_format(path, sr, end - start);
    let (actual, _) = crate::audio::wavio::read_mono_f32(path).unwrap();
    let offset = (start * sr as f64).round() as usize;
    let edge = sr as usize / 20;
    // The 15 ms fades intentionally change the edges of the reference.
    for i in (edge..actual.len() - edge).step_by(97) {
        assert!(
            (actual[i] - source[offset + i]).abs() < 0.0001,
            "different source sample at {i}, start {start}"
        );
    }
}

#[test]
fn short_stereo_reference_keeps_its_transcript_and_source_rate() {
    let (dir, source) = voice(1.0, 44_100, 2);
    library::write_transcript(dir.path(), NAME, "  Full reference.  ").unwrap();
    let (wav, text) = prepare_reference(dir.path(), NAME, 3.0, 1).unwrap();
    assert_eq!(text.as_deref(), Some("Full reference."));
    assert_excerpt(&wav, &source, 44_100, 0.0, 1.0);
    assert_eq!(fs::read_to_string(wav.with_extension("txt")).unwrap(), "Full reference.");
}

#[test]
fn high_rate_reference_stays_compatible_with_the_engine_wav_reader() {
    let (dir, _) = voice(1.0, 96_000, 1);
    let (wav, text) = prepare_reference(dir.path(), NAME, 3.0, 1).unwrap();
    assert!(text.is_none());
    assert_format(&wav, 48_000, 1.0);
}

#[test]
fn half_second_tolerance_keeps_the_complete_reference() {
    for (seconds, expected_seconds, expected_text) in [(2.5, 2.5, Some("Full reference.")), (2.6, 2.0, None)] {
        let (dir, source) = voice(seconds, 16_000, 1);
        library::write_transcript(dir.path(), NAME, "Full reference.").unwrap();
        let (wav, text) = prepare_reference(dir.path(), NAME, 2.0, 1).unwrap();
        assert_eq!(text.as_deref(), expected_text);
        assert_excerpt(&wav, &source, 16_000, 0.0, expected_seconds);
    }
}

#[test]
fn long_reference_without_usable_timings_uses_the_head_without_text() {
    for words in [
        None,
        Some(Vec::new()),
        Some(vec![Word {
            word: "Too short.".into(),
            start: 0.5,
            end: 0.6,
        }]),
    ] {
        let (dir, source) = voice(6.0, 16_000, 1);
        library::write_transcript(dir.path(), NAME, "A transcript of the entire long recording.").unwrap();
        if let Some(words) = words {
            library::write_words(dir.path(), NAME, &words).unwrap();
        }
        let (wav, text) = prepare_reference(dir.path(), NAME, 3.0, 1).unwrap();
        assert!(text.is_none());
        assert_excerpt(&wav, &source, 16_000, 0.0, 3.0);
        assert_eq!(fs::read_to_string(wav.with_extension("txt")).unwrap(), "");
    }
}

#[test]
fn timed_reference_selects_the_best_fragment_and_ignores_take_without_rotation() {
    let (dir, source) = timed_voice(false);
    let first = prepare_reference(dir.path(), NAME, 3.0, 1).unwrap();
    assert_eq!(first.1.as_deref(), Some("Best."));
    assert_excerpt(&first.0, &source, 16_000, 4.35, 7.7);
    assert_eq!(prepare_reference(dir.path(), NAME, 3.0, 9).unwrap(), first);
}

#[test]
fn rotation_uses_take_order_wraps_and_reuses_each_take_cache() {
    let (dir, source) = timed_voice(true);
    let mut paths = Vec::new();
    for (i, (text, start, end)) in [
        ("Best.", 4.35, 7.7),
        ("Last.", 9.35, 12.2),
        ("First.", 0.35, 2.7),
        ("Best.", 4.35, 7.7),
    ]
    .into_iter()
    .enumerate()
    {
        let take = i as u32 + 1;
        let prepared = prepare_reference(dir.path(), NAME, 3.0, take).unwrap();
        assert_eq!(prepared.1.as_deref(), Some(text));
        assert_excerpt(&prepared.0, &source, 16_000, start, end);
        let modified = fs::metadata(&prepared.0).unwrap().modified().unwrap();
        assert_eq!(prepare_reference(dir.path(), NAME, 3.0, take).unwrap(), prepared);
        assert_eq!(fs::metadata(&prepared.0).unwrap().modified().unwrap(), modified);
        assert!(!paths.contains(&prepared.0), "each take retains its own cache key");
        paths.push(prepared.0);
    }
    assert_eq!(prepare_reference(dir.path(), NAME, 3.0, 0).unwrap().0, paths[0]);
    assert!(fs::read_dir(dir.path().join(".work/refs"))
        .unwrap()
        .all(|e| !e.unwrap().file_name().to_string_lossy().ends_with("-16k.wav")));
}

#[test]
fn existing_cache_key_and_contents_are_reused_without_decoding_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join(format!("{NAME}.wav"));
    fs::write(&source, b"cached-source").unwrap();
    let stamp = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    fs::File::options()
        .write(true)
        .open(&source)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(stamp))
        .unwrap();
    let cache = dir.path().join(".work/refs");
    fs::create_dir_all(&cache).unwrap();
    let legacy = blake3::hash(b"Speaker|13|1700000000|3.0|0||").to_hex()[..16].to_string();
    fs::write(cache.join(format!("{legacy}.wav")), b"obsolete").unwrap();
    fs::write(cache.join(format!("{legacy}.txt")), "wrong generation").unwrap();
    assert!(prepare_reference(dir.path(), NAME, 3.0, 42).is_err());
    let voice = super::snapshot::capture_in(dir.path(), NAME, "current").unwrap();
    let key = super::request_key(&voice, 3.0, 0).unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let (wav, _) = super::publish(&cache.join(&key), &key, 0.0, Some("  Cached fragment.\n".into()), |dst| {
        let mut writer = hound::WavWriter::create(dst, spec).unwrap();
        writer.write_sample(123_i16).unwrap();
        writer.finalize().unwrap();
        Ok(())
    }, || Ok(()), |path, text| fs::write(path, text)).unwrap();
    let txt = wav.with_extension("txt");
    let before = [fs::read(&wav).unwrap(), fs::read(&txt).unwrap()];
    let modified = [
        fs::metadata(&wav).unwrap().modified().unwrap(),
        fs::metadata(&txt).unwrap().modified().unwrap(),
    ];

    assert_eq!(
        prepare_reference(dir.path(), NAME, 3.0, 42).unwrap(),
        (wav.clone(), Some("  Cached fragment.\n".into()))
    );
    assert_eq!([fs::read(&wav).unwrap(), fs::read(&txt).unwrap()], before);
    assert_eq!(
        [
            fs::metadata(&wav).unwrap().modified().unwrap(),
            fs::metadata(&txt).unwrap().modified().unwrap()
        ],
        modified
    );
    fs::write(&source, b"edited-source").unwrap();
    fs::File::options().write(true).open(&source).unwrap().set_modified(stamp).unwrap();
    assert!(prepare_reference(dir.path(), NAME, 3.0, 42).is_err());
    assert_eq!([fs::read(&wav).unwrap(), fs::read(&txt).unwrap()], before);
}

#[test]
fn cjk_manual_and_automatic_cuts_share_the_exact_word_boundary() {
    use super::ref_selection::{self, tests::fixture};
    for delta in [-1, 0, 1] {
        let (tmp, paths) = fixture();
        let dir = tmp.path();
        let boundary = (36_000 + delta) as f64 / 16_000.0;
        let words = [
            Word { word: "你".into(), start: 0.25, end: 1.0 },
            Word { word: "你。".into(), start: 1.0, end: boundary },
            Word { word: "你。".into(), start: boundary, end: 2.28 },
        ];
        library::write_words(dir, "A", &words).unwrap();
        let before = library::voice_revision(dir, "A").unwrap();
        let found = ref_selection::select(&paths, "A", "current").unwrap();
        let pieces = found["candidates"].as_array().unwrap();
        let prepared = prepare_reference(dir, "A", 2.0, 1);
        assert_eq!(library::voice_revision(dir, "A").unwrap(), before);
        if delta != 0 {
            assert!(pieces.is_empty());
            assert_eq!(prepared.unwrap_err(), t!("voice-ref-invalid"));
            continue;
        }
        let (wav, text) = prepared.unwrap();
        assert_eq!(text.as_deref(), Some("你你。"));
        assert_eq!(pieces[0]["text"], "你你。");
        assert_eq!(hound::WavReader::open(&wav).unwrap().duration(), 32_000);
        let choice = ref_selection::Choice {
            source: "current", expected: found["revision"].as_str().unwrap(), keep_as: Some("B"),
            start: pieces[0]["start"].as_f64().unwrap(), end: pieces[0]["end"].as_f64().unwrap(),
        };
        let saved = ref_selection::apply(&paths, "A", choice, ref_selection::convert, crate::audio::media::trim_ref).unwrap();
        assert_eq!(saved["transcript"], "你你。");
        assert_eq!(fs::read(wav).unwrap(), fs::read(dir.join("B.wav")).unwrap());
        assert_eq!(library::read_words(dir, "B").unwrap().len(), 2);
    }
}

#[test]
fn cjk_rotation_uses_the_ranked_bounded_windows_even_within_half_a_second() {
    let (tmp, paths) = super::ref_selection::tests::fixture();
    let dir = tmp.path();
    fs::write(dir.join("active.json"), r#"{"higgs_ref_secs":"2.6"}"#).unwrap();
    library::write_card(dir, "A", &library::VoiceCard { rotate: true, ..Default::default() }).unwrap();
    library::write_words(dir, "A", &[
        Word { word: "甲。".into(), start: 0.0, end: 1.5 },
        Word { word: "乙。".into(), start: 1.5, end: 3.0 },
    ]).unwrap();
    let found = super::ref_selection::select(&paths, "A", "auto").unwrap();
    let pieces = found["candidates"].as_array().unwrap();
    assert_eq!(pieces.len(), 2);
    for take in 1..=3 {
        let (wav, text) = prepare_reference(dir, "A", 2.6, take).unwrap();
        assert_eq!(text.as_deref(), pieces[(take as usize - 1) % 2]["text"].as_str());
        assert_eq!(hound::WavReader::open(wav).unwrap().duration(), 24_000);
    }
}

#[test]
fn byte_replacement_words_parent_and_exact_limit_invalidate_the_pair() {
    let (tmp, _) = voice(1.0, 16_000, 1);
    let dir = tmp.path();
    let audio = dir.join("Speaker.wav");
    fs::copy(&audio, dir.join("Parent.wav")).unwrap();
    library::write_card(dir, NAME, &library::VoiceCard {
        variant_of: "Parent".into(), ..Default::default()
    }).unwrap();
    let prepare = |limit| prepare_reference(dir, NAME, limit, 1).unwrap().0;
    let before = library::voice_revision(dir, NAME).unwrap();
    let first = prepare(2.0);
    assert_eq!(library::voice_revision(dir, NAME).unwrap(), before);
    let old = fs::read(&first).unwrap();
    let metadata = fs::metadata(&audio).unwrap();
    let mut bytes = fs::read(&audio).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle..middle + 800].fill(0);
    fs::write(&audio, bytes).unwrap();
    fs::File::options().write(true).open(&audio).unwrap()
        .set_times(fs::FileTimes::new().set_modified(metadata.modified().unwrap())).unwrap();
    let second = prepare(2.0);
    assert_ne!(first, second);
    assert_ne!(old, fs::read(&second).unwrap());
    library::write_words(dir, NAME, &[Word { word: "好。".into(), start: 0.0, end: 1.0 }]).unwrap();
    let third = prepare(2.0);
    assert_ne!(second, third);
    library::write_transcript(dir, "Parent", "new parent text").unwrap();
    let fourth = prepare(2.0);
    assert_ne!(third, fourth);
    assert_ne!(fourth, prepare(2.00001));
    assert_eq!(fs::read(first).unwrap(), old);
}

#[test]
fn concurrent_preparation_and_damaged_pairs_never_return_a_partial_hit() {
    let (tmp, _) = voice(1.0, 16_000, 1);
    let dir = tmp.path();
    let prepare = || prepare_reference(dir, NAME, 2.0, 1).unwrap();
    let (wav, text) = std::thread::scope(|scope| {
        let other = scope.spawn(prepare);
        let first = prepare();
        assert_eq!(other.join().unwrap(), first);
        first
    });
    assert_eq!(text, None);
    let txt = wav.with_extension("txt");
    let original = fs::read(&wav).unwrap();
    fs::remove_file(&txt).unwrap();
    assert_eq!(prepare(), (wav.clone(), None));
    assert_eq!(fs::read(&txt).unwrap(), b"");
    fs::write(&txt, "wrong generation").unwrap();
    assert_eq!(prepare(), (wav.clone(), None));
    let mut damaged = original.clone();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&wav, damaged).unwrap();
    assert_eq!(prepare(), (wav.clone(), None));
    assert_eq!(fs::read(wav).unwrap(), original);
}

#[test]
fn concurrent_full_references_keep_and_restore_the_exact_transcript() {
    for transcript in ["Best.", "你好，世界。"] {
        let (tmp, source) = voice(1.0, 16_000, 1);
        let dir = tmp.path();
        library::write_transcript(dir, NAME, transcript).unwrap();
        let prepare = || prepare_reference(dir, NAME, 2.0, 1).unwrap();
        let barrier = std::sync::Barrier::new(2);
        let compete = || {
            barrier.wait();
            prepare()
        };
        let first = std::thread::scope(|scope| {
            let other = scope.spawn(compete);
            let first = compete();
            assert_eq!(other.join().unwrap(), first);
            first
        });
        assert_eq!(first.1.as_deref(), Some(transcript));
        assert_excerpt(&first.0, &source, 16_000, 0.0, 1.0);
        let audio = fs::read(&first.0).unwrap();
        let txt = first.0.with_extension("txt");
        assert_eq!(fs::read_to_string(&txt).unwrap(), transcript);
        fs::remove_file(&txt).unwrap();
        assert_eq!(prepare(), first);
        assert_eq!(fs::read(&first.0).unwrap(), audio);
        assert_eq!(fs::read_to_string(&txt).unwrap(), transcript);
        assert_eq!(prepare(), first);
    }
}

#[test]
fn failed_second_write_and_intervening_edit_do_not_publish() {
    let (tmp, _) = voice(1.0, 16_000, 1);
    let dir = tmp.path();
    let audio = dir.join("Speaker.wav");
    let before = fs::read(&audio).unwrap();
    let voice = super::snapshot::capture_in(dir, NAME, "current").unwrap();
    let key = super::request_key(&voice, 2.0, 0).unwrap();
    let cache = dir.join(".work/refs");
    fs::create_dir_all(&cache).unwrap();
    let destination = cache.join(&key);
    for fail_write in [true, false] {
        let error = super::publish(&destination, &key, 0.0, None, |dst| {
            crate::audio::media::trim_ref(&audio, dst, 0.0, 1.0)
        }, || {
            if !super::snapshot::same_snapshot_in(dir, &voice)? {
                return Err(library::CHANGED.into());
            }
            Ok(())
        }, |path, text| {
            if fail_write {
                return Err(std::io::Error::other("transcript write failed"));
            }
            fs::write(path, text)?;
            library::write_transcript(dir, NAME, "edited").unwrap();
            Ok(())
        }).unwrap_err();
        assert_eq!(error, if fail_write { "transcript write failed" } else { library::CHANGED });
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 0);
        assert_eq!(fs::read(&audio).unwrap(), before);
    }
    assert_eq!(prepare_reference(dir, NAME, 2.0, 1).unwrap().1.as_deref(), Some("edited"));
}

#[test]
fn staged_pair_substitution_preserves_the_previous_generation() {
    let (tmp, _) = voice(1.0, 16_000, 1);
    let dir = tmp.path();
    library::write_transcript(dir, NAME, "old").unwrap();
    let previous = prepare_reference(dir, NAME, 2.0, 1).unwrap();
    let destination = previous.0.parent().unwrap();
    let key = destination.file_name().unwrap().to_str().unwrap();
    let before = fs::read(&previous.0).unwrap();
    for ext in ["txt", "wav"] {
        let result = super::publish(destination, key, 0.0, Some("new".into()), |dst| {
            fs::write(dst, &before).map_err(|e| e.to_string())
        }, || Ok(()), |path, text| {
            fs::write(path, text)?;
            let target = path.with_extension(ext);
            let mut bytes = fs::read(&target)?;
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(target, bytes)
        });
        assert!(result.is_err(), "{ext}");
        assert_eq!(fs::read(&previous.0).unwrap(), before);
        assert_eq!(prepare_reference(dir, NAME, 2.0, 1).unwrap(), previous);
    }
}

#[test]
fn cache_hit_checks_the_open_pair_across_source_verification() {
    for ext in ["txt", "wav", "json", "swap"] {
        let (tmp, _) = voice(1.0, 16_000, 1);
        let dir = tmp.path();
        library::write_transcript(dir, NAME, "old").unwrap();
        let previous = prepare_reference(dir, NAME, 2.0, 1).unwrap();
        let snapshot = super::snapshot::capture_in(dir, NAME, "current").unwrap();
        let target = match ext {
            "json" => previous.0.parent().unwrap().join("ready.json"),
            "swap" => previous.0.clone(),
            _ => previous.0.with_extension(ext),
        };
        let replaced = std::cell::Cell::new(false);
        let result = super::prepare_snapshot(dir, &snapshot, 2.0, 1, || {
            let mut bytes = fs::read(&target).unwrap();
            let change = if ext == "swap" {
                fs::rename(&target, target.with_extension("old")).map(|()| {
                    fs::write(&target, bytes).unwrap();
                })
            } else {
                *bytes.last_mut().unwrap() ^= 1;
                fs::write(&target, bytes)
            };
            match change {
                Ok(()) => replaced.set(true),
                #[cfg(windows)]
                Err(e) => assert!(matches!(e.raw_os_error(), Some(5 | 32)), "{e}"),
                #[cfg(not(windows))]
                Err(e) => panic!("{e}"),
            }
            Ok(())
        });
        if replaced.get() {
            assert!(result.is_err(), "{ext}");
        } else {
            assert_eq!(result.unwrap(), previous);
        }
        assert_eq!(prepare_reference(dir, NAME, 2.0, 1).unwrap(), previous);
    }
}

#[test]
fn missing_voice_returns_the_original_error_without_creating_a_cache() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        prepare_reference(dir.path(), "Missing", 3.0, 1).unwrap_err(),
        "no voice named Missing"
    );
    assert!(!dir.path().join(".work").exists());
}

#[test]
fn invalid_card_and_invalid_audio_errors_are_propagated() {
    let (dir, _) = voice(1.0, 16_000, 1);
    let card = dir.path().join(format!("{NAME}.json"));
    fs::write(&card, "{invalid").unwrap();
    assert!(prepare_reference(dir.path(), NAME, 3.0, 1)
        .unwrap_err()
        .contains(&card.display().to_string()));
    fs::remove_file(&card).unwrap();
    fs::write(dir.path().join(format!("{NAME}.wav")), b"invalid audio").unwrap();
    assert!(!prepare_reference(dir.path(), NAME, 3.0, 1).unwrap_err().is_empty());
    assert_eq!(fs::read_dir(dir.path().join(".work/refs")).unwrap().count(), 0);
}
