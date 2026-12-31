    fn import_component(id: &'static str) -> Component {
        Component {
            id, name: id.into(), purpose: String::new(), requirement: Requirement::Required,
            delivery: Delivery::Download, size: 3,
            files: &[FileSpec {
                dest_rel: "models/язык/model.bin", size: 3, extract: Extract::None,
                url: "https://example.invalid/model.bin",
                sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            }],
            markers: &[Marker { rel: "models/язык/model.bin", expect: 3 }],
            external_url: None,
        }
    }

    #[test]
    fn import_takes_only_files_of_the_exact_size() {
        let root = temp_root("import-dst");
        let src = temp_root("import-src");
        let roots = Roots::new(&root, &root.join("голос 音声"));
        let all = [import_component("langid"), import_component("excluded")];
        let tiny = &all[0];
        let dest = roots.target(tiny.files[0].dest_rel);
        sized(&dest, 3);
        std::fs::write(&dest, b"old").unwrap();
        let source = src.join("nested/model.bin");
        sized(&source, 2);
        sized(&src.join(".hidden").join("model.bin"), 1);
        sized(&src.join("other").join("config.json"), 7);
        let import = || import_from_dir_in(&roots, &all, &src, Some("langid"), true, false);
        assert_eq!(import().files, 0);
        std::fs::write(&source, b"bad").unwrap();
        let bad = import();
        assert_eq!(bad.files, 0);
        assert!(bad.imported.is_empty());
        assert!(!bad.errors.is_empty());
        assert_eq!(std::fs::read(&dest).unwrap(), b"old");
        std::fs::write(&source, b"abc").unwrap();
        let r = import();
        assert_eq!(r.imported, vec!["langid".to_string()]);
        assert_eq!(r.files, tiny.files.len());
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert!(installed::status_in(&roots, tiny, None).installed);
        assert_eq!(std::fs::read(&dest).unwrap(), b"abc");
        assert!(!root.join(tiny.files[0].dest_rel).exists());
        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_dir_all(&src).ok();
    }

    #[test]
    fn neighbor_link_skips_impossible_volume_but_explicit_copy_verifies() {
        let Some(other) = std::env::var_os("SPEECH_TEST_OTHER_VOLUME") else { return };
        let root = temp_root("neighbor-cross-volume");
        let src = PathBuf::from(other).join(root.file_name().unwrap());
        std::fs::create_dir(&src).unwrap();
        let roots = Roots::new(&root, &root.join("models"));
        let all = [import_component("neighbor-cross-volume")];
        let file = src.join("язык/model.bin");
        sized(&file, 3);
        assert!(storage::different_volumes(&src, &root));
        let import = |copy| import_from_dir_in(&roots, &all, &src, None, copy, true);
        let skipped = import(false);
        assert_eq!(skipped.files, 0);
        assert!(skipped.errors.is_empty(), "{:?}", skipped.errors);
        assert!(!import(true).errors.is_empty());
        std::fs::write(file, b"abc").unwrap();
        assert_eq!(import(true).files, 1);
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&src).unwrap();
    }

    #[test]
    fn healthy_neighbor_does_not_contend_with_a_download_writer() {
        let root = temp_root("neighbor-healthy");
        let src = temp_root("neighbor-other");
        let roots = Roots::new(&root, &root.join("models"));
        let all = [import_component("neighbor-healthy")];
        for path in [src.join("язык/model.bin"), roots.target(all[0].files[0].dest_rel)] {
            sized(&path, 3);
            std::fs::write(path, b"abc").unwrap();
        }
        let writer = transaction::Transaction::begin(&root, &root.join("models")).unwrap();
        let report = import_from_dir_in(&roots, &all, &src, None, false, true);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.files, 0);
        drop(writer);
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(src).unwrap();
    }

    #[test]
    fn claims_keep_one_writer_per_component() {
        let a = try_claim(&["roformer-q4".to_string()]).unwrap();
        assert!(try_claim(&["roformer-q4".to_string(), "roformer-q5".to_string()]).is_none());
        assert!(try_claim(&["roformer-q5".to_string()]).is_some(), "другой компонент качается параллельно");
        drop(a);
        assert!(try_claim(&["roformer-q4".to_string()]).is_some());
    }

    #[test]
    fn a_model_another_program_has_is_linked_in_and_says_where_from() {
        let root = temp_root("neighbor-dst");
        let other = temp_root("neighbor-src");
        let roots = Roots::new(&root, &root.join("models"));
        let all = [import_component("neighbor-langid")];
        let tiny = &all[0];
        // the neighbour keeps the model in a folder of the same name, under its own layout
        let in_neighbor = |rel: &str| {
            let rel = Path::new(rel);
            other.join("karaoke").join(rel.parent().unwrap().file_name().unwrap()).join(rel.file_name().unwrap())
        };
        for f in tiny.files {
            sized(&in_neighbor(f.dest_rel), f.size);
            std::fs::write(in_neighbor(f.dest_rel), b"abc").unwrap();
        }
        // the same names and sizes in another model's folder are not taken: nothing proves they are this model
        let decoy = temp_root("neighbor-decoy");
        for f in tiny.files {
            let path = decoy.join("other-model").join(Path::new(f.dest_rel).file_name().unwrap());
            sized(&path, f.size);
            std::fs::write(path, b"abc").unwrap();
            sized(&decoy.join(f.dest_rel), f.size);
        }
        assert!(import_from_neighbors_in(&roots, &all, &[("ace".to_string(), decoy.clone())], false).is_empty());
        assert!(!roots.target(tiny.files[0].dest_rel).exists());

        let took = import_from_neighbors_in(&roots, &all, &[("ace".into(), decoy.clone()), ("yue2".into(), other.clone())], false);
        assert!(took.contains(&(tiny.id.to_string(), "yue2".to_string())));
        let status = component_status(&root, tiny);
        assert!(status.installed);
        assert_eq!(status.taken_from.as_deref(), Some("yue2"));
        let dest = root.join(tiny.files[0].dest_rel);
        std::fs::write(in_neighbor(tiny.files[0].dest_rel), vec![7u8; tiny.files[0].size as usize]).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap()[0], 7, "a hard link: one file on disk for both programs");
        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_dir_all(&other).ok();
        std::fs::remove_dir_all(&decoy).ok();
    }
