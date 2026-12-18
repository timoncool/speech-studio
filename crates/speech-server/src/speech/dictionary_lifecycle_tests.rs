//! The whole life of a project's pronunciation dictionary, driven end to end: a project created with rules, the side
//! file the project file no longer carries, an edit of the text that must not undo a dictionary save, a dictionary save
//! that must not undo an autosave, clearing the last rule, a project written by an older version, a package that carries
//! the rules, and a large dictionary read page by page. The seams are the storage calls the routes use themselves; no
//! test waits on a clock, every interleaving is forced by a barrier or by the shared edit lock.

use super::{edit, from_text, load, save};
use crate::text::pron_dict::Entry;

fn entry(id: &str, find: &str, say: &str) -> Entry {
    Entry { id: id.into(), find: find.into(), say: say.into(), ..Default::default() }
}

fn ids(project: &super::SpeechProject) -> Vec<String> {
    project.dictionary.iter().map(|rule| rule.id.clone()).collect()
}

#[test]
fn a_project_dictionary_lives_beside_the_project_from_creation_to_deletion() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let mut project = from_text("P", "Замок стоял.", "Narrator");
    project.dictionary = vec![entry("e1", "замок", "з+амок"), entry("e2", "стоял", "стайал")];
    save(ws, "life1", &project).unwrap();

    // the project file no longer carries the rules: they are its own file, and both are read back as one project
    let thin: serde_json::Value = serde_json::from_slice(&std::fs::read(crate::speech::project_path(ws, "life1")).unwrap()).unwrap();
    assert_eq!(thin["dictionary"], serde_json::json!([]));
    let side: Vec<Entry> = serde_json::from_slice(&std::fs::read(ws.join("life1").join("dictionary.json")).unwrap()).unwrap();
    assert_eq!(side.iter().map(|rule| rule.id.as_str()).collect::<Vec<_>>(), ["e1", "e2"]);
    assert_eq!(ids(&load(ws, "life1").unwrap()), ["e1", "e2"]);

    // an edit of the text (the window's autosave) keeps the rules, and a rule added by another route keeps the text
    edit(ws, "life1", |project| project.name = "Renamed".into()).unwrap();
    edit(ws, "life1", |project| project.dictionary.push(entry("e3", "кот", "кот"))).unwrap();
    let after = load(ws, "life1").unwrap();
    assert_eq!((after.name.as_str(), ids(&after)), ("Renamed", vec!["e1".to_string(), "e2".into(), "e3".into()]));
    assert_eq!(
        serde_json::from_slice::<Vec<Entry>>(&std::fs::read(ws.join("life1").join("dictionary.json")).unwrap()).unwrap().len(),
        3,
        "a text save does not rewrite the rules and a dictionary save reaches the side file"
    );

    // removing the last rule is a save of the empty list, and reading the project afterwards does not bring it back
    edit(ws, "life1", |project| project.dictionary.clear()).unwrap();
    assert!(load(ws, "life1").unwrap().dictionary.is_empty());
    save(ws, "life1", &load(ws, "life1").unwrap()).unwrap();
    assert!(load(ws, "life1").unwrap().dictionary.is_empty(), "a dictionary removed on purpose stays removed");
}

#[test]
fn an_older_project_file_with_the_rules_inside_is_read_and_moves_them_out_on_save() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let mut old = from_text("P", "Hello", "Narrator");
    old.dictionary = vec![entry("inline", "hello", "hi")];
    std::fs::create_dir_all(ws.join("old1")).unwrap();
    // a project written by a build that knew no side file: the rules are in the project body
    std::fs::write(crate::speech::project_path(ws, "old1"), serde_json::to_vec_pretty(&old).unwrap()).unwrap();
    assert!(!ws.join("old1").join("dictionary.json").exists());
    let loaded = load(ws, "old1").unwrap();
    assert_eq!(ids(&loaded), ["inline"], "an old project reads as it always did");
    save(ws, "old1", &loaded).unwrap();
    assert!(ws.join("old1").join("dictionary.json").exists(), "saving moves the rules out of the project file");
    assert_eq!(ids(&load(ws, "old1").unwrap()), ["inline"]);
    let thin: serde_json::Value = serde_json::from_slice(&std::fs::read(crate::speech::project_path(ws, "old1")).unwrap()).unwrap();
    assert_eq!(thin["dictionary"], serde_json::json!([]));
}

#[test]
fn a_dictionary_save_and_a_text_save_overlap_without_either_losing_its_change() {
    // Both routes rewrite the whole project under the same read-modify-write lock. Whichever turn it takes, the second
    // one reads the first one's save: the rules of a dictionary save and the text of an autosave both stay.
    for round in 0..25 {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().to_path_buf();
        let pid = format!("race{round}");
        let mut project = from_text("P", "Hello", "Narrator");
        project.dictionary = vec![entry("start", "hello", "hi")];
        save(&ws, &pid, &project).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let text_ws = ws.clone();
        let text_pid = pid.clone();
        let rule_ws = ws.clone();
        let rule_pid = pid.clone();
        // the window's autosave: the project as the window holds it, whose body carries no dictionary
        let autosave = {
            let started = barrier.clone();
            std::thread::spawn(move || {
                started.wait();
                let mut window_copy = from_text("P", "Hello", "Narrator");
                window_copy.name = format!("autosaved-{round}");
                window_copy.dictionary.clear();
                edit(&text_ws, &text_pid, |stored| {
                    if window_copy.dictionary.is_empty() {
                        window_copy.dictionary = std::mem::take(&mut stored.dictionary);
                    }
                    *stored = window_copy;
                })
                .unwrap();
            })
        };
        // an agent or another window replaces the rules through the dictionary route
        let dictionary = {
            let started = barrier.clone();
            std::thread::spawn(move || {
                started.wait();
                edit(&rule_ws, &rule_pid, |stored| {
                    stored.dictionary = vec![entry("agent", "hello", "hey")];
                })
                .unwrap();
            })
        };
        autosave.join().unwrap();
        dictionary.join().unwrap();
        let final_project = load(&ws, &pid).unwrap();
        assert_eq!(final_project.name, format!("autosaved-{round}"), "the autosave's text stays");
        assert_eq!(ids(&final_project), ["agent"], "the dictionary save's rules stay, neither save writes the other's state back");
        assert_eq!(
            serde_json::from_slice::<Vec<Entry>>(&std::fs::read(ws.join(&pid).join("dictionary.json")).unwrap()).unwrap()[0].id,
            "agent"
        );
    }
}

#[test]
fn a_package_of_a_project_with_an_old_inline_dictionary_restores_the_rules_beside_the_project() {
    let root = tempfile::tempdir().unwrap();
    let mut project = from_text("Book", "Hello", "Narrator");
    project.dictionary = vec![entry("packed", "hello", "hi")];
    let pid = format!("pkg{}", crate::platform::ids::new_id());
    save(&root.path().join("workspace"), &pid, &project).unwrap();
    let speech = crate::speech::SpeechPaths {
        repo_root: root.path().into(),
        workspace: root.path().join("workspace"),
        voices_dir: root.path().join("voices"),
        models_root: root.path().join("models"),
    };
    let (name, _) = super::package::pack(&speech, &pid, false).unwrap();
    let bytes = std::fs::read(speech.workspace.join(&pid).join("exports").join(name)).unwrap();
    // the archive carries the rules inside project.json, as older builds read them; a fresh workspace gets them back
    let other = tempfile::tempdir().unwrap();
    let dest = crate::speech::SpeechPaths {
        repo_root: other.path().into(),
        workspace: other.path().join("workspace"),
        voices_dir: other.path().join("voices"),
        models_root: other.path().join("models"),
    };
    let (restored, _) = super::package::unpack(&dest, &bytes).unwrap();
    let loaded = load(&dest.workspace, &restored).unwrap();
    assert_eq!(ids(&loaded), ["packed"], "a package does not drop the project's rules");
    save(&dest.workspace, &restored, &loaded).unwrap();
    assert!(dest.workspace.join(&restored).join("dictionary.json").exists(), "the restored project keeps its rules in its own file");
    assert_eq!(ids(&load(&dest.workspace, &restored).unwrap()), ["packed"]);
}

#[test]
fn a_large_dictionary_round_trips_through_its_side_file_and_still_matches_its_rules() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let mut project = from_text("P", "слово7 и слово19999", "Narrator");
    project.dictionary = (0..20_000).map(|n| entry(&format!("e{n}"), &format!("слово{n}"), &format!("say{n}"))).collect();
    save(ws, "big1", &project).unwrap();
    let loaded = load(ws, "big1").unwrap();
    assert_eq!(loaded.dictionary.len(), 20_000);
    assert_eq!((loaded.dictionary[7].say.as_str(), loaded.dictionary[19_999].say.as_str()), ("say7", "say19999"));
    let applied = crate::text::pron_dict::apply("слово7 и слово19999", &loaded.dictionary, &crate::text::pron_dict::Scope { lang: "ru", voice: None, engine: "higgs" }, false);
    assert_eq!(applied.text, "say7 и say19999", "the rules found through the index are the ones in the file");
    let counted = crate::text::pron_dict::counts("слово7 и слово19999", &loaded.dictionary);
    assert_eq!(counted.iter().filter(|(_, n)| *n > 0).count(), 2);
}
