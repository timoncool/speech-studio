use super::*;
use super::super::{parse, propose, tests::book};
use std::{cell::Cell, fs, io::Write};

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn install<'a>(root: &Path, index: usize, bytes: &[u8], sha: &'a str) -> Pin<'a> {
    let pin = Pin { size: bytes.len() as u64, sha, ..PINS[index] };
    let file = root.join(pin.path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, bytes).unwrap();
    pin
}

#[test]
fn opt_out_revokes_only_the_pending_selection() {
    let root = tempfile::tempdir().unwrap();
    let old = consent(root.path(), "book", "line", true);
    let other = consent(root.path(), "book", "other", true);
    let disabled = consent(root.path(), "book", "line", false);
    assert!(!disabled.load(Ordering::Acquire));
    assert!(!old.load(Ordering::Acquire));
    assert!(other.load(Ordering::Acquire));
}

#[test]
fn disabled_never_starts_local_work() {
    let dir = tempfile::tempdir().unwrap();
    for suffix in ["", r#","include_local_stress_hints":false"#] {
        let body = format!(r#"{{"selection":{{"start":0,"end":4,"source":"мука"}}{suffix}}}"#);
        let request = parse(body.as_bytes()).unwrap();
        let mut reply = propose("book", &book("мука"), "line", 1, &request).unwrap();
        let original = reply.clone();
        attach(dir.path(), dir.path(), &request, &mut reply, || panic!("local access")).unwrap();
        assert_eq!(reply, original);
    }
}

#[test]
fn evidence_by_occurrence_is_not_a_choice() {
    use crate::speech::{jobs::SpeechPaths, preparation};
    let repo = tempfile::tempdir().unwrap();
    let profile = repo.path().join("profile");
    let root = profile.join("models");
    let homographs = gzip(r#"{"мука":["мук+а"],"все":["вс+е"],"секрет":["секр+ет"]}"#.as_bytes());
    let yo = gzip(r#"{"все":"всё"}"#.as_bytes());
    let sha = local_file::digest(&homographs);
    let yo_sha = local_file::digest(&yo);
    let pins = [PINS[0], install(&root, 1, &homographs, &sha), install(&root, 2, &yo, &yo_sha)];
    let text = "мука мука всё";
    let request = parse(json!({
        "selection":{"start":0,"end":13,"source":text},
        "choices":[{"start":0,"end":4,"source":"мука","vowel":0}],
        "include_local_stress_hints":true
    }).to_string().as_bytes()).unwrap();
    let project = book(text);
    let destination = model_storage::check_place(&profile, &repo.path().join("elsewhere")).unwrap();
    model_storage::move_out(&profile, &destination, &std::sync::atomic::AtomicBool::new(false), &mut |_| {}).unwrap();
    let paths = SpeechPaths {
        repo_root: profile.clone(), models_root: root.clone(),
        workspace: profile.join("workspace"), voices_dir: profile.join("voices"),
    };
    let prepared = || {
        let opts = preparation::opts(&paths, &project, "ru", "higgs", None, &[], false);
        serde_json::to_value(preparation::prepare(text, &opts).unwrap()).unwrap()
    };
    let before = prepared();
    let mut reply = propose("book", &project, "line", 1, &request).unwrap();
    let original = reply.clone();
    collect(&profile, &root, &request, &mut reply, &pins, || Ok(())).unwrap();
    let sources = &reply["local_stress_sources"];
    assert_eq!(sources[0]["reason"], "input_missing");
    assert_eq!(sources[1]["status"], "verified");
    assert_eq!(sources[2]["status"], "verified");
    let pieces = &reply["pieces"];
    for index in [0usize, 2] {
        assert_eq!(pieces[index]["local_stress_hints"][0]["vowel"], 1);
        assert_eq!(pieces[index]["options"], original["pieces"][index]["options"]);
    }
    assert_eq!(pieces[0]["local_stress_conflict"], true);
    assert_ne!(pieces[2]["local_stress_conflict"], true);
    assert_eq!(pieces[4]["local_stress_conflict"], true);
    assert_eq!(pieces[4]["local_stress_hints"][1]["yo"], json!([0]));
    assert!(!reply.to_string().contains("секрет"));
    assert!(!reply.to_string().contains("json.gz"));
    assert_eq!(project.chapters[0].blocks[0].text, text);
    assert_eq!(prepared(), before);
}

#[test]
fn exact_length_hash_and_link_identity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let sha = local_file::digest(b"original");
    let pin = install(&root, 1, b"original", &sha);
    let path = root.join(pin.path);
    let read = || local_file::read(&root, &pin, &|| Ok(()));
    assert_eq!(read().unwrap(), b"original");
    fs::write(&path, b"short").unwrap();
    assert_eq!(read().unwrap_err(), "invalid_size");
    fs::write(&path, b"tampered").unwrap();
    assert_eq!(read().unwrap_err(), "invalid_sha256");
    fs::write(&path, b"original").unwrap();
    fs::hard_link(&path, root.join("other")).unwrap();
    assert!(read().is_err());
}

#[test]
#[cfg(unix)]
fn intermediate_symlink_is_not_followed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let foreign = tempfile::tempdir().unwrap();
    let sha = local_file::digest(b"exact");
    let pin = install(foreign.path(), 1, b"exact", &sha);
    std::os::unix::fs::symlink(foreign.path().join("ruaccent"), root.join("ruaccent")).unwrap();
    assert!(local_file::read(&root, &pin, &|| Ok(())).is_err());
}

#[test]
fn corrupt_truncated_extra_and_expanded_archives() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut truncated = gzip(b"{}");
    truncated.pop();
    let mut extra = gzip(b"{}");
    extra.push(0);
    for (bytes, error) in [
        (b"not gzip".to_vec(), "invalid_gzip"),
        (truncated, "invalid_gzip"),
        (extra, "trailing_data"),
        (gzip(b"[]"), "invalid_dictionary"),
        (gzip(br#"{"key":"wrong"}"#), "invalid_dictionary"),
        (gzip(&vec![0; (4 << 20) + 1]), "expanded_limit"),
    ] {
        let sha = local_file::digest(&bytes);
        let pin = install(&root, 1, &bytes, &sha);
        let verified = local_file::read(&root, &pin, &|| Ok(())).unwrap();
        assert_eq!(decode(&pin, verified, &HashSet::new(), &|| Ok(())).unwrap_err(), error);
    }
}

#[test]
fn move_during_read_and_late_completion_are_rejected() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path().canonicalize().unwrap();
    let bytes = vec![42; 65536];
    let sha = local_file::digest(&bytes);
    let pin = install(&root, 0, &bytes, &sha);
    let epoch = model_storage::movement_epoch(repo.path()).unwrap();
    let calls = Cell::new(0);
    let result = local_file::read(&root, &pin, &|| {
        calls.set(calls.get() + 1);
        if calls.get() == 2 { drop(model_storage::reserve(repo.path()).unwrap()); }
        if model_storage::movement_epoch(repo.path()) != Some(epoch) { return Err("storage_changed"); }
        Ok(())
    });
    assert_eq!(result.unwrap_err(), "storage_changed");
    calls.set(0);
    let result = local_file::read(&root, &pin, &|| {
        calls.set(calls.get() + 1);
        if calls.get() == 4 { return Err("request_expired"); }
        Ok(())
    });
    assert_eq!(result.unwrap_err(), "request_expired");
}

#[test]
fn detached_volume_discards_results() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path().join("volume");
    let bytes = gzip(r#"{"мука":["мук+а"]}"#.as_bytes());
    let sha = local_file::digest(&bytes);
    let pin = install(&root, 1, &bytes, &sha);
    let request = parse(json!({"selection":{"start":0,"end":4,"source":"мука"},
        "include_local_stress_hints":true}).to_string().as_bytes()).unwrap();
    let mut reply = propose("book", &book("мука"), "line", 1, &request).unwrap();
    let calls = Cell::new(0);
    let result = collect(repo.path(), &root, &request, &mut reply, &[pin], || {
        calls.set(calls.get() + 1);
        if calls.get() == 2 { fs::rename(&root, repo.path().join("offline")).unwrap(); }
        Ok(())
    });
    assert_eq!(result, Err("input_changed"));
}
