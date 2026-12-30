use super::export::{book, options, PCM};
use std::fs;

#[test]
fn request_preserves_joined_pcm_and_boundary_metadata() {
    let root = tempfile::tempdir().unwrap();
    let (p, pid, mut project) = book(root.path(), "# Один\nFirst.\n# Два\nSecond.\n# Три\nThird.", &[]);
    project.name = "Книга".into();
    project.settings.timeline = true;
    project.settings.room_tone = true;
    for (chapter, at) in project.chapters.iter_mut().zip([0.0, 0.75, 60.5]) {
        chapter.blocks[0].start = Some(at);
    }
    project.chapters[1].blocks[0].cut_previous = true;
    let keys = keys_checked(&p, &project).unwrap();
    for chapter in &mut project.chapters {
        let b = &mut chapter.blocks[0];
        b.takes[0].key = keys[&b.id].clone();
    }
    crate::speech::save(&p.workspace, &pid, &project).unwrap();
    let run = |opts: ExportOpts| export_request(&p, &pid, &opts, &ExportRequest::default(), &|_| {}).unwrap();
    let pcm = |part: &Value| {
        let mut reader = hound::WavReader::open(part["path"].as_str().unwrap()).unwrap();
        assert_eq!(reader.spec().sample_rate, SR);
        reader.samples::<i16>().collect::<Result<Vec<_>, _>>().unwrap()
    };
    let joined = run(options());
    let reference = pcm(&joined);
    let chapters = run(ExportOpts { per_chapter: true, ..options() });
    let minutes = run(ExportOpts { part_minutes: Some(1), ..options() });
    assert_eq!(chapters["marks"], minutes["marks"]);
    assert_eq!(chapters["marks"][0]["end"], 0.75);
    for made in [&chapters, &minutes] {
        let parts = made["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 3);
        let mut offset = 0;
        for (i, part) in parts.iter().enumerate() {
            assert_eq!(part["duration"], [0.75, 59.75, 1.0][i]);
            assert_eq!(part["marks"], chapters["parts"][i]["marks"]);
            assert_eq!(part["marks"][0]["start"], 0.0);
            let audio = pcm(part);
            assert!(audio == reference[offset..offset + audio.len()]);
            offset += audio.len();
        }
        assert_eq!(offset, reference.len());
    }
    assert_eq!(chapters["parts"][1]["chapter_title"], "Два");
    assert_eq!(minutes["parts"][1]["part_number"], 2);
}

#[test]
fn programme_filters_match_across_fft_and_meter_pages() {
    let root = tempfile::tempdir().unwrap();
    let mut samples: Vec<_> = (0..310_017).map(|i| (i as f32 * 0.071).sin() * 0.04).collect();
    samples[262_143..262_145].fill(0.98);
    let mut file = paged::Disk::new(root.path()).unwrap();
    file.write(0, &samples).unwrap();
    let mut mix = paged::Mix::Disk(file);
    let expected = crate::audio::loudness::level(&mut samples, SR, -16.0, -2.0, true).unwrap();
    assert_eq!(mix.level(-16.0, -2.0).unwrap(), expected);
    assert!(mix.part(0, samples.len()).unwrap().as_ref() == samples.as_slice());
}

#[test]
fn request_peak_tracks_one_chapter_not_book_length() {
    let peak = |count: usize| {
        let root = tempfile::tempdir().unwrap();
        let script = (1..=count).map(|n| format!("# Chapter {n}\nLine.\n")).collect::<String>();
        let (p, pid, mut project) = book(root.path(), &script, &[]);
        let shared = project.chapters[0].blocks[0].takes[0].file.clone();
        for chapter in &mut project.chapters {
            chapter.blocks[0].pause_ms = Some(6000);
            chapter.blocks[0].takes[0].file = shared.clone();
        }
        let keys = keys_checked(&p, &project).unwrap();
        for chapter in &mut project.chapters {
            let b = &mut chapter.blocks[0];
            b.takes[0].key = keys[&b.id].clone();
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let opts = ExportOpts { per_chapter: true, ..options() };
        crate::alloc_meter::peak_of(|| {
            let made = export_request(&p, &pid, &opts, &ExportRequest::default(), &|_| {}).unwrap();
            assert_eq!(made["parts"].as_array().unwrap().len(), count);
            assert_eq!(made["duration"], (7 * count) as f64);
        })
    };
    let short = peak(4);
    let long = peak(20);
    assert!(long < short + 3 * 1024 * 1024, "4 chapters: {short}, 20 chapters: {long}");
    assert!(long < 20 * 7 * SR as usize * 4, "peak: {long}");
}

#[tokio::test]
async fn cancellation_and_encode_error_discard_private_pcm_and_staged_parts() {
    use crate::jobs::{JobKind, JobMeta, JobQueue};
    use std::time::Duration;
    let root = tempfile::tempdir().unwrap();
    let (p, pid, _) = book(root.path(), "# One\nFirst.\n# Two\nSecond.", &[]);
    let opts = ExportOpts { per_chapter: true, ..options() };
    let dir = p.workspace.join(&pid);
    let exports = dir.join("exports");
    fs::create_dir_all(&exports).unwrap();
    fs::write(exports.join("Book.wav"), b"previous").unwrap();
    let clean = || {
        assert_eq!(fs::read(exports.join("Book.wav")).unwrap(), b"previous");
        assert_eq!(fs::read_dir(&exports).unwrap().count(), 1);
        assert!(!fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("export-")));
    };
    let failed = ExportCodec { encode: |_, _, _, _, _, _| Err("encode failure".into()), ..PCM };
    assert_eq!(export_with(&p, &pid, &opts, &|_| {}, &failed).unwrap_err(), "encode failure");
    clean();
    let queue = JobQueue::new();
    let meta = JobMeta::new(JobKind::Export, Some(&pid));
    let (ready, mut reached) = tokio::sync::mpsc::unbounded_channel();
    let (resume, gate) = std::sync::mpsc::channel();
    let id = queue.enqueue(meta, Box::new(move |progress| {
        export_request(&p, &pid, &opts, &ExportRequest::default(), &|event| {
            let second = event["stage"] == "speech_export" && event["pct"] == 96;
            progress(event);
            if second {
                ready.send(()).unwrap();
                gate.recv_timeout(Duration::from_secs(10)).unwrap();
            }
        })
    })).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), reached.recv()).await.unwrap().unwrap();
    // A part was already announced and is durable. Cancellation must keep it
    // byte-for-byte intact, but must never publish the next part or manifest.
    let snapshot = || fs::read_dir(&exports).unwrap().map(|entry| {
        let path = entry.unwrap().path();
        (path.file_name().unwrap().to_owned(), fs::read(&path).unwrap())
    }).collect::<std::collections::BTreeMap<_, _>>();
    let before = snapshot();
    assert!(before.contains_key(std::ffi::OsStr::new("01 Book - One.wav")));
    assert_eq!(queue.cancel(&id).await.unwrap()["status"], "cancelling");
    resume.send(()).unwrap();
    assert_eq!(queue.wait(&id, 10).await.unwrap()["status"], "cancelled");
    assert_eq!(snapshot(), before);
    assert_eq!(fs::read(exports.join("Book.wav")).unwrap(), b"previous");
    assert!(!exports.join("02 Book - Two.wav").exists());
    assert!(!exports.join("Book.sha256").exists());
    assert!(!fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("export-")));
}
