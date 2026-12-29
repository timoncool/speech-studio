use super::*;

struct Metered {
    file: std::fs::File,
    remaining: Option<u64>,
    short: bool,
    largest: usize,
}

impl Seek for Metered {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}

impl Read for Metered {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.largest = self.largest.max(buf.len());
        if let Some(left) = &mut self.remaining {
            if *left == 0 {
                return if self.short { Ok(0) } else { Err(std::io::Error::other("interrupted media")) };
            }
            let len = buf.len().min(*left as usize);
            let count = self.file.read(&mut buf[..len])?;
            *left -= count as u64;
            Ok(count)
        } else {
            self.file.read(buf)
        }
    }
}

#[test]
fn a_terminal_looking_signature_in_stored_audio_is_not_the_directory() {
    let stored = |data: &[u8]| {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("A.wav", zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
        zip.write_all(data).unwrap();
        zip.finish().unwrap().into_inner()
    };
    let mut payload = [0u8; 22];
    payload[..4].copy_from_slice(b"PK\x05\x06");
    let bytes = stored(&payload);
    let fake = bytes.windows(payload.len()).position(|window| window == payload).unwrap();
    let remaining = u16::try_from(bytes.len() - fake - payload.len()).unwrap();
    payload[20..].copy_from_slice(&remaining.to_le_bytes());
    let bytes = stored(&payload);
    let mut archive = CheckedZip::new(std::io::Cursor::new(&bytes)).unwrap();
    let mut audio = Vec::new();
    archive.copy("A.wav", &mut audio, None).unwrap();
    assert_eq!(audio, payload);
}

#[test]
fn the_index_rejects_oversized_variable_fields_before_decoding() {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("A.wav", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(b"audio").unwrap();
    let original = zip.finish().unwrap().into_inner();
    let central = original.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    for field in [28, 30, 32] {
        let mut bytes = original.clone();
        let mut end = bytes.split_off(bytes.len() - 22);
        let len = central + field;
        let old = u16::from_le_bytes(bytes[len..len+2].try_into().unwrap());
        bytes[len..len+2].copy_from_slice(&(old + 60000).to_le_bytes());
        bytes.resize(bytes.len() + 60000, b'a');
        end[12..16].copy_from_slice(&((bytes.len() - central) as u32).to_le_bytes());
        bytes.extend(end);
        assert_eq!(CheckedZip::new(std::io::Cursor::new(bytes)).err().unwrap(), "inconsistent ZIP central directory");
    }
}

#[test]
fn sparse_zip64_count_is_rejected_before_index_allocation() {
    let mut file = tempfile::tempfile().unwrap();
    let count = 2_000_000u64;
    let offset = count * 46;
    file.write_all(b"PK\x01\x02").unwrap();
    file.seek(std::io::SeekFrom::Start(offset)).unwrap();
    let mut record = [0u8; 56];
    record[..4].copy_from_slice(b"PK\x06\x06");
    record[4..12].copy_from_slice(&44u64.to_le_bytes());
    record[24..32].copy_from_slice(&count.to_le_bytes());
    record[32..40].copy_from_slice(&count.to_le_bytes());
    record[40..48].copy_from_slice(&offset.to_le_bytes());
    file.write_all(&record).unwrap();
    let mut locator = [0u8; 20];
    locator[..4].copy_from_slice(b"PK\x06\x07");
    locator[8..16].copy_from_slice(&offset.to_le_bytes());
    locator[16] = 1;
    file.write_all(&locator).unwrap();
    let mut end = [0u8; 22];
    end[..4].copy_from_slice(b"PK\x05\x06");
    end[8..20].fill(255);
    file.write_all(&end).unwrap();
    assert_eq!(CheckedZip::new(file).err().unwrap(), "inconsistent ZIP central directory");
}

#[test]
fn ntfs_non_files_are_not_voice_recordings() {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("A.wav", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(b"audio").unwrap();
    let mut bytes = zip.finish().unwrap().into_inner();
    let central = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    bytes[central + 5] = 10;
    for attributes in [0x80u32, 0x10, 0x400, 0x420, 8, 64] {
        bytes[central + 38..central + 42].copy_from_slice(&attributes.to_le_bytes());
        assert_eq!(CheckedZip::new(std::io::Cursor::new(&bytes)).is_ok(), attributes == 0x80);
    }
}

#[test]
fn zip64_sector_is_bounded_before_indexing() {
    for size in [32, 32768, 32769, 131072] {
        let mut archive = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        archive.set_raw_zip64_extensible_data_sector(vec![0; size].into_boxed_slice());
        archive.start_file("A.wav", zip::write::SimpleFileOptions::default()).unwrap();
        archive.write_all(b"audio").unwrap();
        let checked = CheckedZip::new(archive.finish().unwrap());
        if size > 32768 {
            assert_eq!(checked.err().unwrap(), "ZIP64 metadata too large");
        } else {
            checked.unwrap();
        }
    }
}

#[test]
fn stored_zip64_end_with_absolute_offsets_is_not_an_outer_candidate() {
    let build = |payload: &[u8]| {
        let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        out.start_file("audio/A.wav", zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
        out.write_all(payload).unwrap();
        out.finish().unwrap().into_inner()
    };
    let mut payload = [0; 98];
    payload[..4].copy_from_slice(b"PK\x06\x06");
    payload[4..12].copy_from_slice(&44u64.to_le_bytes());
    payload[56..60].copy_from_slice(b"PK\x06\x07");
    payload[72] = 1;
    payload[76..80].copy_from_slice(b"PK\x05\x06");
    let start = build(&payload).windows(98).position(|w| w == payload).unwrap();
    payload[64..72].copy_from_slice(&(start as u64).to_le_bytes());
    let mut zip = CheckedZip::new(std::io::Cursor::new(build(&payload))).unwrap();
    let mut got = Vec::new();
    zip.copy("audio/A.wav", &mut got, None).unwrap();
    assert_eq!(got, payload);

    let mut bytes = build(b"audio");
    let central = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let mut end = bytes.split_off(bytes.len() - 22);
    payload[64..72].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
    bytes[central+32..central+34].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&payload);
    end[12..16].copy_from_slice(&((bytes.len() - central) as u32).to_le_bytes());
    bytes.extend(end);
    let mut zip = CheckedZip::new(std::io::Cursor::new(bytes)).unwrap();
    got.clear();
    zip.copy("audio/A.wav", &mut got, None).unwrap();
    assert_eq!(got, b"audio");
}

#[test]
fn package_preflight_keeps_localized_errors() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    assert_eq!(unpack(&p, b"not a zip").unwrap_err(), t!("speechproj-not-a-package"));
    let invalid = legacy_package(LEGACY, &[("audio/../bad.wav", b"audio")]);
    assert_eq!(unpack(&p, &invalid).unwrap_err(), t!("speechproj-bad-path", path = "audio/../bad.wav".to_owned()));
}

#[test]
fn stored_voice_zip64_locator_is_relative_to_the_inner_archive() {
    let mut inner = zip::ZipWriter::new(tempfile::tempfile().unwrap());
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    inner.set_raw_zip64_extensible_data_sector(vec![0; 16].into_boxed_slice());
    inner.start_file("A.wav", stored).unwrap();
    inner.write_all(b"audio").unwrap();
    let mut voices = inner.finish().unwrap();
    voices.rewind().unwrap();
    let mut outer = zip::ZipWriter::new(tempfile::tempfile().unwrap());
    outer.start_file("audio/one.wav", stored).unwrap();
    outer.write_all(&vec![0; 48000]).unwrap();
    outer.start_file("voices.zip", stored).unwrap();
    std::io::copy(&mut voices, &mut outer).unwrap();
    let mut archive = CheckedZip::new(outer.finish().unwrap()).unwrap();
    let mut nested = tempfile::tempfile().unwrap();
    archive.copy("voices.zip", &mut nested, None).unwrap();
    CheckedZip::new(nested).unwrap();
}

#[test]
fn disk_reader_bounds_large_shared_audio_and_discards_incomplete_reads() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut project: SpeechProject = serde_json::from_slice(LEGACY).unwrap();
    let block = &mut project.chapters[0].blocks[0];
    let mut second = block.takes[0].clone();
    second.n = 2;
    block.takes.push(second);
    let json = serde_json::to_vec(&project).unwrap();
    let chunk = [7; 16384];
    let size = 512 * chunk.len() as u64;
    let mut hash = Sha256::new();
    for _ in 0..512 {
        hash.update(chunk);
    }
    let manifest = serde_json::json!({
        "format":FORMAT, "version":1, "app_version":"1", "created":1, "name":"Legacy",
        "engines":[{"id":"higgs"}], "with_audio":true, "voices":[],
        "assets":[{"path":"project.json","size":json.len(),"sha256":sha(&json)},
                  {"path":"audio/old.flac","size":size,"sha256":digest_hex(hash)}]
    });
    let mut out = zip::ZipWriter::new(tempfile::tempfile().unwrap());
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    out.start_file("manifest.json", opts).unwrap();
    serde_json::to_writer(&mut out, &manifest).unwrap();
    out.start_file("project.json", opts).unwrap();
    out.write_all(&json).unwrap();
    out.start_file("audio/old.flac", opts).unwrap();
    for _ in 0..512 {
        out.write_all(&chunk).unwrap();
    }
    let mut reader = Metered { file: out.finish().unwrap(), remaining: None, short: false, largest: 0 };
    let (id, _) = unpack_reader(&p, &mut reader).unwrap();
    assert!(reader.largest > 0 && reader.largest <= 32768);
    let audio = p.workspace.join(&id).join("takes/old.flac");
    assert_eq!(std::fs::metadata(&audio).unwrap().len(), size);
    assert_eq!(crate::speech::load(&p.workspace, &id).unwrap(), project);
    for short in [true, false] {
        reader.remaining = Some(size / 2);
        reader.short = short;
        assert!(unpack_reader(&p, &mut reader).is_err());
        assert_eq!(std::fs::read_dir(&p.workspace).unwrap().count(), 1);
        assert_eq!(std::fs::metadata(&audio).unwrap().len(), size);
    }
    let (name, _) = pack(&p, &id, true).unwrap();
    let file = std::fs::File::open(p.workspace.join(id).join("exports").join(name)).unwrap();
    let (copy, _) = unpack_reader(&p, file).unwrap();
    assert_eq!(crate::speech::load(&p.workspace, &copy).unwrap(), project);
}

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
fn lower_case_media_aliases_are_refused_on_every_filesystem() {
    let mut project: SpeechProject = serde_json::from_slice(LEGACY).unwrap();
    let mut archive = zip::ZipWriter::new(tempfile::tempfile().unwrap());
    let block = &mut project.chapters[0].blocks[0];
    block.takes.clear();
    for (n, file) in [(1, "ß.wav"), (2, "ẞ.wav")] {
        block.takes.push(sp::Take { n, file: file.into(), ..Default::default() });
        archive.start_file(format!("audio/{file}"), zip::write::SimpleFileOptions::default()).unwrap();
        archive.write_all(b"audio").unwrap();
    }
    assert!(media::resources(&project, true, VERSION).is_err());
    assert!(CheckedZip::new(archive.finish().unwrap()).is_err());
}

#[test]
fn malformed_terminal_record_in_a_comment_does_not_replace_the_directory() {
    let mut bytes = legacy_package(LEGACY, &[]);
    let end = bytes.len();
    bytes[end-2..].copy_from_slice(&22u16.to_le_bytes());
    let mut fake = [0u8; 22];
    fake[..4].copy_from_slice(b"PK\x05\x06");
    fake[8] = 1;
    fake[10] = 1;
    fake[16..20].copy_from_slice(&(end as u32).to_le_bytes());
    bytes.extend(fake);
    let root = tempfile::tempdir().unwrap();
    unpack(&paths(root.path()), &bytes).unwrap();
}

#[test]
fn export_rejects_untransferable_sanitized_names_and_oversized_references() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut project = sp::from_text("Book", "Hello.", "Reader");
    project.settings.voice = Some("x".repeat(1 << 20));
    assert!(portable::evidence(&p, &project, &[], &[]).is_err());
    project.settings.voice = Some("AUX!".into());
    std::fs::create_dir_all(&p.voices_dir).unwrap();
    std::fs::write(p.voices_dir.join("AUX!.wav"), b"audio").unwrap();
    assert!(pack_project(&p, "book", project, false, false).is_err());
    assert!(!p.workspace.join("book/exports").exists());
}

#[test]
fn export_checks_pending_audio_and_does_not_omit_a_busy_reference() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut project: SpeechProject = serde_json::from_slice(LEGACY).unwrap();
    let take = &mut project.chapters[0].blocks[0].takes[0];
    take.source = "own".into();
    take.pending_recording = Some(sha(b"recording"));
    let takes = p.workspace.join("book/takes");
    std::fs::create_dir_all(&takes).unwrap();
    std::fs::write(takes.join("old.flac"), b"changed").unwrap();
    assert_eq!(pack_project(&p, "book", project.clone(), true, false).unwrap_err(),
        t!("speechproj-asset-damaged", path = "audio/old.flac".to_owned()));
    project.settings.voice = Some("Busy".into());
    std::fs::create_dir_all(p.voices_dir.join(".work")).unwrap();
    std::fs::write(p.voices_dir.join("Busy.wav"), b"audio").unwrap();
    let guard = std::fs::File::create_new(p.voices_dir.join(".work/Busy.lock")).unwrap();
    guard.try_lock().unwrap();
    assert!(pack_project(&p, "book", project, false, false).is_err());
    assert!(!p.workspace.join("book/exports").exists());
}

#[test]
fn pending_recording_requires_own_source_even_with_matching_digest() {
    for source in ["", "synth", "own"] {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project: SpeechProject = serde_json::from_slice(LEGACY).unwrap();
        let take = &mut project.chapters[0].blocks[0].takes[0];
        take.source = source.into();
        take.pending_recording = Some(sha(b"recording"));
        let bytes = legacy_package(&serde_json::to_vec(&project).unwrap(), &[("audio/old.flac", b"recording")]);
        assert_eq!(unpack(&p, &bytes).is_ok(), source == "own", "{source}");
    }
}

#[test]
fn pending_recording_cannot_inherit_approval_from_active_selection() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut project: SpeechProject = serde_json::from_slice(LEGACY).unwrap();
    let block = &mut project.chapters[0].blocks[0];
    block.review = "approved".into();
    block.takes[0].source = "own".into();
    block.takes[0].pending_recording = Some(sha(b"recording"));
    assert_eq!(sp::approved_number(block), Some(1));
    let bytes = legacy_package(&serde_json::to_vec(&project).unwrap(), &[("audio/old.flac", b"recording")]);
    assert!(unpack(&p, &bytes).is_err());
    assert!(!p.workspace.exists());
}

#[test]
fn manifest_allocation_is_bounded_by_the_directory_and_document() {
    let names = BTreeSet::from(["manifest.json".to_owned(), "project.json".to_owned()]);
    let asset = r#"{"path":"project.json","size":1,"sha256":"hash"}"#;
    // No need to materialize the rest of a million-entry sequence: the
    // second descriptor must fail even before the closing bracket is read.
    for prefix in [
        format!(r#"{{"assets":[{asset},{asset},"#),
        r#"{"voices":["A","#.to_owned(),
        r#"{"assets":[{"path":"other","size":1,"sha256":"hash"},"#.to_owned(),
        r#"{"portable":{"matches":[{"block":"b","take":1,"digest":"a"},{"block":"b","take":1,"digest":"b"},"#.to_owned(),
    ] {
        let mut decoder = serde_json::Deserializer::from_str(&prefix);
        let missing = std::cell::Cell::new(None);
        let error = serde::Deserializer::deserialize_map(&mut decoder, ImportManifest(&names, &missing)).unwrap_err();
        assert!(error.to_string().contains("invalid or duplicate manifest entry"), "{error}");
    }
    let mut file = tempfile::tempfile().unwrap();
    let mut doc = Document::new(&mut file, true);
    doc.write_all(br#"{"name":""#).unwrap();
    doc.write_all(&[b'a'; 16384]).unwrap();
    assert!(doc.write_all(b"b").is_err());
}

#[test]
fn comparison_side_engines_are_checked_even_if_absent_from_the_manifest() {
    for engine in ["", "higgs", "unsupported-comparison"] {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let mut project: SpeechProject = serde_json::from_slice(LEGACY).unwrap();
        let block = &mut project.chapters[0].blocks[0];
        block.ab.push(sp::AbVote {
            sides: vec![sp::AbSide { engine: engine.into(), take: 1, ..Default::default() }],
            ..Default::default()
        });
        let bytes = legacy_package(&serde_json::to_vec(&project).unwrap(), &[("audio/old.flac", b"audio")]);
        let result = unpack(&p, &bytes);
        if engine == "unsupported-comparison" {
            assert_eq!(result.unwrap_err(), t!("speechproj-engine-missing", engine = engine.to_owned()));
            assert!(!p.workspace.exists());
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn reject_oversized_inherited_engine_before_walking_effective_engines() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut book = sp::from_lines("Book", &"Hello.\n".repeat(1024), "Reader");
    book.settings.engine = "unsupported".repeat(16_384);
    let bytes = legacy_package(&serde_json::to_vec(&book).unwrap(), &[]);
    assert_eq!(unpack(&p, &bytes).unwrap_err(),
        t!("speechproj-engine-missing", engine = book.settings.engine.clone()));
    assert!(!p.workspace.exists());
}

#[test]
fn reader_rejects_wrong_pending_digest_and_undeclared_unknown_engine() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    for engine in [false, true] {
        let mut project: SpeechProject = serde_json::from_slice(LEGACY).unwrap();
        if engine {
            project.settings.engine = "unknown-import-engine".into();
        } else {
            let take = &mut project.chapters[0].blocks[0].takes[0];
            take.source = "own".into();
            take.pending_recording = Some(sha(b"other recording"));
        }
        let bytes = legacy_package(&serde_json::to_vec(&project).unwrap(), &[("audio/old.flac", b"recording")]);
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&bytes).unwrap();
        assert!(unpack_reader(&p, file).is_err());
        assert!(!p.workspace.exists() && !p.voices_dir.exists());
    }
}

#[test]
fn package_schema_and_metadata_limits_apply_in_both_directions() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut project = sp::from_text("Book", "Hello.", "Reader");
    for version in [0, SpeechProject::default().version + 1] {
        project.version = version;
        let bytes = legacy_package(&serde_json::to_vec(&project).unwrap(), &[]);
        assert!(unpack(&p, &bytes).is_err());
        assert!(pack_project(&p, "book", project.clone(), false, false).is_err());
    }
    project.version = SpeechProject::default().version;
    project.name = "a".repeat(16_385);
    assert!(pack_project(&p, "book", project, false, false).is_err());
    assert!(!p.workspace.join("book/exports").exists());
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
fn drama_links_follow_ids_across_voice_collisions_with_and_without_audio() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut book = sp::from_text("Drama", "Hello.\n\nGoodbye.", "Reader");
    book.settings.lang = "en".into();
    book.settings.engine = crate::engines::models::DRAMA_TTS.into();
    book.settings.voice = Some("Anna".into());
    std::fs::create_dir_all(&p.voices_dir).unwrap();
    crate::audio::wavio::write_mono_f32(&p.voices_dir.join("Anna.wav"), &[0.1; 2400], 24000).unwrap();
    let dir = p.workspace.join("book/takes");
    std::fs::create_dir_all(&dir).unwrap();
    for b in &mut book.chapters[0].blocks {
        let file = format!("{}.wav", b.id);
        crate::audio::wavio::write_mono_f32(&dir.join(&file), &[0.1; 24000], 24000).unwrap();
        b.active = Some(1);
        b.takes.push(sp::Take {
            file, n:1, text:b.text.clone(), spoken_text:Some(b.text.clone()), duration:1.0, ..Default::default()
        });
    }
    let source = &book.chapters[0].blocks[0];
    let digest = sha(&std::fs::read(dir.join(&source.takes[0].file)).unwrap());
    let link = sp::Alignment { source:source.id.clone(), target:book.chapters[0].blocks[1].id.clone(), baseline_wpm:None };
    let target = &mut book.chapters[0].blocks[1];
    target.match_previous = Some(link.clone());
    target.takes[0].matched_audio = Some(digest);
    let keys = crate::speech::jobs::keys_checked(&p, &book).unwrap();
    for b in &mut book.chapters[0].blocks { b.takes[0].key.clone_from(&keys[&b.id]); }
    crate::speech::save(&p.workspace, "book", &book).unwrap();
    for audio in [true, false] {
        let dest = paths(&root.path().join(audio.to_string()));
        std::fs::create_dir_all(&dest.voices_dir).unwrap();
        crate::audio::wavio::write_mono_f32(&dest.voices_dir.join("Anna.wav"), &[0.5; 2400], 24000).unwrap();
        let (name, _) = pack(&p, "book", audio).unwrap();
        let bytes = std::fs::read(p.workspace.join("book/exports").join(name)).unwrap();
        let (id, added) = unpack(&dest, &bytes).unwrap();
        assert_eq!(added, ["Anna 2"]);
        let back = crate::speech::load(&dest.workspace, &id).unwrap();
        let target = &back.chapters[0].blocks[1];
        assert_eq!(target.match_previous.as_ref(), Some(&link));
        let keys = crate::speech::jobs::keys_checked(&dest, &back).unwrap();
        assert_eq!(sp::status_for(&back, target, &keys[&target.id]), if audio { "ready" } else { "pending" });
    }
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
fn seekable_legacy_and_current_archives_keep_recording_verdicts() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&legacy_package(LEGACY, &[("audio/old.flac", b"take")])).unwrap();
    let (id, _) = unpack_reader(&p, file).unwrap();
    let mut project = crate::speech::load(&p.workspace, &id).unwrap();
    let block = &mut project.chapters[0].blocks[0];
    block.takes[0].source = "own".into();
    block.takes[0].pending_recording = Some(sha(b"take"));
    let mut failed = block.clone();
    failed.id = "failed".into();
    failed.takes[0].pending_recording = None;
    failed.takes[0].qc = Some(Default::default());
    project.chapters[0].blocks.push(failed);
    crate::speech::save(&p.workspace, &id, &project).unwrap();
    let (name, _) = pack(&p, &id, true).unwrap();
    let file = std::fs::File::open(p.workspace.join(&id).join("exports").join(name)).unwrap();
    let (copy, _) = unpack_reader(&p, file).unwrap();
    let back = crate::speech::load(&p.workspace, &copy).unwrap();
    assert_eq!(back, project);
    for (block, status) in back.blocks().zip(["pending", "failed"]) {
        assert_eq!(sp::status_for(&back, block, &block.takes[0].key), status);
        assert!(!sp::active_approved(block));
    }
    assert_eq!(std::fs::read_dir(p.workspace.join(copy).join("takes")).unwrap().count(), 1);
    std::fs::write(p.workspace.join(&id).join("takes/old.flac"), b"fake").unwrap();
    assert!(pack(&p, &id, true).is_err());
}

#[test]
fn valid_outer_digest_does_not_hide_a_bad_last_voice() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    std::fs::create_dir(&p.voices_dir).unwrap();
    std::fs::write(p.voices_dir.join("A.wav"), b"local").unwrap();
    let mut project = sp::from_text("Book", "One.", "Reader");
    project.settings.voice = Some("A".into());
    project.settings.lang_voices.insert("en".into(), "Z".into());
    let json = serde_json::to_vec(&project).unwrap();
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut nested = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in [("A.wav", "first recording"), ("Z.wav", "last recording")] {
        nested.start_file(name, options).unwrap();
        nested.write_all(data.as_bytes()).unwrap();
    }
    let mut voices = nested.finish().unwrap().into_inner();
    let at = voices.windows(14).position(|w| w == b"last recording").unwrap();
    voices[at] ^= 1;
    let mut outer = zip::ZipWriter::new(tempfile::tempfile().unwrap());
    let mut assets = Vec::new();
    for (path, data) in [("project.json", &json), ("voices.zip", &voices)] {
        outer.start_file(path, options).unwrap();
        outer.write_all(data).unwrap();
        assets.push(Asset { path: path.into(), size: data.len() as u64, sha256: sha(data) });
    }
    outer.start_file("manifest.json", options).unwrap();
    serde_json::to_writer(&mut outer, &serde_json::json!({
        "format":FORMAT, "version":VERSION, "app_version":"1", "created":1, "name":"Book",
        "engines":[{"id":project.settings.engine}], "with_audio":false, "voices":["A", "Z"], "assets":assets
    })).unwrap();
    let error = unpack_reader(&p, outer.finish().unwrap()).unwrap_err();
    assert!(error.contains("Z.wav"), "{error}");
    assert_eq!(std::fs::read_dir(&p.voices_dir).unwrap().count(), 1);
    assert_eq!(std::fs::read(p.voices_dir.join("A.wav")).unwrap(), b"local");
    assert!(!p.workspace.exists());
}

#[test]
fn streaming_media_errors_after_nested_voices_publish_nothing() {
    use std::io::{self, SeekFrom};

    struct Meter {
        file: std::fs::File,
        fault: Option<io::ErrorKind>,
        hit: bool,
        largest: usize,
    }
    impl Seek for Meter {
        fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
            self.file.seek(position)
        }
    }
    impl Read for Meter {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.largest = self.largest.max(buf.len());
            if let Some(kind) = self.fault {
                if (2 << 20..3 << 20).contains(&self.file.stream_position()?) {
                    self.hit = true;
                    return if kind == io::ErrorKind::UnexpectedEof { Ok(0) } else { Err(kind.into()) };
                }
            }
            self.file.read(buf)
        }
    }

    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let source = root.path().join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("Anna.wav"), b"reference").unwrap();
    std::fs::write(source.join("Anna.txt"), "reference text").unwrap();
    std::fs::write(source.join("Anna.words.json"), b"[]").unwrap();
    let voices = crate::voices::http::export_zip(&source, &["Anna".into()]).unwrap();
    std::fs::create_dir(&p.voices_dir).unwrap();
    std::fs::write(p.voices_dir.join("Anna.wav"), b"original").unwrap();
    let mut project = sp::from_text("Reader", "One.", "Anna");
    let existing = sp::new_id();
    crate::speech::save(&p.workspace, &existing, &project).unwrap();
    let saved = p.workspace.join(&existing).join("project.json");
    let original = std::fs::read(&saved).unwrap();
    let revision = crate::app::revision(&existing);
    project.settings.voice = Some("Anna".into());
    project.chapters[0].blocks[0].own_ref = Some(sp::OwnRef { file: "big.wav".into(), ..Default::default() });
    let json = serde_json::to_vec(&project).unwrap();
    let mut output = zip::ZipWriter::new(tempfile::tempfile().unwrap());
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut assets = Vec::new();
    for (path, bytes) in [("project.json", &json), ("voices.zip", &voices)] {
        output.start_file(path, options).unwrap();
        output.write_all(bytes).unwrap();
        assets.push(Asset { path: path.into(), size: bytes.len() as u64, sha256: sha(bytes) });
    }
    output.start_file("refs/big.wav", options).unwrap();
    let mut digest = Sha256::new();
    let chunk = [0x5a; 8192];
    for _ in 0..512 {
        output.write_all(&chunk).unwrap();
        digest.update(chunk);
    }
    assets.push(Asset { path: "refs/big.wav".into(), size: 4 << 20, sha256: digest_hex(digest) });
    output.start_file("manifest.json", options).unwrap();
    serde_json::to_writer(&mut output, &serde_json::json!({
        "format":FORMAT, "version":VERSION, "app_version":"1", "created":1, "name":"Reader",
        "engines":[{"id":project.settings.engine}], "with_audio":false, "voices":["Anna"], "assets":assets
    })).unwrap();
    let mut reader = Meter { file: output.finish().unwrap(), fault: None, hit: false, largest: 0 };
    for fault in [io::ErrorKind::UnexpectedEof, io::ErrorKind::Other] {
        reader.fault = Some(fault);
        reader.hit = false;
        assert!(unpack_reader(&p, &mut reader).is_err());
        assert!(reader.hit);
        assert_eq!(std::fs::read_dir(&p.workspace).unwrap().count(), 1);
        assert_eq!(std::fs::read(&saved).unwrap(), original);
        assert_eq!(crate::app::revision(&existing), revision);
        assert_eq!(std::fs::read_dir(&p.voices_dir).unwrap().count(), 1);
        assert_eq!(std::fs::read(p.voices_dir.join("Anna.wav")).unwrap(), b"original");
    }
    reader.fault = None;
    let (id, added) = unpack_reader(&p, &mut reader).unwrap();
    assert!(reader.largest > 0 && reader.largest <= 32 * 1024);
    assert_eq!(added, ["Anna 2"]);
    assert_eq!(std::fs::read(p.voices_dir.join("Anna 2.words.json")).unwrap(), b"[]");
    assert_eq!(std::fs::metadata(p.workspace.join(id).join("refs/big.wav")).unwrap().len(), 4 << 20);
}

#[test]
fn checked_exports_keep_variant_links_and_dictionary_and_survive_failed_replacement() {
    use std::fs;
    use crate::voices;

    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    fs::create_dir(&p.voices_dir).unwrap();
    let files: &[(&str, &[u8])] = &[
        ("Base.wav", b"parent"), ("Soft.wav", b"child"), ("Soft.txt", b"one"),
        ("Soft.words.json", br#"[{"word":"one","start":0,"end":1}]"#),
        ("Soft.json", br#"{"variant_of":"Base","variant":"soft"}"#),
    ];
    for &(file, bytes) in files {
        fs::write(p.voices_dir.join(file), bytes).unwrap();
    }
    let mut project = sp::from_text("Book", "Hello.", "Reader");
    project.settings.voice = Some("Soft".into());
    project.settings.lang_voices.insert("en".into(), "Base".into());
    project.dictionary.push(crate::text::pron_dict::Entry {
        id: "word".into(), find: "Hello".into(), say: "Hi".into(), ..Default::default()
    });
    crate::speech::save(&p.workspace, "book", &project).unwrap();
    let exports = p.workspace.join("book/exports");
    let (name, size) = pack(&p, "book", false).unwrap();
    let path = exports.join(&name);
    let previous = fs::read(&path).unwrap();
    assert_eq!(size, previous.len() as u64);
    let dest = paths(&root.path().join("clean"));
    for count in [2, 0] {
        let (id, added) = unpack(&dest, &previous).unwrap();
        assert_eq!(added.len(), count);
        assert_eq!(crate::speech::load(&dest.workspace, &id).unwrap(), project);
        assert_eq!(voices::get(&dest.voices_dir, "Soft").unwrap().card.variant_of, "Base");
        for &(file, bytes) in files {
            assert_eq!(fs::read(dest.voices_dir.join(file)).unwrap(), bytes);
        }
    }
    fs::write(exports.join("keep"), b"foreign").unwrap();
    for point in ["voice-export-write", "project-export-write"] {
        voices::checked_zip::inject_failure(point);
        assert!(pack(&p, "book", false).unwrap_err().contains(point));
        assert_eq!(fs::read(&path).unwrap(), previous);
        assert_eq!(fs::read_dir(&exports).unwrap().count(), 2);
    }
    for file in ["Soft.mp3", "Soft.words.wav", "Base.words.json"] {
        let bad = p.voices_dir.join(file);
        fs::write(&bad, b"broken").unwrap();
        assert!(pack(&p, "book", false).is_err(), "{file}");
        assert_eq!(fs::read(&path).unwrap(), previous);
        fs::remove_file(bad).unwrap();
    }
    assert_eq!(pack(&p, "book", false).unwrap().0, name);
    assert_eq!(fs::read(exports.join("keep")).unwrap(), b"foreign");
}

#[test]
fn bad_resources_never_reach_the_voice_library_or_workspace() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    std::fs::create_dir_all(&p.voices_dir).unwrap();
    let voice = p.voices_dir.join("Anna.wav");
    crate::audio::wavio::write_mono_f32(&voice, &[0.1; 2400], 24_000).unwrap();
    let voices = crate::voices::http::export_zip(&p.voices_dir, &["Anna".into()]).unwrap();
    std::fs::write(p.voices_dir.join("Anna.words.json"), b"[{}").unwrap();
    assert!(crate::voices::http::export_zip(&p.voices_dir, &["Anna".into()]).is_err());
    let mut invalid = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for file in ["Anna.wav", "Anna.words.json"] {
        invalid.start_file(file, zip::write::SimpleFileOptions::default()).unwrap();
        invalid.write_all(&std::fs::read(p.voices_dir.join(file)).unwrap()).unwrap();
    }
    let malformed = invalid.finish().unwrap().into_inner();
    std::fs::remove_file(p.voices_dir.join("Anna.words.json")).unwrap();
    crate::audio::wavio::write_mono_f32(&voice, &[0.5; 2400], 24_000).unwrap();
    let original = std::fs::read(&voice).unwrap();
    let mut project = sp::from_text("Book", "Hello.", "Narrator");
    project.settings.voice = Some("Anna".into());
    crate::speech::save(&p.workspace, "existing", &project).unwrap();
    let saved = std::fs::read(p.workspace.join("existing/project.json")).unwrap();
    for case in ["words", "size", "byte", "undeclared", "missing", "link", "duplicate", "alias", "extra",
                 "C:bad.wav", "../bad.wav", "a\\b.wav", "CON.wav", "bad.wav.", "bad:stream.wav"] {
        let file = if case.contains('.') { case } else { "one.wav" };
        let reference = if case == "link" { "other.wav" } else { file };
        project.chapters[0].blocks[0].own_ref = Some(sp::OwnRef { file: reference.into(), ..Default::default() });
        let json = serde_json::to_vec(&project).unwrap();
        let path = format!("refs/{file}");
        let mut files: Vec<(&str, &[u8])> = vec![("project.json", &json), ("voices.zip", &voices), (&path, b"ref")];
        match case {
            "words" => files[1].1 = &malformed,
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
        let error = unpack(&p, &bytes).expect_err(case);
        if case == "missing" {
            assert_eq!(error, t!("speechproj-asset-missing", path = path.clone()));
        }
        assert_eq!(std::fs::read(&voice).unwrap(), original);
        assert_eq!(std::fs::read_dir(&p.voices_dir).unwrap().count(), 1, "{case}");
        assert_eq!(std::fs::read_dir(&p.workspace).unwrap().count(), 1, "{case}");
        assert_eq!(std::fs::read(p.workspace.join("existing/project.json")).unwrap(), saved);
    }
}
