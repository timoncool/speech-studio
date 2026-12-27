use super::*;

const LEGACY: &[u8] = br#"{
  "kind":"speech", "version":1, "name":"Legacy", "created":1700000123,
  "chapters":[{"id":"chapter-old", "blocks":[{
    "id":"block-old", "speaker":"Anna", "text":"Hello", "active":1,
    "takes":[{"n":1,"file":"old.flac","duration":1.25,"key":"legacy-key","created":1700000456}]
  }]}]
}"#;

fn paths(root: &std::path::Path) -> SpeechPaths {
    SpeechPaths {
        repo_root: root.into(),
        workspace: root.join("workspace"),
        voices_dir: root.join("voices"),
        models_root: root.join("models"),
    }
}

fn legacy_package(project: &[u8], extra: &[(&str, &[u8])]) -> Vec<u8> {
    let mut files = vec![("project.json", project)];
    files.extend_from_slice(extra);
    let manifest = serde_json::json!({
        "format":"speechproj", "version":1, "app_version":"0.1.0", "created":1700000123,
        "name":"Legacy", "engines":[{"id":"higgs"}], "with_audio":!extra.is_empty(), "voices":[],
        "assets":files.iter().map(|(path, bytes)| serde_json::json!({"path":path,"size":bytes.len(),"sha256":sha(bytes)})).collect::<Vec<_>>()
    });
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    out.start_file("manifest.json", options).unwrap();
    out.write_all(&serde_json::to_vec(&manifest).unwrap()).unwrap();
    for (name, bytes) in files {
        out.start_file(name, options).unwrap();
        out.write_all(bytes).unwrap();
    }
    out.finish().unwrap().into_inner()
}

#[test]
fn old_packages_keep_project_fields_and_defaults_through_the_new_storage() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let (id, voices) = unpack(&p, &legacy_package(LEGACY, &[])).unwrap();
    assert!(voices.is_empty());
    let project = crate::speech::load(&p.workspace, &id).unwrap();
    assert_eq!(project.created, 1_700_000_123);
    assert_eq!(project.settings.engine, "higgs");
    assert_eq!(project.settings.params.top_k, 50);
    let block = project.blocks().next().unwrap();
    assert_eq!(block.id, "block-old");
    assert_eq!(block.active, Some(1));
    assert_eq!(block.takes[0].key, "legacy-key");
    assert_eq!(block.takes[0].created, 1_700_000_456);
    assert_eq!(block.takes[0].bytes, 0);
    assert!(block.takes[0].engine.is_empty());
    assert_eq!(crate::app::revision(&id), 1);
    let dir = p.workspace.join(id);
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let entry = entry.unwrap();
        assert!(entry.file_type().unwrap().is_file(), "{}", entry.path().display());
        names.push(entry.file_name().into_string().unwrap());
    }
    names.sort();
    assert_eq!(names, [".project.rev", "project.json"]);
    assert_eq!(std::fs::read(dir.join(".project.rev")).unwrap(), b"1");
}

#[test]
fn invalid_package_projects_are_refused_before_voice_import_or_audio_publication() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut project: serde_json::Value = serde_json::from_slice(LEGACY).unwrap();
    let block = project["chapters"][0]["blocks"][0].clone();
    project["chapters"][0]["blocks"].as_array_mut().unwrap().push(block);
    let bytes = serde_json::to_vec(&project).unwrap();
    let archive = legacy_package(&bytes, &[("voices.zip", b"invalid voices zip"), ("audio/old.flac", b"audio")]);
    let error = unpack(&p, &archive).unwrap_err();
    assert_eq!(error, "block id \"block-old\" is empty or repeated");
    assert!(!p.voices_dir.exists());
    assert!(!p.workspace.exists());
}

#[test]
fn audio_packages_round_trip_take_bytes_keys_and_active_selection() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let audio = b"opaque archived take bytes";
    let (id, _) = unpack(&p, &legacy_package(LEGACY, &[("audio/old.flac", audio)])).unwrap();
    let before = crate::speech::load(&p.workspace, &id).unwrap();
    let (name, _) = pack(&p, &id, true).unwrap();
    let bytes = std::fs::read(p.workspace.join(&id).join("exports").join(name)).unwrap();
    let other = tempfile::tempdir().unwrap();
    let dest = paths(other.path());
    let (copied, _) = unpack(&dest, &bytes).unwrap();
    assert_eq!(crate::speech::load(&dest.workspace, &copied).unwrap(), before);
    assert_eq!(std::fs::read(dest.workspace.join(copied).join("takes/old.flac")).unwrap(), audio);
}

#[test]
fn interrupted_second_import_keeps_the_original_audio_project() {
    use std::fs;

    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let audio = b"original take";
    let mut archive = legacy_package(LEGACY, &[("audio/old.flac", audio)]);
    let (id, _) = unpack(&p, &archive).unwrap();
    let dir = p.workspace.join(&id);
    let before = crate::speech::load(&p.workspace, &id).unwrap();
    let project = fs::read(dir.join("project.json")).unwrap();
    let revision = fs::read(dir.join(".project.rev")).unwrap();

    archive.truncate(archive.len() / 2);
    assert!(unpack(&p, &archive).is_err());
    let projects: Vec<_> = fs::read_dir(&p.workspace).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(projects, [dir.clone()]);
    assert!(!p.voices_dir.exists());
    assert_eq!(fs::read(dir.join(".project.rev")).unwrap(), revision);
    assert_eq!(crate::app::revision(&id), 1);
    assert_eq!(fs::read(dir.join("project.json")).unwrap(), project);
    assert_eq!(fs::read(dir.join("takes/old.flac")).unwrap(), audio);
    assert_eq!(fs::read_dir(dir.join("takes")).unwrap().count(), 1);
    let after = crate::speech::load(&p.workspace, &id).unwrap();
    assert_eq!(after, before);
    let block = after.blocks().next().unwrap();
    assert_eq!(block.active, Some(1));
    assert_eq!(block.takes[0].key, "legacy-key");
}

#[test]
fn a_project_package_carries_the_dictionary_and_restores_it() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut project = crate::speech::project::from_text("Book", "Hello", "Narrator");
    project.dictionary = vec![crate::text::pron_dict::Entry {
        id: "e1".into(),
        find: "замок".into(),
        say: "з+амок".into(),
        ..Default::default()
    }];
    let pid = crate::speech::project::new_id();
    crate::speech::save(&p.workspace, &pid, &project).unwrap();
    let (name, _) = pack(&p, &pid, false).unwrap();
    let bytes = std::fs::read(p.workspace.join(&pid).join("exports").join(name)).unwrap();
    let (restored, _) = unpack(&p, &bytes).unwrap();
    let loaded = crate::speech::load(&p.workspace, &restored).unwrap();
    assert_eq!(loaded.dictionary.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["e1"]);
}

#[test]
fn resources_survive_with_and_without_generated_takes() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let dir = p.workspace.join("book");
    let mut project = sp::from_text("Book", "First.\n\nSecond.", "Narrator");
    project.book = Some(sp::BookMeta { cover: Some("cover.png".into()), ..Default::default() });
    for id in ["z", "a"] {
        project.dictionary.push(crate::text::pron_dict::Entry {
            id: id.into(), find: id.into(), say: "word".into(), note: "пометка".into(),
            source: "book".into(), review: "approved".into(), ..Default::default()
        });
    }
    let mut track = sp::Track { id: "track".into(), ..Default::default() };
    for b in &mut project.chapters[0].blocks {
        b.own_ref = Some(sp::OwnRef { file: "мой голос.wav".into(), ..Default::default() });
        track.clips.push(sp::TrackClip {
            id: b.id.clone(), file: "дождь 1.mp3".into(), duration: 2.0, ..Default::default()
        });
    }
    project.tracks.push(track);
    let b = &mut project.chapters[0].blocks[0];
    b.takes.push(sp::Take { n: 1, file: "one.wav".into(), duration: 1.0, ..Default::default() });
    b.active = Some(1);
    b.pinned = Some(1);
    b.review = "approved".into();
    b.approved_take = Some(1);
    b.approved_take_inferred = true;
    b.error = Some(sp::BlockError { key: "old".into(), text: "failed".into() });
    b.ab.push(sp::AbVote { sides: vec![sp::AbSide { take: 1, ..Default::default() }], picked: Some(0) });
    project.chapters[0].blocks[1].review = "fix".into();
    crate::speech::save(&p.workspace, "book", &project).unwrap();
    assert!(pack(&p, "book", false).is_err());
    assert!(!dir.join("exports").exists());
    std::fs::create_dir(dir.join("takes")).unwrap();
    crate::audio::wavio::write_mono_f32(&dir.join("takes/one.wav"), &[0.1; 24_000], 24_000).unwrap();
    let take = std::fs::read(dir.join("takes/one.wav")).unwrap();
    let resources: [(&str, &[u8]); 4] = [
        ("refs/мой голос.wav", b"ref"), ("media/дождь 1.mp3", b"music"),
        ("cover.png", b"image"), ("takes/one.wav", &take),
    ];
    for (path, data) in resources {
        std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        std::fs::write(dir.join(path), data).unwrap();
    }
    std::fs::write(dir.join("media/private.wav"), "private").unwrap();
    for audio in [false, true] {
        let (name, _) = pack(&p, "book", audio).unwrap();
        let bytes = std::fs::read(dir.join("exports").join(name)).unwrap();
        let zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        assert_eq!(zip.len(), 5 + usize::from(audio));
        let (id, _) = unpack(&p, &bytes).unwrap();
        let mut expected = project.clone();
        if !audio {
            let b = &mut expected.chapters[0].blocks[0];
            b.active = None;
            b.pinned = None;
            b.approved_take = None;
            b.approved_take_inferred = false;
            b.error = None;
            b.review.clear();
            b.ab.clear();
            b.takes.clear();
            assert!(!p.workspace.join(&id).join("takes").exists());
        }
        assert_eq!(crate::speech::load(&p.workspace, &id).unwrap(), expected);
        assert_eq!(crate::speech::load(&p.workspace, "book").unwrap(), project);
        for (path, data) in resources.into_iter().take(3 + usize::from(audio)) {
            assert_eq!(std::fs::read(p.workspace.join(&id).join(path)).unwrap(), data);
        }
    }
}

#[test]
fn bad_resources_never_reach_the_voice_library_or_workspace() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    std::fs::create_dir_all(&p.voices_dir).unwrap();
    let voice = p.voices_dir.join("Anna.wav");
    crate::audio::wavio::write_mono_f32(&voice, &[0.1; 2400], 24_000).unwrap();
    let voices = crate::voices::http::export_zip(&p.voices_dir, &["Anna".into()]).unwrap();
    crate::audio::wavio::write_mono_f32(&voice, &[0.5; 2400], 24_000).unwrap();
    let original = std::fs::read(&voice).unwrap();
    let mut project = sp::from_text("Book", "Hello.", "Narrator");
    project.settings.voice = Some("Anna".into());
    crate::speech::save(&p.workspace, "existing", &project).unwrap();
    let saved = std::fs::read(p.workspace.join("existing/project.json")).unwrap();
    for case in ["size", "byte", "undeclared", "missing", "link", "duplicate", "alias", "extra",
                 "C:bad.wav", "../bad.wav", "a\\b.wav", "CON.wav", "bad.wav.", "bad:stream.wav"] {
        let file = if case.contains('.') { case } else { "one.wav" };
        let reference = if case == "link" { "other.wav" } else { file };
        project.chapters[0].blocks[0].own_ref = Some(sp::OwnRef { file: reference.into(), ..Default::default() });
        let json = serde_json::to_vec(&project).unwrap();
        let path = format!("refs/{file}");
        let mut files: Vec<(&str, &[u8])> = vec![("project.json", &json), ("voices.zip", &voices), (&path, b"ref")];
        match case {
            "duplicate" => files.push(("refs/two.wav", b"ref")),
            "alias" => files.push(("refs/ONE.wav", b"ref")),
            "extra" => files.push(("book.json", b"private")),
            _ => {}
        }
        let mut assets: Vec<_> = files.iter().map(|(path, data)| Asset {
            path: path.to_string(), size: data.len() as u64, sha256: sha(data),
        }).collect();
        match case {
            "size" => assets[2].size += 1,
            "byte" => files[2].1 = b"ReF",
            "undeclared" | "duplicate" => { assets.pop(); }
            "missing" => { files.pop(); }
            _ => {}
        }
        let manifest = serde_json::json!({
            "format":FORMAT, "version":2, "app_version":"1", "created":1, "name":"Book",
            "engines":[{"id":"higgs"}], "with_audio":false, "voices":["Anna"], "assets":assets
        });
        let manifest = serde_json::to_vec(&manifest).unwrap();
        files.push(("manifest.json", &manifest));
        let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in files {
            out.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            out.write_all(bytes).unwrap();
        }
        let mut bytes = out.finish().unwrap().into_inner();
        if case == "duplicate" {
            for _ in 0..2 {
                let at = bytes.windows(12).position(|w| w == b"refs/two.wav").unwrap();
                bytes[at..at + 12].copy_from_slice(b"refs/one.wav");
            }
        }
        assert!(unpack(&p, &bytes).is_err(), "{case}");
        assert_eq!(std::fs::read(&voice).unwrap(), original);
        assert_eq!(std::fs::read_dir(&p.voices_dir).unwrap().count(), 1, "{case}");
        assert_eq!(std::fs::read_dir(&p.workspace).unwrap().count(), 1, "{case}");
        assert_eq!(std::fs::read(p.workspace.join("existing/project.json")).unwrap(), saved);
    }
}
