use super::*;
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::fs;

fn spec(dest_rel: &'static str, bytes: &[u8], extract: Extract) -> FileSpec {
    FileSpec {
        url: "https://example.invalid/unused",
        dest_rel,
        size: bytes.len() as u64,
        sha256: String::leak(Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()),
        extract,
    }
}

fn component(id: &'static str, files: Vec<FileSpec>, markers: &'static [Marker]) -> Component {
    Component {
        id, name: id.into(), purpose: String::new(), requirement: Requirement::Required,
        delivery: Delivery::Download, size: files.iter().map(|f| f.size).sum(),
        files: files.leak(), markers, external_url: None,
    }
}

fn write(path: &Path, data: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn cached(root: &Path, f: &FileSpec, data: &[u8]) {
    let part = part_path(root, f);
    write(&part, data);
    write(&done_manifest_path(&part), &0u64.to_le_bytes());
}

fn tar(entries: &[(&str, &[u8], Option<&str>)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    for &(path, bytes, link) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(bytes.len() as u64);
        if let Some(target) = link {
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_link_name(target).unwrap();
        }
        header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
        header.set_cksum();
        builder.append(&header, bytes).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn no_neighbor(path: &Path, _: u64) -> Option<(PathBuf, String)> {
    panic!("unexpected source lookup: {}", path.display())
}

fn failure(root: &Path, c: &Component, cancel: &dyn Fn() -> bool) -> DlError {
    let ids = [c.id.to_string()];
    let result: Result<(), _> = installation::fetch(root, std::slice::from_ref(c), &ids, cancel, &|_| {}, no_neighbor,
        |_| panic!("completed on failure"));
    assert!(try_claim(&ids).is_some());
    result.unwrap_err()
}

fn recovered(root: &Path) {
    for _ in 0..2 {
        recover_installation(root, &root.join("models")).unwrap();
        assert!(!root.join(".speech-txn/journal.json").exists());
    }
}

#[test]
fn same_size_wrong_second_direct_leaves_previous_program_and_receipt() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let first = spec("tools/app/run", b"new", Extract::None);
    let last = spec("models/app/last", b"pin", Extract::None);
    write(&root.join(first.dest_rel), b"old");
    write(&record_path(root, &first), b"old receipt");
    cached(root, &first, b"new");
    cached(root, &last, b"bad");
    let c = component("bad-second", vec![first.clone(), last.clone()], &[]);
    assert_eq!(failure(root, &c, &|| false).code, "hash_mismatch");
    recovered(root);
    assert_eq!(fs::read(root.join(first.dest_rel)).unwrap(), b"old");
    assert_eq!(fs::read(record_path(root, &first)).unwrap(), b"old receipt");
    assert_eq!(fs::read(part_path(root, &first)).unwrap(), b"new");
    assert_eq!(resumed_bytes(&part_path(root, &first), first.size), first.size);
    assert!(!root.join(last.dest_rel).exists());
    assert!(!part_path(root, &last).exists());
}

#[test]
fn invalid_final_archive_cannot_publish_a_direct_or_an_earlier_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let first = spec("models/app/first", b"new", Extract::None);
    let data = tar(&[("bundle/a.dll", b"new", None), ("bundle/new.dll", b"extra", None)]);
    let archive = spec("models/app/a.tgz", &data, Extract::Flat);
    let last = spec("tools/app/b.tgz", b"not gzip", Extract::Tree);
    write(&root.join("models/app/a.dll"), b"old");
    write(&record_path(root, &archive), b"previous");
    cached(root, &first, b"new");
    cached(root, &archive, &data);
    cached(root, &last, b"not gzip");
    let c = component("bad-last", vec![first.clone(), archive.clone(), last], &[]);
    assert_eq!(failure(root, &c, &|| false).code, "extract");
    recovered(root);
    assert_eq!(fs::read(root.join("models/app/a.dll")).unwrap(), b"old");
    assert_eq!(fs::read(record_path(root, &archive)).unwrap(), b"previous");
    assert_eq!(fs::read(part_path(root, &archive)).unwrap(), data);
    assert!(!root.join("models/app/new.dll").exists());
    assert!(!root.join(first.dest_rel).exists());
}

#[test]
fn cancellation_between_replacements_and_final_verification_roll_back() {
    for cancel_early in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let app = spec("tools/app/run", b"new", Extract::None);
        let dest = root.join(app.dest_rel);
        let record = record_path(root, &app);
        let last = spec("models/app/extra", b"extra", Extract::None);
        write(&dest, b"old");
        write(&record, b"prior receipt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o640)).unwrap();
        }
        cached(root, &app, b"new");
        cached(root, &last, b"extra");
        let anchor = spec("models/app/anchor", b"pin", Extract::None);
        let path = root.join(anchor.dest_rel);
        write(&path, b"pin");
        let marks: &'static [Marker] = &[Marker { rel: "models/app/extra", expect: 5 }];
        let c = component("rollback", vec![app.clone(), last.clone(), anchor], marks);
        let changed = Cell::new(false);
        let final_state = Cell::new(false);
        let error = failure(root, &c, &|| {
            if fs::read(&dest).unwrap() == b"new" {
                changed.set(true);
                if root.join(last.dest_rel).exists() && !final_state.replace(true) {
                    write(&path, b"bad");
                }
                return cancel_early;
            }
            false
        });
        assert!(changed.get());
        assert_eq!(final_state.get(), !cancel_early);
        assert_eq!(error.code, if cancel_early { CANCELLED } else { "io" });
        recovered(root);
        assert_eq!(fs::read(&dest).unwrap(), b"old");
        assert_eq!(fs::read(record).unwrap(), b"prior receipt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(dest).unwrap().permissions().mode() & 0o777, 0o640);
        }
        assert!(!root.join(last.dest_rel).exists());
        for p in [&app, &last] {
            assert_eq!(resumed_bytes(&part_path(root, p), p.size), p.size);
        }
    }
}

#[test]
fn changed_second_destination_aborts_replace_and_restores_first() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let first = spec("models/a", b"one", Extract::None);
    let second = spec("models/b", b"two", Extract::None);
    write(&root.join(first.dest_rel), b"old");
    cached(root, &first, b"one");
    cached(root, &second, b"two");
    let c = component("replace-failure", vec![first, second], &[]);
    let error = failure(root, &c, &|| {
        if fs::read(root.join("models/a")).unwrap() == b"one" {
            write(&root.join("models/b"), b"external");
        }
        false
    });
    assert!(error.detail.contains("component file changed"), "{error}");
    recovered(root);
    assert_eq!(fs::read(root.join("models/a")).unwrap(), b"old");
    assert_eq!(fs::read(root.join("models/b")).unwrap(), b"external");
}

#[test]
fn writer_contention_and_recovery_error_are_not_disk_space_or_cancellation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let c = component("writer", vec![spec("models/b", b"new", Extract::None)], &[]);
    let writer = transaction::Transaction::begin(root, &root.join("models")).unwrap();
    assert_eq!(failure(root, &c, &|| false).code, "busy");
    drop(writer);
    recovered(root);
    write(&root.join(".speech-txn/journal.json"), b"bad");
    let error = failure(root, &c, &|| false);
    assert_eq!(error.code, "io");
    assert!(error.detail.contains("journal.json"));
    assert_eq!(fs::read(root.join(".speech-txn/journal.json")).unwrap(), b"bad");
}

#[test]
fn shared_pin_order_claim_repeat_and_receipt_repair_without_transfer() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = spec("tools/test/run", b"new", Extract::None);
    let other = spec("tools/test/run", b"bad", Extract::None);
    let all = [
        component("shared-one", vec![app.clone()], &[Marker { rel: "tools/test/run", expect: 3 }]),
        component("shared-two", vec![app.clone()], &[]),
        component("alternative", vec![other], &[]),
    ];
    let ids = ["shared-two".into(), "shared-one".into()];
    let conflict = ["shared-one".into(), "alternative".into()];
    let failed: Result<(), _> = installation::fetch(root, &all, &conflict, &|| false, &|_| {}, no_neighbor, |_| panic!());
    assert_eq!(failed.unwrap_err().code, "invalid_installation");
    assert!(!root.join(".speech-txn").exists());
    cached(root, &app, b"new");
    let calls = Cell::new(0);
    for round in 0..3 {
        if round == 2 {
            fs::remove_file(record_path(root, &app)).unwrap();
            installation::check_space(root, &all, &ids).unwrap();
            assert!(!record_path(root, &app).exists());
        }
        let result = installation::fetch(root, &all, &ids, &|| false, &|_| {}, no_neighbor, |selected| {
            assert_eq!(selected.iter().map(|c| c.id).collect::<Vec<_>>(), ["shared-one", "shared-two"]);
            assert!(try_claim(&ids).is_none());
            assert!(!root.join(".speech-txn/journal.json").exists());
            assert_eq!(read_record(root, &app).unwrap().sha256, app.sha256);
            assert_eq!(fs::read(root.join(app.dest_rel)).unwrap(), b"new");
            assert!(!part_path(root, &app).exists());
            calls.set(calls.get() + 1);
            43
        }).unwrap();
        assert_eq!(result, 43);
        assert_eq!(calls.get(), round + 1);
        assert!(try_claim(&ids).is_some());
    }
    write(&part_path(root, &app), b"zzz");
    assert_eq!(fs::read(root.join(app.dest_rel)).unwrap(), b"new");
}

#[test]
fn wrong_or_unreadable_neighbor_schedules_download_before_any_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = spec("tools/same/prog", b"new", Extract::None);
    let dest = root.join(app.dest_rel);
    let record = record_path(root, &app);
    let wrong = root.join("other/same/prog");
    write(&dest, b"old");
    write(&record, b"previous");
    write(&wrong, b"bad");
    let c = component("neighbor-rejected", vec![app], &[]);
    for candidate in [&wrong, &root.join("missing/same/prog")] {
        let downloading = Cell::new(false);
        let result: Result<(), _> = installation::fetch(
            root, std::slice::from_ref(&c), &[c.id.into()], &|| downloading.get(),
            &|event| {
                assert_ne!(event["phase"], "taken");
                if event["phase"] == "download" {
                    downloading.set(true);
                }
            },
            |_, _| Some((candidate.to_owned(), "dub".into())), |_| panic!("completed on cancellation"),
        );
        assert_eq!(result.unwrap_err().code, CANCELLED);
        assert!(downloading.get());
        assert!(!lock(taken()).contains_key(c.id));
        assert_eq!(fs::read(&dest).unwrap(), b"old");
        assert_eq!(fs::read(&record).unwrap(), b"previous");
        assert_eq!(fs::read(&wrong).unwrap(), b"bad");
    }
}

#[test]
fn canceled_neighbor_check_and_changed_after_lookup_do_not_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = spec("tools/same/prog", b"new", Extract::None);
    let source = root.join("other/same/prog");
    let dest = root.join(app.dest_rel);
    let record = record_path(root, &app);
    write(&dest, b"previous");
    write(&record, b"old receipt");
    let c = component("neighbor-race", vec![app], &[]);
    for cancel in [true, false] {
        write(&source, b"new");
        let verified = Cell::new(false);
        let result: Result<(), _> = installation::fetch(
            root, std::slice::from_ref(&c), &[c.id.into()], &|| {
                if !verified.get() {
                    return false;
                }
                if !cancel {
                    write(&source, b"bad");
                    verified.set(false);
                }
                cancel
            },
            &|event| {
                assert_eq!(event["phase"], "verify");
                verified.set(true);
            },
            |_, _| Some((source.clone(), "dub".into())), |_| panic!("unexpected completion"),
        );
        assert_eq!(result.unwrap_err().code, if cancel { CANCELLED } else { "hash_mismatch" });
        assert!(!lock(taken()).contains_key(c.id));
        assert_eq!(fs::read(&dest).unwrap(), b"previous");
        assert_eq!(fs::read(&record).unwrap(), b"old receipt");
    }
}

#[test]
fn neighbor_is_private_until_commit_and_cannot_change_its_source() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = spec("tools/same/prog", b"new", Extract::None);
    let source = root.join("neighbor/same/prog");
    write(&source, b"new");
    let dest = root.join(app.dest_rel);
    write(&dest, b"old");
    let alias = root.join("alias");
    fs::hard_link(&source, &alias).unwrap();
    let id = "neighbor-private";
    let ids = [id.into()];
    let lookup = |path: &Path, size| {
        assert_eq!(path.file_name().unwrap(), "prog");
        assert_eq!(path.parent().unwrap().file_name().unwrap(), "same");
        assert_eq!(size, 3);
        Some((source.clone(), "dub".to_string()))
    };
    let c = component(id, vec![app.clone()], &[]);
    let result: Result<(), _> = installation::fetch(root, std::slice::from_ref(&c), &ids,
        &|| fs::read(&dest).unwrap() == b"new", &|_| {}, lookup, |_| panic!());
    assert_eq!(result.unwrap_err().code, CANCELLED);
    assert!(!lock(taken()).contains_key(id));
    assert_eq!(fs::read(&dest).unwrap(), b"old");
    installation::fetch(root, &[c], &ids, &|| false, &|_| {}, lookup, |_| {
        assert_eq!(lock(taken()).get(id).unwrap(), "dub");
    }).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"new");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&alias).unwrap().permissions().mode() & 0o111, 0);
        assert_eq!(fs::metadata(&dest).unwrap().permissions().mode() & 0o111, 0o111);
    }
    write(&dest, b"edit");
    assert_eq!(fs::read(alias).unwrap(), b"new");
}

#[test]
fn writable_cache_cannot_alias_installed_data() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let f = spec("models/app/program", b"new", Extract::None);
    write(&root.join(f.dest_rel), b"original");
    fs::hard_link(root.join(f.dest_rel), part_path(root, &f)).unwrap();
    let c = component("linked-cache", vec![f.clone()], &[]);
    assert_eq!(failure(root, &c, &|| false).code, "invalid_installation");
    assert_eq!(fs::read(root.join(f.dest_rel)).unwrap(), b"original");
}

#[test]
fn unsafe_names_links_collisions_and_receipt_aliases_fail_in_private_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("outside"), b"user");
    for data in [
        tar(&[("../../outside", b"bad", None)]),
        tar(&[("C:/outside", b"bad", None)]),
        tar(&[("/outside", b"bad", None)]),
        tar(&[("path/a", b"x", None), ("other/A", b"y", None)]),
        tar(&[("dir", b"x", None), ("dir/item", b"y", None)]),
        tar(&[("file", b"", Some("../outside"))]),
        tar(&[("file", b"", Some("absent"))]),
        tar(&[("a", b"", Some("b")), ("b", b"", Some("a"))]),
        tar(&[(".speech-txn/anything", b"x", None)]),
        tar(&[("app.tgz.json", b"bad", None)]),
        tar(&[("target.part.done", b"bad", None)]),
    ] {
        let f = spec("models/app/app.tgz", &data, Extract::Flat);
        cached(root, &f, &data);
        let c = component("unsafe-archive", vec![f.clone()], &[]);
        assert!(matches!(failure(root, &c, &|| false).code, "extract" | "invalid_installation"));
        assert!(!record_path(root, &f).exists());
        assert_eq!(fs::read(root.join("outside")).unwrap(), b"user");
    }
}

#[test]
fn tree_and_local_soname_chain_use_final_paths_and_skip_stubs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tree = tar(&[("pkg/lib/runtime", b"runtime", None)]);
    let first = spec("models/runtime/a.tgz", &tree, Extract::Tree);
    let (lib, alias, last) = if cfg!(windows) {
        ("lib.dll", "alias.dll", "last.dll")
    } else {
        ("lib.so.1.2", "lib.so.1", "lib.so")
    };
    let libs = tar(&[
        (&format!("pkg/{last}"), b"", Some(alias)),
        (&format!("pkg/{alias}"), b"", Some(&format!("./{lib}"))),
        (&format!("stubs/{lib}"), b"stub", None),
        (&format!("pkg/{lib}"), b"real", None),
    ]);
    let second = spec("models/libs/b.tgz", &libs, Extract::Libs);
    cached(root, &first, &tree);
    cached(root, &second, &libs);
    let c = component("tree-libs", vec![first.clone(), second.clone()], &[Marker { rel: "models/runtime/pkg/lib/runtime", expect: 7 }]);
    for _ in 0..2 {
        installation::fetch(root, std::slice::from_ref(&c), &[c.id.into()], &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
        assert!(archive_installed(root, &second));
        let record = read_record(root, &first).unwrap();
        assert_eq!(record.files[0].path, "models/runtime/pkg/lib/runtime");
        assert_eq!(record.files[0].size, 7);
        let link = root.join("models/libs").join(last);
        assert_eq!(fs::read(&link).unwrap(), b"real");
        #[cfg(unix)]
        assert_eq!(fs::read_link(link).unwrap(), Path::new(lib));
    }
}

#[test]
fn pick_requires_both_programs_even_with_old_probe_present() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = tar(&[(FFMPEG_PICK[0], b"one", None)]);
    let f = spec("tools/media/media.tgz", &data, Extract::Pick);
    cached(root, &f, &data);
    let probe = root.join("tools/media").join(FFMPEG_PICK[1]);
    write(&probe, b"old");
    let c = component("pick-pair", vec![f], &[]);
    assert!(failure(root, &c, &|| false).detail.contains("missing program"));
    assert!(!root.join("tools/media").join(FFMPEG_PICK[0]).exists());
    assert_eq!(fs::read(probe).unwrap(), b"old");
}

#[test]
fn retire_only_owned_unchanged_unshared_members_even_with_forged_receipt() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let first = tar(&[
        ("app", b"old", None), ("retire.dll", b"old", None),
        ("modified.dll", b"old", None), ("shared.dll", b"old", None),
    ]);
    let archive = spec("models/app/app.tgz", &first, Extract::Flat);
    let id = "update";
    cached(root, &archive, &first);
    let c = component(id, vec![archive.clone()], &[]);
    installation::fetch(root, &[c], &[id.into()], &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
    let outside = root.join("outside");
    write(&outside, b"user");
    write(&root.join("models/app/modified.dll"), b"mod");
    write(&root.join("models/app/notes.txt"), b"user");
    let path = record_path(root, &archive);
    let mut r: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for target in ["models/app/../../outside", "models/app/notes.txt"] {
        r["files"].as_array_mut().unwrap().push(json!({"path": target, "size": 4}));
        r["digests"][target] = json!(sha256_file(&outside, &|| false).unwrap().unwrap());
    }
    write(&path, &serde_json::to_vec(&r).unwrap());
    let next = tar(&[("app", b"new", None)]);
    let replacement = spec(archive.dest_rel, &next, Extract::Flat);
    cached(root, &replacement, &next);
    let all = [
        component(id, vec![replacement], &[]),
        component("shared-owner", vec![spec("models/app/shared.dll", b"old", Extract::None)], &[]),
    ];
    installation::fetch(root, &all, &[id.into()], &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
    assert!(!root.join("models/app/retire.dll").exists());
    assert_eq!(fs::read(root.join("models/app/app")).unwrap(), b"new");
    assert_eq!(fs::read(root.join("models/app/modified.dll")).unwrap(), b"mod");
    assert_eq!(fs::read(root.join("models/app/shared.dll")).unwrap(), b"old");
    assert_eq!(fs::read(root.join("models/app/notes.txt")).unwrap(), b"user");
    assert_eq!(fs::read(outside).unwrap(), b"user");
}

#[test]
fn unrelated_receipt_and_foreign_tree_do_not_authorize_removal() {
    for (extract, old_archive, old_app, library, new_app) in [
        (Extract::Flat, "models/app/other.tgz", "app", "other.dll", "app"),
        (Extract::Flat, "models/app/app.tgz", "other", "other.dll", "app"),
        (Extract::Tree, "models/app/app.tgz", "pkg/bin/app", "private/other.dll", "pkg/bin/app"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let first = tar(&[(old_app, b"old", None), (library, b"user", None)]);
        let prior = spec(old_archive, &first, extract);
        cached(root, &prior, &first);
        let old = component("unrelated", vec![prior.clone()], &[]);
        installation::fetch(root, &[old], &["unrelated".into()], &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
        let next = tar(&[(new_app, b"new", None)]);
        let current = spec("models/app/app.tgz", &next, extract);
        if old_archive != current.dest_rel {
            fs::copy(record_path(root, &prior), record_path(root, &current)).unwrap();
        }
        cached(root, &current, &next);
        let markers: &'static [Marker] = if extract == Extract::Tree {
            &[Marker { rel: "models/app/pkg/bin/app", expect: 3 }]
        } else {
            &[Marker { rel: "models/app/app", expect: 3 }]
        };
        let c = component("replacement", vec![current], markers);
        installation::fetch(root, &[c], &["replacement".into()], &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
        assert_eq!(fs::read(root.join("models/app").join(new_app)).unwrap(), b"new");
        assert_eq!(fs::read(root.join("models/app").join(library)).unwrap(), b"user");
    }
}
