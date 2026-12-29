use super::*;
use crate::audio::wavio;
use crate::voices::voxcpm_train::Recipe;
use std::fs;

#[test]
fn sha256_lowercase_with_leading_zeros() {
    assert_eq!(sha(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(digest_hex(&[0; 32]), "0".repeat(64));
}

fn clip(id: &str) -> Clip {
    Clip { clip_id: id.into(), text: format!("Ёж, ещё́! {id}"), enabled: true, split: Split::Train, ref_clip_id: None }
}

fn manifest(clips: Vec<Clip>) -> Manifest {
    Manifest { request_id: "first".into(), consent: true, clips }
}

fn edit(request: &str, revision: u64, clips: Vec<Clip>) -> Edit {
    Edit { request_id: request.into(), expected_revision: revision, consent: true, clips }
}

fn part(id: &str, frames: usize) -> (String, Vec<u8>) {
    let mut samples = vec![0.; frames];
    for i in frames / 10..frames / 4 {
        samples[i] = 0.25;
    }
    samples[frames * 3 / 4] = 0.7;
    (id.into(), wavio::encode_wav(&samples, 16000, 1))
}

fn setup() -> (tempfile::TempDir, Store, String) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let data = store.import(manifest(vec![clip("a")]), vec![part("a", 8000)]).unwrap();
    (dir, store, data.summary.dataset_id)
}

fn failure<T>(result: Result<T>) -> Error {
    result.err().expect("expected rejection")
}

#[test]
fn stereo_rates_and_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    assert!(store.list().unwrap().is_empty());
    assert!(!dir.path().join("training").exists());
    let mut clips: Vec<_> = (0..8).map(|i| clip(&format!("c{i}"))).collect();
    clips[2].split = Split::Holdout;
    clips[0].ref_clip_id = Some("c3".into());
    let parts = (0..8).rev().map(|i| {
        let rate = if i % 2 == 0 { 44100 } else { 48000 };
        let stereo = [0.05 * i as f32, 0.5].repeat(rate);
        (format!("c{i}"), wavio::encode_wav(&stereo, rate as i32, 2))
    }).collect();
    let data = store.import(manifest(clips.clone()), parts).unwrap();
    let id = &data.summary.dataset_id;
    let prepared = store.prepare(id, 1, 46).unwrap();
    let run = store.finetune(&prepared, Recipe { max_patches: 46, ..Recipe::default() }).unwrap();
    assert_eq!((run.kept_rows, run.eval_rows), (8, 1));
    assert!(prepared.warnings.is_empty());
    let mut expected = String::from("wav\ttext\tref_wav\n");
    for i in [0, 1, 3, 4, 5, 6, 7, 2] {
        let reference = if i == 0 { "3.wav" } else { "" };
        expected.push_str(&format!("{i}.wav\t{}\t{reference}\n", clips[i].text));
        let info = &data.clips[i];
        assert_eq!(info.sample_rate, if i % 2 == 0 { 44100 } else { 48000 });
        assert_eq!(info.frames, info.sample_rate as usize);
        let wav = run.manifest.parent().unwrap().join(format!("{i}.wav"));
        assert_eq!(hound::WavReader::open(&wav).unwrap().spec().channels, 1);
        let (samples, rate) = wavio::read_mono_f32(&wav).unwrap();
        assert_eq!((samples.len(), rate), (16000, 16000));
        assert!((samples[0] - (0.025 * i as f32 + 0.25)).abs() < 0.001);
    }
    assert_eq!(fs::read_to_string(run.manifest).unwrap(), expected);
}

#[test]
fn full_frames_caps_and_ref() {
    for (limit, frames) in [(38, 97280), (46, 117760)] {
        for extra in [0, 1] {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path());
            let n = frames + extra;
            let input = part("long", n);
            let original = input.1.clone();
            let mut clips = vec![clip("short"), clip("long")];
            clips[0].ref_clip_id = Some("long".into());
            let data = store.import(manifest(clips.clone()), vec![input, part("short", 1000)]).unwrap();
            let id = &data.summary.dataset_id;
            assert_eq!(data.clips[1].frames, n);
            assert_eq!(data.clips[1].patches, limit as usize + extra);
            assert!(data.clips[1].warnings.iter().any(|w| w == "long_pause"));
            let catalog = store.catalog(false).unwrap();
            let snapshot = catalog.find(id, None).unwrap().load(&catalog.root).unwrap();
            assert_eq!(snapshot.audio["long"].source_sha, sha(&original));
            assert_eq!(snapshot.audio["long"].frames_16k, n);
            assert_eq!(store.wav(id, 1, "long").unwrap(), original);
            if extra == 1 {
                let e = failure(store.prepare(id, 1, limit));
                assert_eq!(e.code, "ref_over_cap");
                assert_eq!(e.clip_id.as_deref(), Some("long"));
                clips[0].ref_clip_id = None;
                store.revise(id, edit("target", 1, clips)).unwrap();
                assert_eq!(failure(store.prepare(id, 2, limit)).code, "target_over_cap");
            }
            let cap = limit + extra as u32;
            let prepared = store.prepare(id, 1, cap).unwrap();
            let run = store.finetune(&prepared, Recipe { max_patches: cap, ..Recipe::default() }).unwrap();
            let path = run.manifest.parent().unwrap().join("1.wav");
            assert_eq!(wavio::read_mono_f32(&path).unwrap().0.len(), n);
            assert_eq!(fs::read_to_string(run.manifest).unwrap(),
                "wav\ttext\tref_wav\n0.wav\tЁж, ещё́! short\t1.wav\n1.wav\tЁж, ещё́! long\t\n");
            assert_eq!(store.wav(id, 1, "long").unwrap(), original);
        }
    }
}

#[test]
fn malformed_and_dead_audio() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let path = dir.path().join("nan.wav");
    wavio::write_mono_f32(&path, &[0.1, f32::NAN], 16000).unwrap();
    let mut truncated = part("a", 100).1;
    truncated.truncate(100);
    let mut broken = part("a", 100).1;
    broken[22..24].fill(0);
    let mut unfinished = part("a", 100).1;
    unfinished[40..44].fill(0);
    for bytes in [fs::read(path).unwrap(), truncated, broken, unfinished, vec![0; 36]] {
        assert!(store.import(manifest(vec![clip("a")]), vec![("a".into(), bytes)]).is_err());
    }
    let parts = vec![("a".into(), wavio::encode_wav(&[0.; 8000], 16000, 1)),
        ("b".into(), wavio::encode_wav(&[1.; 8000], 16000, 1))];
    let data = store.import(manifest(vec![clip("a"), clip("b")]), parts).unwrap();
    assert!(data.clips[0].warnings.contains(&"silence".into()));
    assert!(data.clips[1].warnings.contains(&"clipping".into()));
    assert_eq!(failure(store.prepare(&data.summary.dataset_id, 1, 38)).code, "silence");
}

#[test]
fn ids_pairs_and_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    for id in ["", "..", "a:b", "C:\\x", "/dev", "manifest", "Nul", "COM1", "я"] {
        assert!(store.import(manifest(vec![clip(id)]), vec![part(id, 200)]).is_err());
    }
    for parts in [vec![], vec![part("b", 200)], vec![part("a", 200), part("a", 200)],
        vec![part("a", 200), part("b", 200)]] {
        assert!(store.import(manifest(vec![clip("a")]), parts).is_err());
    }
    assert!(store.import(manifest(vec![clip("a"), clip("a")]), vec![part("a", 200)]).is_err());
    for text in [" ", "a\t", "a\nb", "\r", "a\0"] {
        let mut a = clip("a");
        a.text = text.into();
        assert_eq!(failure(store.import(manifest(vec![a]), vec![part("a", 200)])).code, "invalid_text");
    }
    let data = store.import(manifest(vec![clip("a"), clip("A")]), vec![part("A", 201), part("a", 200)]).unwrap();
    assert_eq!(store.wav(&data.summary.dataset_id, 1, "A").unwrap(), part("A", 201).1);
}

#[test]
fn split_and_pcm_leaks() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let parts = vec![part("a", 8000), part("b", 7000)];
    let mut a = clip("a");
    let mut b = clip("b");
    b.split = Split::Holdout;
    assert!(store.import(manifest(vec![b.clone()]), vec![parts[1].clone()]).is_err());
    for reference in ["a", "b", "absent"] {
        a.ref_clip_id = Some(reference.into());
        assert!(store.import(manifest(vec![a.clone(), b.clone()]), parts.clone()).is_err());
    }
    let stereo = [0.4; 16000];
    let copies = vec![("a".into(), wavio::encode_wav(&stereo[..8000], 16000, 1)),
        ("b".into(), wavio::encode_wav(&stereo, 16000, 2))];
    assert_eq!(failure(store.import(manifest(vec![clip("a"), b.clone()]), copies.clone())).code, "split_duplicate");
    a.ref_clip_id = Some("b".into());
    b.split = Split::Train;
    assert_eq!(failure(store.import(manifest(vec![a.clone(), b.clone()]), copies)).code, "invalid_ref");
    b.enabled = false;
    assert_eq!(failure(store.import(manifest(vec![a, b]), parts)).code, "invalid_ref");
}

#[test]
fn revisions_replay_and_consent() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let mut clips = vec![clip("a"), clip("b")];
    let mut parts = vec![part("a", 3000), part("b", 4000)];
    let mut request = manifest(clips.clone());
    request.consent = false;
    assert_eq!(failure(store.import(request, parts.clone())).code, "consent_required");
    let data = store.import(manifest(clips.clone()), parts.clone()).unwrap();
    let id = &data.summary.dataset_id;
    parts.reverse();
    let old = store.prepare(id, 1, 38).unwrap();
    let original = fs::read(store.finetune(&old, Recipe::default()).unwrap().manifest).unwrap();
    let store = Store::new(dir.path());
    assert_eq!(&store.import(manifest(clips.clone()), parts.clone()).unwrap().summary.dataset_id, id);
    parts[0] = part("b", 4001);
    assert_eq!(failure(store.import(manifest(clips.clone()), parts)).code, "request_conflict");
    clips.reverse();
    clips[1].enabled = false;
    clips[0].text = "Правка".into();
    for _ in 0..2 {
        assert_eq!(store.revise(id, edit("second", 1, clips.clone())).unwrap().summary.revision, 2);
    }
    assert_eq!(fs::read(store.finetune(&old, Recipe::default()).unwrap().manifest).unwrap(), original);
    let single = store.prepare(id, 2, 38).unwrap();
    assert_eq!(single.warnings, ["no_holdout"]);
    let run = store.finetune(&single, Recipe::default()).unwrap();
    assert_eq!((run.kept_rows, run.eval_rows), (1, 0));
    assert_eq!(fs::read_to_string(run.manifest).unwrap(), "wav\ttext\tref_wav\n1.wav\tПравка\t\n");
    assert!(!run.manifest.parent().unwrap().join("0.wav").exists());
    let store = Store::new(dir.path());
    assert_eq!(store.read(id, None).unwrap().clips[0].clip.text, "Правка");
    let initial = store.read(id, Some(1)).unwrap();
    let restored: Vec<_> = initial.clips.into_iter().map(|info| info.clip).collect();
    assert_eq!(restored[1].text, clip("b").text);
    assert!(store.revise(id, edit("missing", 2, vec![clip("a")])).is_err());
    let mut revoke = edit("third", 2, restored);
    revoke.consent = false;
    store.revise(id, revoke).unwrap();
    assert_eq!(store.history(id).unwrap().len(), 3);
    assert_eq!(store.list().unwrap()[0].train_count, 2);
    assert_eq!(failure(store.prepare(id, 1, 38)).code, "consent_required");
    assert_eq!(failure(store.finetune(&old, Recipe::default())).code, "consent_required");
}

#[test]
fn cas_and_failed_publish() {
    let (dir, store, id) = setup();
    let index = store.catalog(false).unwrap().root.join("catalog");
    let original = fs::read(&index).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let lock = index.with_file_name("writer.lock");
        fs::remove_file(&lock).unwrap();
        symlink(&index, &lock).unwrap();
        assert_eq!(failure(store.revise(&id, edit("fail", 1, vec![clip("a")]))).code, "unsafe_path");
        fs::remove_file(lock).unwrap();
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = fs::File::options().read(true).share_mode(1).open(&index).unwrap();
        assert_eq!(failure(store.revise(&id, edit("fail", 1, vec![clip("a")]))).code, "atomic_write");
        drop(lock);
    }
    assert_eq!(fs::read(&index).unwrap(), original);
    let barrier = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
        ["one", "two"].map(|request| {
            let store = Store::new(dir.path());
            let id = &id;
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                store.revise(id, edit(request, 1, vec![clip("a")]))
            })
        }).map(|thread| thread.join().unwrap())
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let conflict = results.into_iter().find_map(|r| r.err()).unwrap();
    assert_eq!(conflict.current_revision, Some(2));
    assert_eq!(Store::new(dir.path()).history(&id).unwrap().len(), 2);
}

#[test]
fn damaged_attempt_and_snapshot() {
    let (_dir, store, id) = setup();
    assert!(store.prepare(&id, 1, 0).is_err());
    let prepared = store.prepare(&id, 1, 38).unwrap();
    assert!(store.finetune(&prepared, Recipe { max_patches: 46, ..Recipe::default() }).is_err());
    let manifest = store.finetune(&prepared, Recipe::default()).unwrap().manifest;
    let catalog = store.catalog(false).unwrap();
    let sources = catalog.sources(&id).unwrap();
    for path in [manifest.to_owned(), manifest.parent().unwrap().join("0.wav"), sources.join("0.wav"),
        sources.join("source-0.wav"), sources.join("snapshot.json")] {
        let bytes = fs::read(&path).unwrap();
        let mut damaged = bytes.clone();
        damaged[0] ^= 1;
        fs::write(&path, damaged).unwrap();
        assert_eq!(failure(store.finetune(&prepared, Recipe::default())).code, "checksum");
        fs::write(path, bytes).unwrap();
    }
}

#[test]
fn missing_ref_never_uses_voice() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let mut a = clip("a");
    a.ref_clip_id = Some("b".into());
    let data = store.import(manifest(vec![a, clip("b")]), vec![part("a", 8000), part("b", 7000)]).unwrap();
    let id = &data.summary.dataset_id;
    let voices = dir.path().join("voices");
    fs::create_dir(&voices).unwrap();
    let sources = store.catalog(false).unwrap().sources(id).unwrap();
    fs::rename(sources.join("source-1.wav"), voices.join("b.wav")).unwrap();
    let e = failure(store.prepare(id, 1, 38));
    assert_eq!(e.code, "missing_file");
    assert_eq!(e.clip_id.as_deref(), Some("b"));
}
