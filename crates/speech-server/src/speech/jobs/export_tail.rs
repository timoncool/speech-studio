mod export_tail {
    use super::*;
    use crate::audio::wavio;

    const MP3_FRAME: usize = 1152;
    const ANCHOR_MS: usize = 80;
    const TAIL_MS: usize = 96;
    const AMPLITUDE: f32 = 0.4;
    const INPUT_FRAMES: [usize; 2] = [SR as usize / 2 + 137, 31 * SR as usize + 419];

    // Sweeps have a unique alignment, unlike a repeating tone. Generate the reference
    // at the decoder's own rate, independently of the exporter's resampler.
    fn sweep(rate: usize, ms: usize, from: f64, to: f64) -> Vec<f32> {
        let slope = (to - from) * 1000.0 / ms as f64;
        (0..ms * rate / 1000)
            .map(|i| {
                let t = i as f64 / rate as f64;
                let phase = std::f64::consts::TAU * t * (from + 0.5 * slope * t);
                AMPLITUDE * phase.sin() as f32
            })
            .collect()
    }

    fn signal(frames: usize, rate: usize) -> Vec<f32> {
        let mut samples = vec![0.0; frames];
        let anchor = sweep(rate, 32, 500.0, 3500.0);
        let start = ANCHOR_MS * rate / 1000;
        samples[start..start + anchor.len()].copy_from_slice(&anchor);
        let guard = sweep(rate, 32, 4000.0, 1000.0);
        let tail = sweep(rate, TAIL_MS, 1500.0, 4500.0);
        let end = frames - tail.len();
        samples[end - guard.len()..end].copy_from_slice(&guard);
        samples[end..].copy_from_slice(&tail);
        samples
    }

    fn export_wav(root: &Path, samples: &[f32], format: &str) -> PathBuf {
        let paths = SpeechPaths {
            repo_root: root.into(),
            workspace: root.join("ws"),
            voices_dir: root.join("voices"),
            models_root: root.join("models"),
        };
        let mut project = sp::from_text("Tail check", "One take.", "n");
        project.settings.loudness = "off".into();
        project.settings.tidy_pauses = false;
        project.settings.level_pieces = false;
        project.settings.breaths = false;
        project.settings.room_tone = false;
        project.chapters[0].blocks[0].pause_ms = None;
        assert!(project.fx_of(&project.chapters[0].blocks[0]).is_none());
        let keys = keys(&paths, &project);
        let pid = sp::new_id();
        let dir = takes_dir(&paths, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        let block = &mut project.chapters[0].blocks[0];
        let file = format!("{}-1.wav", block.id);
        let path = dir.join(&file);
        wavio::write_mono_f32(&path, samples, SR).unwrap();
        assert_eq!(wavio::take_audio(&path).unwrap(), wavio::TakeAudio::Wav(1));
        let duration = samples.len() as f64 / SR as f64;
        block.takes.push(Take {
            n: 1,
            file,
            text: block.text.clone(),
            key: keys[&block.id].clone(),
            bytes: std::fs::metadata(path).unwrap().len(),
            duration,
            ..Default::default()
        });
        block.active = Some(1);
        crate::speech::save(&paths.workspace, &pid, &project).unwrap();
        let opts = ExportOpts {
            format: format.into(),
            chapter: None,
            per_block: false,
            part_minutes: None,
            per_chapter: false,
            stems: false,
            allow_duration: false,
            allow_unvoiced: false,
            quality: Default::default(),
        };
        let made = export(&paths, &pid, &opts, &|_| {}).unwrap();
        assert_eq!(made["tag_problems"], json!([]));
        assert_eq!(made["duration"], duration);
        PathBuf::from(made["path"].as_str().unwrap())
    }

    fn decode(path: &Path, format: &str) -> (usize, [Vec<f32>; 2]) {
        let ffprobe = if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" };
        let probe = dub_core::proc::host_command(Path::new(ffprobe))
            .args(["-v", "error", "-protocol_whitelist", "file", "-show_streams", "-of", "json"])
            .arg(path)
            .output()
            .expect("start local ffprobe");
        assert!(probe.status.success() && probe.stderr.is_empty(),
            "ffprobe {}: {}", probe.status, String::from_utf8_lossy(&probe.stderr));
        let info: Value = serde_json::from_slice(&probe.stdout).unwrap();
        let stream = info["streams"].as_array().unwrap().iter()
            .find(|s| s["codec_type"] == "audio").expect("audio stream");
        assert_eq!(stream["codec_name"], format);
        assert_eq!(stream["channels"], 2);
        if format == "flac" {
            assert_eq!(stream["bits_per_raw_sample"], "24");
        }

        let ffmpeg = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
        let wav = path.with_extension("decoded.wav");
        let mut command = dub_core::proc::host_command(Path::new(ffmpeg));
        command.args(["-nostdin", "-v", "error", "-xerror", "-protocol_whitelist", "file", "-i"])
            .arg(path)
            .args(["-map", "0:a:0", "-c:a", "pcm_f32le"])
            .arg(&wav);
        let output = dub_core::proc::output(&mut command).expect("start local ffmpeg");
        assert!(output.status.success() && output.stderr.is_empty(),
            "ffmpeg {}: {}", output.status, String::from_utf8_lossy(&output.stderr));
        let mut reader = hound::WavReader::open(wav).unwrap();
        let rate = reader.spec().sample_rate;
        assert_eq!(reader.spec().channels, 2);
        assert_eq!(stream["sample_rate"], rate.to_string());
        assert_eq!(rate, if format == "mp3" { 48_000 } else { SR });
        let mut channels = [Vec::new(), Vec::new()];
        for (i, sample) in reader.samples::<f32>().enumerate() {
            let sample = sample.unwrap();
            assert!(sample.is_finite());
            channels[i % 2].push(sample);
        }
        let [left, right] = &channels;
        assert_eq!(left.len(), right.len());
        assert!(left.iter().zip(right).all(|(l, r)| (l - r).abs() < AMPLITUDE * 0.01));
        (rate as usize, channels)
    }

    fn energy(samples: &[f32]) -> f32 {
        samples.iter().map(|x| x * x).sum()
    }

    fn error_energy(samples: &[f32], reference: &[f32]) -> f32 {
        assert_eq!(samples.len(), reference.len());
        samples.iter().zip(reference).map(|(x, y)| (x - y).powi(2)).sum()
    }

    // Require at least 10 dB signal over error. At 1.5–4.5 kHz even the last
    // millisecond spans multiple half-cycles; a click or padding cannot match it.
    fn matches(samples: &[f32], reference: &[f32]) -> bool {
        error_energy(samples, reference) < 0.1 * energy(reference)
    }

    fn locate(samples: &[f32], reference: &[f32], expected: usize, radius: usize) -> Option<usize> {
        let (at, error) = (expected.saturating_sub(radius)..=expected + radius)
            .take_while(|at| at + reference.len() <= samples.len())
            .map(|at| (at, error_energy(&samples[at..at + reference.len()], reference)))
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        (error < 0.1 * energy(reference)).then_some(at)
    }

    #[derive(Debug)]
    struct Tail {
        start: Option<usize>,
        matched_ms: usize,
        energy_ratio: f32,
    }

    impl Tail {
        fn passes(&self, expected: usize) -> bool {
            self.start == Some(expected) && self.matched_ms == TAIL_MS
                && (0.5..=2.0).contains(&self.energy_ratio)
        }
    }

    fn measure_tail(samples: &[f32], expected: usize, tail: &[f32], ms: usize) -> Tail {
        let start = locate(samples, &tail[..16 * ms], expected, ms);
        let actual = &samples[expected..samples.len().min(expected + tail.len())];
        let matched_ms = actual.chunks_exact(ms).zip(tail.chunks_exact(ms))
            .take_while(|(chunk, reference)| matches(chunk, reference)).count();
        Tail { start, matched_ms, energy_ratio: energy(actual) / energy(tail) }
    }

    fn check_export(format: &str, frames: usize) {
        let root = tempfile::tempdir().unwrap();
        let source = signal(frames, SR as usize);
        let path = export_wav(root.path(), &source, format);
        let (rate, channels) = decode(&path, format);
        let ms = rate / 1000;
        let reference = signal(frames * rate / SR as usize, rate);
        let anchor = ANCHOR_MS * ms;
        let tail = reference.len() - TAIL_MS * ms;
        for (channel, samples) in channels.iter().enumerate() {
            let peak = samples.iter().map(|s| s.abs()).fold(0.0, f32::max);
            assert!((0.5 * AMPLITUDE..2.0 * AMPLITUDE).contains(&peak), "peak={peak}");
            let at = locate(samples, &reference[anchor..anchor + 32 * ms], anchor, 2 * MP3_FRAME)
                .expect("early sweep within two MP3 frames");
            let delay = at as isize - anchor as isize;
            let expected = tail.checked_add_signed(delay).unwrap();
            let end = expected + TAIL_MS * ms;
            // Everything before the final window must survive. Beyond it the decoder
            // may return up to two frames of padding, which do not count towards the marker.
            assert!((expected..=end + 2 * MP3_FRAME).contains(&samples.len()),
                "frames={} tail={expected}..{end}", samples.len());
            assert!(matches(&samples[expected - 32 * ms..expected], &reference[tail - 32 * ms..tail]),
                "guard sweep shifted or lost before the tail");
            let measured = measure_tail(samples, expected, &reference[tail..], ms);
            let passed = measured.passes(expected);
            let missing_frames = end.saturating_sub(samples.len());
            eprintln!(
                "{format} input={frames} ch={channel} frames={} Hz={rate} delay={delay} peak={peak:.5} \
                 expected_start={expected} expected_end={end} missing_frames={missing_frames} \
                 missing_ms={:.3} {measured:?} tail={}",
                samples.len(), missing_frames as f64 / ms as f64, if passed { "pass" } else { "fail" }
            );
            // MP3 is a baseline measurement, not an assertion that the current encoder keeps or loses the tail.
            if format == "flac" {
                assert!(passed);
                assert_eq!(delay, 0);
                assert_eq!(samples.len(), frames);
                // extract_audio goes through PCM16 before the 24-bit FLAC writer.
                assert!(samples.iter().zip(&source).all(|(x, y)| (x - y).abs() <= 2.0 / 32768.0));
                let cut = end - 12 * ms;
                assert!(!measure_tail(&samples[..cut], expected, &reference[tail..], ms).passes(expected));
                let mut padded = samples.clone();
                padded[cut..].fill(0.0);
                padded[end - 1] = AMPLITUDE;
                assert!(!measure_tail(&padded, expected, &reference[tail..], ms).passes(expected));
            }
        }
    }

    #[test]
    fn flac_keeps_the_final_sweep() {
        for frames in INPUT_FRAMES {
            check_export("flac", frames);
        }
    }

    #[test]
    fn mp3_tail_baseline() {
        for frames in INPUT_FRAMES {
            check_export("mp3", frames);
        }
    }
}
