use super::*;

// Role IDs may themselves contain hyphens and digits. Parse the timestamp from the right.
pub(super) fn key(path: &Path) -> Option<(&str, u32, u32, u64)> {
    let stem = path.file_stem()?.to_str()?;
    let (prefix, tail) = stem.rsplit_once('-')?;
    let (id_date, time, sequence) = if prefix.rsplit_once('-')?.1.len() == 8 {
        (prefix, tail, 1)
    } else {
        let (id_date, time) = prefix.rsplit_once('-')?;
        (id_date, time, tail.parse().ok()?)
    };
    let (id, date) = id_date.rsplit_once('-')?;
    if date.len() != 8 || time.len() != 6 || !is_id(id) {
        return None;
    }
    Some((id, date.parse().ok()?, time.parse().ok()?, sequence))
}

pub(super) fn latest(root: &Path, id: &str) -> Result<Value, String> {
    let review = match last_review(&review_files(root)?, id) {
        None => return Ok(Value::Null),
        Some(Err(_)) => return Ok(json!({ "role": id, "problem": true })),
        Some(Ok(review)) => review,
    };
    let mut comparison = Map::new();
    for (name, _) in COMPARED {
        let row = &review["before"]["change"][name];
        if let (Some(before), Some(now)) = (row["before"].as_f64(), row["now"].as_f64()) {
            comparison.insert(name.into(), json!({ "before": before, "now": now }));
        }
    }
    Ok(json!({
        "role": id,
        "quotes": texts(&review, "quotes"),
        "fixes": texts(&review, "fixes"),
        "goal": review["goal"].as_str().map(str::trim).filter(|s| !s.is_empty()),
        "comparison": comparison,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_files_are_not_mutation_targets() {
        let _lang = crate::i18n::test_language("en");
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_starters(root).unwrap();
        let original = load(root, "boss").unwrap();
        let copy = json!({"id":"my-boss","name":"Manager","scene":{"cast":["A","B"]}});
        take(root, Some("boss"), Some(&copy), "en", true).unwrap();
        let saved = load(root, "my-boss").unwrap();
        assert_eq!(saved["scene"], copy["scene"]);
        assert_eq!(saved["checks"], original["checks"]);
        assert_eq!(user_file(root, "my-boss").unwrap(), role_file(root, "my-boss"));
        for (id, _) in STARTERS {
            for target in [id.to_owned(), id.to_uppercase()] {
                assert!(remove_with(root, &target, |_| panic!("protected file")).is_err());
                let changes = json!({"id":target,"name":"Change"});
                for source in [None, Some("my-boss")] {
                    assert!(take(root, source, Some(&changes), "en", true).is_err());
                }
            }
            assert!(take(root, Some(id), None, "en", true).is_err());
        }
        assert_eq!(current_id().as_deref(), Some("my-boss"));
        let role = playing().unwrap();
        let lines = [json!({"text":"private"})];
        keep_review(root, &role, &lines, 2, &json!({"words":1}), &json!({"goal":"first"})).unwrap();
        let notes = json!({"quotes":["a","b","c"], "fixes":["d","e","f"], "goal":"second"});
        keep_review(root, &role, &lines, 3, &json!({"words":3}), &notes).unwrap();
        let review = latest(root, "my-boss").unwrap();
        assert_eq!(review["comparison"]["words"], json!({"before":1.0,"now":3.0}));
        for field in ["quotes", "fixes", "goal"] {
            assert_eq!(review[field], notes[field]);
        }
        remove_with(root, "my-boss", |file| std::fs::remove_file(file).map_err(|e| e.to_string())).unwrap();
        assert!(current_id().is_none());
        assert!(!role_file(root, "my-boss").exists());
        assert_eq!(latest(root, "my-boss").unwrap(), review);
        let temporary = take(root, Some("boss"), Some(&json!({"turns":2})), "en", false).unwrap();
        assert_eq!(temporary["turns"], 2);
        assert_eq!(load(root, "boss").unwrap(), original);
        *current() = None;
    }

    #[test]
    fn only_the_exact_roles_latest_public_fields_are_projected() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = reviews(root);
        std::fs::create_dir_all(&folder).unwrap();
        assert!(latest(root, "boss").unwrap().is_null());
        std::fs::write(folder.join("boss-20261230-123456-9.json"), r#"{"goal":"old"}"#).unwrap();
        assert_eq!(latest(root, "boss").unwrap()["goal"], "old");
        let file = folder.join("boss-20261230-123456-10.json");
        let review = json!({
            "role":"boss", "quotes":["a","b","c"], "fixes":["d","e","f"], "goal":"speak",
            "lines":["private"], "file":"private", "before":{"change":change(&json!({"words":2}), &json!({"words":0}))}
        });
        std::fs::write(&file, review.to_string()).unwrap();
        std::fs::write(folder.join("boss-9-20261231-123456.json"), r#"{"goal":"private"}"#).unwrap();
        let result = latest(root, "boss").unwrap();
        assert_eq!(result["quotes"], review["quotes"]);
        assert_eq!(result["fixes"], review["fixes"]);
        assert_eq!(result["goal"], "speak");
        assert_eq!(result["comparison"], json!({"words":{"before":0.0,"now":2.0}}));
        assert!(!result.to_string().contains("private"));
        std::fs::write(file, r#"{"role":"stage","goal":"private"}"#).unwrap();
        assert_eq!(latest(root, "boss").unwrap()["problem"], true);
    }
}
