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
    assert_eq!(std::fs::read_dir(p.workspace.join(id)).unwrap().count(), 1);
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
fn large_book_reopens_after_save_and_package_restore_with_continuation() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut project = crate::speech::project::from_text("Book", "One paragraph.", "Narrator");
    project.settings.continuation = true;
    let template = project.chapters[0].blocks[0].clone();
    project.chapters[0].blocks = (0..6000).map(|n| {
        let mut block = template.clone();
        block.id = format!("{n:010}");
        block.text = format!("Paragraph {n}. {}", "A sentence of the book. ".repeat(6));
        block
    }).collect();
    let pid = crate::speech::project::new_id();
    crate::speech::save(&p.workspace, &pid, &project).unwrap();
    let opened = crate::speech::load(&p.workspace, &pid).unwrap();
    let before = crate::speech::jobs::keys_cached(&p, &opened);
    assert_eq!(before.len(), 6000);
    let (name, _) = pack(&p, &pid, false).unwrap();
    let bytes = std::fs::read(p.workspace.join(&pid).join("exports").join(name)).unwrap();
    let (restored, _) = unpack(&p, &bytes).unwrap();
    let loaded = crate::speech::load(&p.workspace, &restored).unwrap();
    assert_eq!(loaded.chapters, opened.chapters);
    assert_eq!(crate::speech::jobs::keys_cached(&p, &loaded), before);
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
fn imported_voice_keeps_current_takes_and_does_not_refresh_stale_ones() {
    let src = tempfile::tempdir().unwrap();
    let pa = paths(src.path());
    let voice = "Anna (book)";
    std::fs::create_dir_all(&pa.voices_dir).unwrap();
    std::fs::write(pa.voices_dir.join(format!("{voice}.wav")), b"voice").unwrap();
    std::fs::write(pa.voices_dir.join(format!("{voice}.lab")), b"original transcript").unwrap();
    let mut project = sp::from_text("Book", "Hello.\n\nGoodbye.", "Narrator");
    project.settings.engine = "drama3".into();
    project.settings.lang = "ru".into();
    project.settings.lang_voices.insert("en".into(), voice.into());
    for block in &mut project.chapters[0].blocks {
        block.lang = "en".into();
    }
    let keys = super::super::jobs::keys(&pa, &project);
    let takes = pa.workspace.join("book/takes");
    std::fs::create_dir_all(&takes).unwrap();
    for (index, block) in project.chapters[0].blocks.iter_mut().enumerate() {
        let file = format!("take-{index}.flac");
        std::fs::write(takes.join(&file), b"take").unwrap();
        let key = if index == 0 { keys[&block.id].clone() } else { "stale-before-packing".into() };
        block.active = Some(1);
        block.takes.push(sp::Take { n: 1, file, key, voice: voice.into(), ..Default::default() });
    }
    crate::speech::save(&pa.workspace, "book", &project).unwrap();
    let (name, _) = pack(&pa, "book", true).unwrap();
    let bytes = std::fs::read(pa.workspace.join("book/exports").join(name)).unwrap();

    let dest = tempfile::tempdir().unwrap();
    let pb = paths(dest.path());
    std::fs::create_dir_all(&pb.voices_dir).unwrap();
    std::fs::write(pb.voices_dir.join(format!("{voice}.wav")), b"voice").unwrap();
    std::fs::write(pb.voices_dir.join(format!("{voice}.txt")), b"different transcript").unwrap();
    let (id, added) = unpack(&pb, &bytes).unwrap();
    let copied = crate::speech::load(&pb.workspace, &id).unwrap();
    let local_name = format!("{voice} 2");
    assert_eq!(added, [local_name.clone()]);
    assert_eq!(copied.settings.lang_voices["en"], local_name);
    assert_eq!(crate::voices::read_transcript(&pb.voices_dir, &local_name).as_deref(), Some("original transcript"));
    let keys = super::super::jobs::keys(&pb, &copied);
    let statuses: Vec<_> = copied.blocks().map(|b| sp::status(&copied, b, &keys[&b.id])).collect();
    assert_eq!(statuses, ["ready", "stale"]);
    assert_eq!(copied.chapters[0].blocks[0].takes[0].voice, local_name);
}

#[test]
fn imported_linked_takes_follow_the_rebased_predecessor_even_after_a_voice_collision() {
    let src = tempfile::tempdir().unwrap();
    let p = paths(src.path());
    let voice = "Narrator";
    let engine = crate::engines::models::DRAMA_TTS;
    std::fs::create_dir_all(&p.voices_dir).unwrap();
    std::fs::write(p.voices_dir.join("Narrator.wav"), b"source voice").unwrap();
    std::fs::write(p.voices_dir.join("Narrator.txt"), b"source transcript").unwrap();
    let mut project = sp::from_text("Book", "Hello.\n\nGoodbye.", voice);
    project.settings.engine = engine.into();
    project.settings.lang = "en".into();
    project.settings.voice = Some(voice.into());
    let takes = p.workspace.join("book/takes");
    std::fs::create_dir_all(&takes).unwrap();
    for index in 0..2 {
        let block = &mut project.chapters[0].blocks[index];
        let file = format!("take-{index}.flac");
        std::fs::write(takes.join(&file), b"take").unwrap();
        block.match_previous = index == 1;
        block.active = Some(1);
        block.takes.push(sp::Take {
            n: 1, file, voice: voice.into(), engine: engine.into(), spoken: block.text.clone(),
            duration: 1.0, ..Default::default()
        });
        let block = &project.chapters[0].blocks[index];
        let key = super::super::jobs::block_key(&p, &project, block).unwrap();
        project.chapters[0].blocks[index].takes[0].key = key;
    }
    let original = super::super::jobs::keys(&p, &project);
    crate::speech::save(&p.workspace, "book", &project).unwrap();
    let (name, _) = pack(&p, "book", true).unwrap();
    let archive = std::fs::read(p.workspace.join("book/exports").join(name)).unwrap();

    for collision in [false, true] {
        let dest = tempfile::tempdir().unwrap();
        let p = paths(dest.path());
        if collision {
            std::fs::create_dir_all(&p.voices_dir).unwrap();
            std::fs::write(p.voices_dir.join("Narrator.wav"), b"other voice").unwrap();
        }
        let (id, _) = unpack(&p, &archive).unwrap();
        let copied = crate::speech::load(&p.workspace, &id).unwrap();
        assert_eq!(copied.settings.voice.as_deref(), Some(if collision { "Narrator 2" } else { voice }));
        assert!(copied.chapters[0].blocks[1].match_previous);
        let keys = super::super::jobs::keys(&p, &copied);
        for block in copied.blocks() {
            assert_eq!(block.takes[0].key, keys[&block.id]);
            assert_eq!(sp::status(&copied, block, &keys[&block.id]), "ready");
            if collision { assert_ne!(keys[&block.id], original[&block.id]); }
        }
    }
}

#[test]
fn project_assets_are_transferred_even_without_takes() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut project = sp::from_text("Book", "Hello", "Narrator");
    project.book = Some(sp::BookMeta { cover: Some("cover.png".into()), ..Default::default() });
    project.chapters[0].blocks[0].own_ref = Some(sp::OwnRef { file: "reference.wav".into(), ..Default::default() });
    project.tracks.push(sp::Track {
        id: "track".into(),
        clips: vec![sp::TrackClip { id: "clip".into(), file: "music.flac".into(), duration: 1.0, ..Default::default() }],
        ..Default::default()
    });
    crate::speech::save(&p.workspace, "book", &project).unwrap();
    let files = [("cover.png", b"cover".as_slice()), ("refs/reference.wav", b"reference"), ("media/music.flac", b"music")];
    for (path, bytes) in files {
        let target = p.workspace.join("book").join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, bytes).unwrap();
    }
    let (name, _) = pack(&p, "book", false).unwrap();
    let bytes = std::fs::read(p.workspace.join("book/exports").join(name)).unwrap();
    let (id, _) = unpack(&p, &bytes).unwrap();
    assert_eq!(crate::speech::load(&p.workspace, &id).unwrap(), project);
    for (path, bytes) in files {
        assert_eq!(std::fs::read(p.workspace.join(&id).join(path)).unwrap(), bytes);
    }
}
