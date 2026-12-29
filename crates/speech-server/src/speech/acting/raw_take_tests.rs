use super::*;
use crate::audio::wavio;
use crate::app::RequestContext;
use crate::performance::{features, types::{Availability, Storage}};
use crate::speech::acting_api::capture::open_test;
use crate::voices::record;
use std::fs;

#[test]
fn nonzero_cut_keeps_both_markers_once_and_maps_the_last_interval() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("raw.wav");
    for rate in [44100u32, 48000] {
        let mut signal = vec![0.0; rate as usize + 400];
        let from = 257;
        let to = from + rate as usize;
        for (i, value) in signal[from..to].iter_mut().enumerate() {
            *value = 0.12 * (i as f32 * std::f32::consts::TAU * 220.0 / rate as f32).sin();
        }
        signal[from] = 0.25;
        signal[to - 1] = -0.375;
        signal[to] = 0.625;
        wavio::write_mono_f32(&file, &signal, rate).unwrap();
        let native = read_wav(&file, [from, to], None, &|| Ok(())).unwrap();
        assert_eq!(native.pcm, signal[from..to]);
        assert_ne!(native.pcm[0], signal[from] * 0.5);
        assert_eq!(native.rate, rate);
        let analysis = features::analyze_rhythm(&native.pcm, native.rate).unwrap();
        assert_eq!(analysis.native_interval(native.cut, [to - rate as usize / 2, to]).unwrap(),
            [8000, analysis.samples]);
        assert!(analysis.native_interval(native.cut, [0, to - from]).is_err());
        assert!(confirmed(&signal, rate, native.cut, &|| Ok(())).is_err());
    }
}

fn fixture() -> (tempfile::TempDir, AppState, HeaderMap) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
    let state = AppState::new(root.path());
    let mut headers = HeaderMap::new();
    headers.insert("x-speech-window", "main".parse().unwrap());
    headers.insert("x-acting-editor", "one".parse().unwrap());
    open_test(&state, &mut headers);
    (root, state, headers)
}

#[tokio::test]
async fn private_hash_includes_unselected_prefix_and_requires_current_consent() {
    RequestContext::new("window:main".into(), None).run(async {
        let (_root, state, headers) = fixture();
        let ws = &state.workspace;
        let (book, mut wav, path) = storage::performance_tests::recording(ws, "book");
        let sample = &book.performance.as_ref().unwrap().samples.as_ref().unwrap()[0];
        storage::with_writer(ws, "book", 1, |_| {
            storage::save_samples(ws, "book", &book, &[(sample, &wav)])
        }).unwrap();
        let bind = |rev| Access::bind(&state, &headers, "book".into(), rev, "b17".into(), Some("a".into())).unwrap();
        let access = bind(2);
        let reader = Reader { state: &state, headers: &headers, access: &access, cancelled: &|| false };
        let native = reader.private(sample).unwrap();
        assert_eq!(native.cut, [48, 24048]);
        assert_eq!(native.pcm.len(), 24000);
        let first = wav.len() - 24048 * 2;
        wav[first] ^= 1;
        fs::write(&path, &wav).unwrap();
        assert_eq!(reader.private(sample).err().unwrap(), "decoded sample hash mismatch");
        fs::remove_file(&path).unwrap();
        assert!(reader.private(sample).is_err());
        wav[first] ^= 1;
        fs::write(&path, &wav).unwrap();
        speech::edit(ws, "book", |book| {
            book.performance.as_mut().unwrap().samples.as_mut().unwrap()[0].consent = false;
        }).unwrap();
        assert!(reader.private(sample).is_err());
        let access = bind(3);
        let current = Reader { access: &access, ..reader };
        let mut revoked = sample.clone();
        revoked.consent = false;
        assert!(current.private(&revoked).is_err());
        assert!(current.private(sample).is_err());
    }).await;
}

#[tokio::test]
async fn temporary_consumes_only_confirmed_frames_once() {
    let _serial = record::CAPTURE_TEST.lock().await;
    RequestContext::new("window:main".into(), None).run(async {
        let (_root, state, headers) = fixture();
        let book = speech::from_text("demo", "hello", "A");
        speech::save(&state.workspace, "book", &book).unwrap();
        let bind = || Access::bind(&state, &headers, "book".into(), 1,
            book.chapters[0].blocks[0].id.clone(), None).unwrap();
        let access = bind();
        let reader = Reader { state: &state, headers: &headers, access: &access, cancelled: &|| false };
        let mut draft = Draft::new(bind(), Purpose::Style, None, Storage::Session);
        let id = draft.id();
        draft.start(&state, &headers, id, Purpose::Style,
            record::Input::Synthetic(vec![0.125, 0.25], vec![-0.375, 0.5], false)).unwrap();
        let mut audio = draft.stop(&state, &headers, id, Purpose::Style).unwrap();
        audio.from = 1;
        audio.to = 3;
        let mut sample = PerformanceSample {
            id: id.to_string(), rev: 1, purpose: Purpose::Style, asset_id: None, audio,
            sample_lang: "en".into(), segments: vec![], transcript: None, quality: vec![],
            storage: Storage::Session, consent: false, availability: Availability::Detached, reading: None,
        };
        assert!(reader.temporary(&mut draft, &sample).is_err());
        sample.consent = true;
        let native = reader.temporary(&mut draft, &sample).unwrap();
        assert_eq!(native.cut, [1, 3]);
        assert_eq!(native.pcm, [0.25, -0.375]);
        assert!(reader.temporary(&mut draft, &sample).is_err());
    }).await;
}

#[tokio::test]
async fn exact_inactive_take_rechecks_source_and_revision_after_decode() {
    RequestContext::new("window:main".into(), None).run(async {
        let (_root, state, headers) = fixture();
        let mut book = speech::from_text("demo", "hello", "A");
        let block = &mut book.chapters[0].blocks[0];
        let id = block.id.clone();
        block.active = Some(1);
        block.takes = [1, 2].map(|n| speech::project::Take {
            n, file: format!("{n}.flac"), ..Default::default()
        }).into();
        speech::save(&state.workspace, "book", &book).unwrap();
        let dir = speech::jobs::takes_dir(&speech::api::paths(&state), "book");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("2.flac");
        let mut header = [0u8; 42];
        header[..8].copy_from_slice(b"fLaC\x80\0\0\x22");
        header[8..12].copy_from_slice(&[0, 16, 0, 16]);
        let packed = (48000u64 << 44) | (23 << 36) | 4;
        header[18..26].copy_from_slice(&packed.to_be_bytes());
        fs::write(&file, header).unwrap();
        let access = Access::bind(&state, &headers, "book".into(), 1, id, None).unwrap();
        let reader = Reader { state: &state, headers: &headers, access: &access, cancelled: &|| false };
        assert!(reader.take(1, [1, 4]).is_err());
        assert!(reader.take(3, [1, 4]).is_err());
        let decode = |wav: &Path| wavio::write_mono_f32(wav, &[0.0, 0.25, 0.0, -0.5], 48000).unwrap();
        let raw = reader.take_with(2, [1, 4], |_, wav, _, _, _| {
            decode(wav);
            Ok(())
        }).unwrap();
        assert_eq!(raw.pcm, [0.25, 0.0, -0.5]);
        assert!(reader.take_with(2, [1, 4], |_, wav, _, _, _| {
            decode(wav);
            fs::write(&file, b"other").unwrap();
            Ok(())
        }).is_err());
        fs::write(&file, header).unwrap();
        assert!(reader.take_with(2, [1, 4], |_, wav, _, _, _| {
            decode(wav);
            speech::edit(&state.workspace, "book", |book| book.name = "edited".into()).unwrap();
            Ok(())
        }).is_err());
    }).await;
}

#[test]
fn clipped_channel_and_nan_are_rejected_before_mixing() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("stereo.wav");
    for bad in [1.0, f32::NAN] {
        let mut writer = hound::WavWriter::create(&file, hound::WavSpec {
            channels: 2, sample_rate: 44100, bits_per_sample: 32, sample_format: hound::SampleFormat::Float,
        }).unwrap();
        writer.write_sample(bad).unwrap();
        writer.write_sample(-0.5f32).unwrap();
        writer.finalize().unwrap();
        assert!(read_wav(&file, [0, 1], None, &|| Ok(())).is_err());
    }
}

#[test]
fn invalid_bounds_short_read_and_midstream_cancel_fail_closed() {
    for rate in [0, 7999, 96001, u32::MAX] {
        assert!(validate(rate, [0, 1]).is_err());
    }
    for cut in [[1, 1], [2, 1], [0, usize::MAX], [0, 960001]] {
        assert!(validate(8000, cut).is_err());
    }
    assert!(validate(8000, [1, 960001]).is_ok());
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("take.wav");
    wavio::write_mono_f32(&file, &[0.125; 8192], 48000).unwrap();
    let count = std::cell::Cell::new(0);
    let result = read_wav(&file, [0, 8192], None, &|| {
        count.set(count.get() + 1);
        if count.get() == 3 { Err("cancelled".into()) } else { Ok(()) }
    });
    assert_eq!(result.err().unwrap(), "cancelled");
    assert!(read_wav(&file, [0, 8193], None, &|| Ok(())).is_err());
    let mut bytes = fs::read(&file).unwrap();
    bytes.pop();
    fs::write(&file, bytes).unwrap();
    assert!(read_wav(&file, [0, 8192], None, &|| Ok(())).is_err());
    fs::write(&file, []).unwrap();
    assert!(read_wav(&file, [0, 1], None, &|| Ok(())).is_err());
}
