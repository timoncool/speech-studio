    #[test]
    fn import_takes_only_files_of_the_exact_size() {
        let root = temp_root("import-dst");
        let src = temp_root("import-src");
        let all = manifest();
        let tiny = all.iter().find(|c| c.id == "langid").unwrap();
        for f in tiny.files {
            let name = Path::new(f.dest_rel).file_name().unwrap();
            sized(&src.join("nested").join(name), f.size);
        }
        sized(&src.join(".hidden").join("model.bin"), 1);
        sized(&src.join("other").join("config.json"), 7);
        let r = import_from_dir(&root, &src, Some("langid"), true, false);
        assert_eq!(r.imported, vec!["langid".to_string()]);
        assert_eq!(r.files, tiny.files.len());
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert!(component_status(&root, tiny).installed);
        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_dir_all(&src).ok();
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
        let tiny = manifest().into_iter().find(|c| c.id == "langid").unwrap();
        // the neighbour keeps the model in a folder of the same name, under its own layout
        let in_neighbor = |rel: &str| {
            let rel = Path::new(rel);
            other.join("karaoke").join(rel.parent().unwrap().file_name().unwrap()).join(rel.file_name().unwrap())
        };
        for f in tiny.files {
            sized(&in_neighbor(f.dest_rel), f.size);
        }
        // the same names and sizes in another model's folder are not taken: nothing proves they are this model
        let decoy = temp_root("neighbor-decoy");
        for f in tiny.files {
            sized(&decoy.join("other-model").join(Path::new(f.dest_rel).file_name().unwrap()), f.size);
        }
        assert!(import_from_neighbors(&root, &[("ace".to_string(), decoy.clone())], false).is_empty());

        let took = import_from_neighbors(&root, &[("yue2".to_string(), other.clone())], false);
        assert!(took.contains(&("langid".to_string(), "yue2".to_string())));
        let status = component_status(&root, &tiny);
        assert!(status.installed);
        assert_eq!(status.taken_from.as_deref(), Some("yue2"));
        let dest = root.join(tiny.files[0].dest_rel);
        std::fs::write(in_neighbor(tiny.files[0].dest_rel), vec![7u8; tiny.files[0].size as usize]).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap()[0], 7, "a hard link: one file on disk for both programs");
        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_dir_all(&other).ok();
        std::fs::remove_dir_all(&decoy).ok();
    }
