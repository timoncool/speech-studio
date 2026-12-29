use super::*;

const FILES: &[(&str, &[u8])] = &[
    ("engine/model", b"weights"),
    ("engine/model.json", b"receipt"),
    (".download/model.part", b"partial"),
    (".download/model.part.done", b"offsets"),
    (".setup-download.json", br#"{"active":null}"#),
];

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("studio");
    let home = tmp.path().join(HOME);
    fs::create_dir(&home).unwrap();
    for (name, bytes) in FILES {
        let path = root.join("models").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    fs::write(root.join("models/active.json"), br#"{"n":"a"}"#).unwrap();
    fs::write(home.join(".studio-write-probe"), b"user").unwrap();
    fs::write(root.join("models.leaving"), b"user").unwrap();
    fs::create_dir(root.join("models.arriving")).unwrap();
    (tmp, root, home)
}

fn verify(root: &Path, home: &Path, moved: bool, settings: &[u8]) {
    let place = root.join("models");
    assert_eq!(link_target(&place).is_some(), moved);
    assert_eq!(home.join("models").exists(), moved);
    for (name, bytes) in FILES {
        assert_eq!(fs::read(place.join(name)).unwrap(), *bytes);
    }
    assert_eq!(fs::read(place.join("active.json")).unwrap(), settings);
    assert_eq!(fs::read(home.join(".studio-write-probe")).unwrap(), b"user");
    assert_eq!(fs::read(root.join("models.leaving")).unwrap(), b"user");
    assert!(root.join("models.arriving").is_dir());
    assert!(!root.join(".speech-txn/journal.json").exists());
    drop(speech_setup::try_claim_storage(root, &place).unwrap());
    speech_setup::recover_installation(root, &place).unwrap();
    assert_eq!(fs::read_dir(place.join(".speech-txn")).unwrap().count(), 1);
}

fn contend(root: &Path, home: &Path) {
    let other = root.with_file_name("second");
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let local = root.join("models");
            let external = home.join("models");
            for (profile, models) in [(root, &local), (&other, &local), (&other, &external)] {
                let err = speech_setup::try_claim_storage(profile, models).err().expect("second writer admitted");
                assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock, "{err}");
            }
            assert!(writer(root).is_err());
            assert!(crate::app::Downloads::open(root).snapshot().is_err(),
                "a moving library must not be opened as an empty download queue");
        }).join().unwrap();
    });
}

#[test]
fn transitions() {
    for copy in [false, true] {
        let (_tmp, root, home) = fixture();
        let mut expected = br#"{"n":"a"}"#;
        for returning in [false, true] {
            for failure in [true, false] {
                let permit = reserve(&root).unwrap();
                let mut movement = Movement::prepare(&root, (!returning).then_some(home.as_path())).unwrap().unwrap();
                assert!(!movement.copy);
                movement.copy = copy;
                let mut seen = vec![];
                let mut changed = false;
                let result = movement.run(&AtomicBool::new(false), &mut |_| {
                    if !changed {
                        expected = if returning { br#"{"n":"c"}"# } else { br#"{"n":"b"}"# };
                        let _settings = crate::engines::models::selection_writes();
                        fs::write(root.join("models/active.json"), expected).unwrap();
                        changed = true;
                    }
                }, &mut |point| {
                    seen.push(point);
                    contend(&root, &home);
                    if failure && point == Boundary::Switched {
                        bail!("switch failed");
                    }
                    Ok(())
                });
                drop(permit);
                if copy {
                    assert!(seen.starts_with(&[Boundary::Copied, Boundary::Published]), "{result:?}");
                } else {
                    assert_eq!(seen.first(), Some(&Boundary::Published), "{result:?}");
                }
                assert_eq!(changed, copy);
                if failure {
                    assert_eq!(result.unwrap_err().to_string(), "switch failed");
                    assert_eq!(seen.last(), Some(&Boundary::Restored));
                } else {
                    result.unwrap();
                    assert_eq!(seen.last(), Some(&Boundary::Switched));
                }
                verify(&root, &home, failure == returning, expected);
            }
        }
    }
}

#[test]
fn cancel_and_retry() {
    let (_tmp, root, home) = fixture();
    let pending = root.join("models/active.json.tmp");
    fs::write(&pending, b"unfinished").unwrap();
    for returning in [false, true] {
        for phase in ["partial", "cancel", "copied", "publish"] {
            let permit = reserve(&root).unwrap();
            let mut movement = Movement::prepare(&root, (!returning).then_some(home.as_path())).unwrap().unwrap();
            movement.copy = true;
            let cancel = AtomicBool::new(false);
            let mut changed = false;
            let mut seen = Vec::new();
            let result = movement.run(&cancel, &mut |_| {
                if changed { return; }
                changed = true;
                match phase {
                    "partial" => {
                        let parent = if returning { &root } else { &home };
                        let stage = fs::read_dir(parent).unwrap().map(|entry| entry.unwrap())
                            .find(|e| e.file_name().to_string_lossy().starts_with("models.arriving-")).unwrap();
                        fs::write(stage.path().join(".download/model.part"), b"corrupt").unwrap();
                    }
                    "cancel" => cancel.store(true, Ordering::Release),
                    _ => {}
                }
            }, &mut |point| {
                seen.push(point);
                contend(&root, &home);
                if (phase == "copied" && point == Boundary::Copied) || point == Boundary::Published {
                    cancel.store(true, Ordering::Release);
                }
                Ok(())
            });
            assert!(changed);
            let error = result.unwrap_err();
            if phase == "copied" || phase == "publish" {
                assert_eq!(error.to_string(), "move cancelled");
                if phase == "copied" {
                    assert_eq!(seen, [Boundary::Copied]);
                } else {
                    assert_eq!(seen, [Boundary::Copied, Boundary::Published, Boundary::Restored]);
                }
                for parent in [&root, &home] {
                    for entry in fs::read_dir(parent).unwrap() {
                        let name = entry.unwrap().file_name();
                        assert!(!name.to_string_lossy().starts_with("models.arriving-"));
                        assert!(!name.to_string_lossy().starts_with("models.leaving-"));
                    }
                }
            }
            drop(permit);
            assert_eq!(fs::read(&pending).unwrap(), b"unfinished");
            verify(&root, &home, returning, br#"{"n":"a"}"#);
        }
        run_move(&root, (!returning).then_some(home.as_path()), &AtomicBool::new(false), &mut |_| {}).unwrap();
        verify(&root, &home, !returning, br#"{"n":"a"}"#);
    }
}

#[test]
fn foreign_links() {
    let (_tmp, root, home) = fixture();
    let place = root.join("models");
    let nested = place.join("nested");
    let external = home.join("models");
    fs::write(home.join("foreign.bin"), b"unrelated").unwrap();
    make_link(&home, &nested).unwrap();
    assert!(linked(&fs::symlink_metadata(&nested).unwrap()));
    assert_eq!(nested.canonicalize().unwrap(), home.canonicalize().unwrap());
    let error = move_out(&root, &home, &AtomicBool::new(false), &mut |_| {}).unwrap_err();
    assert_eq!(error.to_string(), "unsafe model entry: nested");
    assert_eq!(fs::read(nested.join("foreign.bin")).unwrap(), b"unrelated");
    assert_eq!(fs::read(place.join("engine/model")).unwrap(), b"weights");
    assert!(!external.exists());
    remove_link(&nested).unwrap();
    fs::rename(&place, &external).unwrap();
    make_link(&external, &place).unwrap();
    assert!(linked(&fs::symlink_metadata(&place).unwrap()));
    assert_eq!(place.canonicalize().unwrap(), external.canonicalize().unwrap());
    let error = move_back(&root, &AtomicBool::new(false), &mut |_| {}).unwrap_err();
    assert_eq!(error.to_string(), "unmanaged models link");
    assert!(linked(&fs::symlink_metadata(&place).unwrap()));
    for (name, bytes) in FILES {
        assert_eq!(fs::read(external.join(name)).unwrap(), *bytes);
    }
    assert_eq!(fs::read(place.join("active.json")).unwrap(), br#"{"n":"a"}"#);
    assert_eq!(fs::read(home.join("foreign.bin")).unwrap(), b"unrelated");
}
