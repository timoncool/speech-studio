use super::{archive, json, read_document, sp, speech_jobs, Scope, SpeechPaths, SpeechProject, Value};
use serde::Deserialize;
use std::collections::HashSet;

#[cfg(test)]
thread_local! {
    static PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static BATCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DRAMA_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn decode<'a, T: Deserialize<'a>>(text: &'a str, path: &std::path::Path) -> Result<T, String> {
    #[cfg(test)]
    PARSES.set(PARSES.get() + 1);
    serde_json::from_str(text).map_err(|error| format!("{}: {error}", path.display()))
}

pub(super) fn summary(p: &SpeechPaths, pid: &str, scope: Scope) -> Result<Option<Value>, String> {
    let snapshot = read_document(&p.workspace, pid, false, |text, metadata, plan| {
        let path = crate::speech::project_path(&p.workspace, pid);
        // Both writers put kind first. Older files may put it after the chapters.
        let first = text.trim_start().strip_prefix('{').map(str::trim_start)
            .and_then(|s| s.strip_prefix("\"kind\"")).map(str::trim_start)
            .and_then(|s| s.strip_prefix(':')).map(str::trim_start);
        let kind = match first {
            Some(s) if s.starts_with("\"speech\"") => sp::KIND,
            Some(s) if s.starts_with("\"listening\"") => crate::listening::KIND,
            _ => {
                #[derive(Deserialize)]
                struct Header { kind: Option<Value> }
                if !text.trim_start().starts_with('{') {
                    decode::<serde::de::IgnoredAny>(text, &path)?;
                    return Ok(None);
                }
                match decode::<Header>(text, &path)?.kind.as_ref().and_then(Value::as_str) {
                    Some(sp::KIND) => sp::KIND,
                    Some(crate::listening::KIND) => crate::listening::KIND,
                    _ => return Ok(None),
                }
            }
        };
        let live = if kind == sp::KIND { archive::card(&p.workspace, pid) } else { None };
        if !scope.includes(live.is_some()) {
            return Ok(None);
        }
        let modified = metadata.modified().map_err(|e| e.to_string())?;
        let mtime = modified.duration_since(std::time::UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs();
        if kind == crate::listening::KIND {
            #[cfg(test)]
            crate::listening::ListenProject::card_read(&p.workspace.join(pid));
            let recording = decode(text, &path)?;
            let mut card = crate::listening::summary(&recording);
            card["pid"] = json!(pid);
            card["kind"] = json!(kind);
            card["mtime"] = json!(mtime);
            return Ok(Some((card, None)));
        }
        let mut project: SpeechProject = decode(text, &path)?;
        let mut card = json!({
            "pid": pid, "kind": kind, "mtime": mtime, "name": project.name, "created": project.created,
        });
        if let Some(live) = live {
            card["live"] = live;
        }
        if let Err(error) = crate::speech::storage::attach_verified_dictionary(&p.workspace.join(pid), &mut project, plan) {
            card["dictionary_error"] = json!(error);
        }
        Ok(Some((card, Some(project))))
    })?;
    let Some((mut card, project)) = snapshot else { return Ok(None) };
    if let Some(project) = project {
        let silent = if card.get("dictionary_error").is_some() {
            None
        } else {
            let dictionary = crate::text::pron_dict::compiled_with_global(&p.repo_root, &project.dictionary);
            match dictionary {
                Ok(compiled) => Some(silent_blocks(p, &project, &compiled)),
                Err(error) => {
                    card["dictionary_error"] = json!(error);
                    None
                }
            }
        };
        let (total, ready) = if let Some(silent) = silent {
            let total = project.blocks().count() - silent.len();
            let ready = ready_count(p, pid, project, &silent);
            (total, ready)
        } else {
            (project.blocks().filter(|b| !b.hidden && !sp::silent_for(&project, b)).count(), 0)
        };
        card["blocks"] = json!(total);
        card["ready"] = json!(ready);
    }
    Ok(Some(card))
}

fn silent_blocks(p: &SpeechPaths, project: &SpeechProject, dictionary: &crate::text::pron_dict::Compiled) -> HashSet<String> {
    use crate::text::pron_dict;
    let mut silent = HashSet::new();
    for block in project.blocks() {
        let engine = project.engine_of(block);
        if block.hidden {
            silent.insert(block.id.clone());
        } else if engine != crate::engines::models::DRAMA_TTS {
            if sp::silent_for(project, block) {
                silent.insert(block.id.clone());
            }
        } else {
            // Plain prose has no markup, speaker labels or directions to strip.
            // Only a dictionary replacement can turn its words into a direction.
            let text = &block.text;
            let plain = text.chars().all(|c| c.is_alphanumeric() || c.is_whitespace()
                || matches!(c, '.' | ',' | '!' | '?' | '…' | '-' | '–' | '—' | ';' | '«' | '»' | '"' | '\''));
            if plain && !text.chars().any(char::is_alphanumeric) {
                silent.insert(block.id.clone());
                continue;
            }
            if plain {
                let candidates = dictionary.candidates(text);
                if candidates.is_empty() {
                    continue;
                }
                let lang = crate::text::prep::block_lang(text, project.lang_of(block));
                let voice = project.voice_of(block);
                let scope = pron_dict::Scope { engine, lang: &lang, voice: voice.as_deref() };
                if !candidates.iter().any(|&i| dictionary.slots[i].entry.applies(&scope)) {
                    continue;
                }
            }
            #[cfg(test)]
            DRAMA_CHECKS.set(DRAMA_CHECKS.get() + 1);
            if sp::silent_for(project, block) {
                silent.insert(block.id.clone());
                continue;
            }
            let active = block.active.and_then(|n| block.takes.iter().find(|take| take.n == n));
            if sp::active_approved(block) || active.is_some_and(|take| take.source == "own") {
                continue;
            }
            let voice = project.voice_of(block);
            let opts = crate::speech::preparation::opts(p, project, project.lang_of(block), engine, voice.as_deref(), &[], false);
            let draft = crate::text::prep::prepare_compiled(text, &opts.rules(), dictionary);
            let spoken = crate::speech::text::projected_speech(&draft.prepared.text, &draft.lang, engine, false);
            if sp::says_nothing(&spoken) {
                silent.insert(block.id.clone());
            }
        }
    }
    silent
}

fn ready_count(p: &SpeechPaths, pid: &str, mut project: SpeechProject, silent: &HashSet<String>) -> usize {
    // Explicit links depend on physical chapter positions, including inactive rows.
    if project.blocks().any(|b| b.match_previous.is_some()) {
        let keys = speech_jobs::keys_cached(p, &project);
        let stale = speech_jobs::stale_matches(p, pid, &project, &keys);
        return project.blocks().filter(|b| !silent.contains(&b.id) && !stale.contains(&b.id)
            && sp::status_for(&project, b, &keys[&b.id]) == "ready").count();
    }
    let mut ready = 0;
    let mut candidates = HashSet::new();
    for block in project.blocks().filter(|b| !silent.contains(&b.id)) {
        let Some(take) = block.active.and_then(|n| block.takes.iter().find(|t| t.n == n)) else { continue };
        if take.pending_recording.is_some() {
            continue;
        }
        if sp::active_approved(block) {
            ready += 1;
        } else {
            candidates.insert(block.id.clone());
        }
    }
    if candidates.is_empty() {
        return ready;
    }

    let mut ids = HashSet::new();
    // Old documents with repeated or absent ids use the last key for every occurrence.
    if !project.blocks().all(|b| ids.insert(&b.id)) {
        let keys = speech_jobs::keys_cached(p, &project);
        return project.blocks().filter(|b| !silent.contains(&b.id)
            && sp::status_for(&project, b, &keys[&b.id]) == "ready").count();
    }

    let sources = sp::continuation_index(&project);
    let mut context = HashSet::new();
    let mut continued = HashSet::new();
    for block in project.blocks().filter(|b| candidates.contains(&b.id)) {
        if block.own_ref.is_none() && !crate::engines::is_cloud(project.engine_of(block)) {
            if let Some((source, _)) = sources.get(block.id.as_str()) {
                continued.insert(block.id.clone());
                context.insert(source.id.clone());
            }
        }
    }
    project.settings.continuation = !continued.is_empty();
    for chapter in &mut project.chapters {
        chapter.blocks.retain(|b| candidates.contains(&b.id) || context.contains(&b.id));
    }

    // Isolated takes neither consume nor supply context. Put them before all chains
    // and hide them from continuation_index only; visibility is not a key input.
    let mut isolated = 0;
    if project.settings.continuation {
        let mut independent = Vec::new();
        for chapter in &mut project.chapters {
            let blocks = std::mem::take(&mut chapter.blocks);
            for mut block in blocks {
                if !continued.contains(&block.id) && !context.contains(&block.id) {
                    block.hidden = true;
                    independent.push(block);
                } else {
                    chapter.blocks.push(block);
                }
            }
        }
        if !independent.is_empty() {
            isolated = independent.len();
            let first = &mut project.chapters[0].blocks;
            independent.append(first);
            *first = independent;
        }
        // Separate chains of the same voice must still start without a reference.
        let exposed: HashSet<_> = sp::continuation_index(&project).into_keys()
            .filter(|id| candidates.contains(*id) && !continued.contains(*id))
            .map(str::to_owned).collect();
        if !exposed.is_empty() {
            let mut chapters = std::mem::take(&mut project.chapters);
            for chapter in &mut chapters {
                let blocks = std::mem::take(&mut chapter.blocks);
                for block in blocks {
                    if exposed.contains(&block.id) {
                        let mut boundary = format!("boundary:{}", block.id);
                        while candidates.contains(&boundary) || context.contains(&boundary) {
                            boundary.insert(0, ':');
                        }
                        chapter.blocks.push(sp::Block {
                            id: boundary, text: "x".into(), speaker: block.speaker.clone(),
                            voice: block.voice.clone(), lang: block.lang.clone(), ..Default::default()
                        });
                    }
                    chapter.blocks.push(block);
                }
            }
            project.chapters = chapters;
        }
    }
    let keys = speech_jobs::keys_cached(p, &project);
    if isolated != 0 {
        for block in &mut project.chapters[0].blocks[..isolated] {
            block.hidden = false;
        }
    }
    #[cfg(test)]
    {
        KEYS.set(KEYS.get() + keys.len());
        BATCHES.set(BATCHES.get() + 1);
    }
    ready += project.blocks().filter(|b| candidates.contains(&b.id)
        && sp::status_for(&project, b, &keys[&b.id]) == "ready").count();
    ready
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, UNIX_EPOCH};

    #[tokio::test]
    async fn alternating_takes() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let p = super::super::paths(&state);
        let mut book = sp::from_lines("Sparse", &"Hello.\n".repeat(5000), "N");
        book.settings.continuation = true;
        for (i, block) in book.chapters[0].blocks.iter_mut().enumerate() {
            if i % 2 == 0 || i == 4999 {
                block.active = Some(1);
                block.takes.push(sp::Take { n: 1, file: format!("{i}.wav"), ..Default::default() });
            }
        }
        let keys = speech_jobs::keys_checked(&p, &book).unwrap();
        for block in &mut book.chapters[0].blocks {
            if let Some(take) = block.takes.first_mut() {
                take.key = keys[&block.id].clone();
            }
        }
        crate::speech::save(&p.workspace, "sparse", &book).unwrap();
        KEYS.set(0);
        BATCHES.set(0);
        let card = summary(&p, "sparse", Scope::Library).unwrap().unwrap();
        assert_eq!(card["blocks"], 5000);
        assert_eq!(card["ready"], 2501);
        assert_eq!(KEYS.get(), 2501);
        assert_eq!(BATCHES.get(), 1);
    }

    #[tokio::test]
    async fn drama_dictionary_snapshot() {
        use crate::text::pron_dict::{compiled_with_global, save_global, Entry};
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let p = super::super::paths(&state);
        let mut book = sp::from_lines("Drama", "Alpha\nBeta", "N");
        book.settings.engine = crate::engines::models::DRAMA_TTS.into();
        let rule = |find: &str| Entry {
            id: "one".into(), find: find.into(), say: "(whispering)".into(), ..Default::default()
        };
        save_global(&p.repo_root, &[rule("Alpha")]).unwrap();
        let first = compiled_with_global(&p.repo_root, &book.dictionary).unwrap();
        save_global(&p.repo_root, &[rule("Beta")]).unwrap();
        let second = compiled_with_global(&p.repo_root, &book.dictionary).unwrap();
        let blocks = &book.chapters[0].blocks;
        assert_eq!(silent_blocks(&p, &book, &first), HashSet::from([blocks[0].id.clone()]));
        assert_eq!(silent_blocks(&p, &book, &second), HashSet::from([blocks[1].id.clone()]));
    }

    #[tokio::test]
    async fn repeated_voiced_book() {
        use crate::text::pron_dict::{save_global, Entry};

        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let p = super::super::paths(&state);
        let mut book = sp::from_lines("Voiced", &"Hello.\n".repeat(5000), "N");
        book.chapters[0].blocks[0].text = "First.".into();
        let keys = speech_jobs::keys_checked(&p, &book).unwrap();
        for block in &mut book.chapters[0].blocks {
            block.active = Some(1);
            block.takes.push(sp::Take {
                n: 1, file: format!("{}.wav", block.id), key: keys[&block.id].clone(), ..Default::default()
            });
        }
        crate::speech::save(&p.workspace, "voiced", &book).unwrap();
        let read = || summary(&p, "voiced", Scope::Library).unwrap().unwrap();
        let original = read();
        assert_eq!(original["ready"], 5000);
        assert_eq!(read(), original);
        let rule = Entry { id: "first".into(), find: "First".into(), say: "Next".into(), ..Default::default() };
        save_global(&p.repo_root, &[rule]).unwrap();
        let mut changed = original.clone();
        changed["ready"] = json!(4999);
        assert_eq!(read(), changed);
        assert_eq!(read(), changed);
        save_global(&p.repo_root, &[]).unwrap();
        assert_eq!(read(), original);
    }

    #[tokio::test]
    async fn approved_and_pending() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let p = super::super::paths(&state);
        let mut book = sp::from_lines("Reviewed", &"Hello.\n".repeat(5000), "N");
        book.settings.continuation = true;
        for block in &mut book.chapters[0].blocks {
            block.active = Some(1);
            block.review = "approved".into();
            block.takes.push(sp::Take { n: 1, file: format!("{}.wav", block.id), ..Default::default() });
        }
        let check = |book: &SpeechProject, ready: usize, keys: usize| {
            crate::speech::save(&p.workspace, "reviewed", book).unwrap();
            KEYS.set(0);
            let card = summary(&p, "reviewed", Scope::Library).unwrap().unwrap();
            assert_eq!(card["blocks"], 5000);
            assert_eq!(card["ready"], ready);
            assert_eq!(KEYS.get(), keys);
        };
        check(&book, 5000, 0);
        book.chapters[0].blocks[4998].takes[0].pending_recording = Some("recording".into());
        check(&book, 4999, 0);
        book.chapters[0].blocks[4999].review.clear();
        let target = &book.chapters[0].blocks[4999];
        let key = speech_jobs::key_for_text(&p, &book, target, &target.text);
        book.chapters[0].blocks[4999].takes[0].key = key;
        check(&book, 4999, 2);
    }

    #[tokio::test]
    async fn unvoiced_drama() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let p = super::super::paths(&state);
        let mut book = sp::from_lines("Drama", &"Привет, мир!\n".repeat(5000), "N");
        book.settings.engine = crate::engines::models::DRAMA_TTS.into();
        assert_eq!(book.blocks().count(), 5000);
        for checks in [0, 2] {
            if checks > 0 {
                book.chapters[0].blocks[0].text = "(тихо)".into();
                book.chapters[0].blocks[1].text = "Local".into();
                book.dictionary.push(crate::text::pron_dict::Entry {
                    id: "local".into(), find: "Local".into(), say: "(whispering)".into(), ..Default::default()
                });
            }
            crate::speech::save(&p.workspace, "drama", &book).unwrap();
            PARSES.set(0);
            KEYS.set(0);
            DRAMA_CHECKS.set(0);
            let card = summary(&p, "drama", Scope::Library).unwrap().unwrap();
            assert_eq!(PARSES.get(), 1);
            assert_eq!(KEYS.get(), 0);
            assert_eq!(DRAMA_CHECKS.get(), checks);
            assert_eq!(card["blocks"], 5000 - checks);
            assert_eq!(card["ready"], 0);
            assert!(card.get("dictionary_error").is_none());
        }
    }

    #[tokio::test]
    async fn mixed_books() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let p = super::super::paths(&state);
        let stamp = |pid: &str, seconds| {
            let path = crate::speech::project_path(&p.workspace, pid);
            fs::File::options().write(true).open(path).unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(seconds)).unwrap();
        };
        let mut recording = crate::listening::ListenProject::new("Audio", "a.wav", "test");
        recording.lines.resize_with(5000, Default::default);
        for line in &mut recording.lines {
            line.text = "Recorded.".into();
        }
        crate::listening::save(&p.workspace, "audio", &recording).unwrap();
        stamp("audio", 1700000000);
        let mut audio = crate::listening::summary(&recording);
        audio["pid"] = json!("audio");
        audio["kind"] = json!("listening");
        audio["mtime"] = json!(1700000000);
        fs::create_dir(p.workspace.join("unknown")).unwrap();
        fs::write(p.workspace.join("unknown/project.json"), r#"{"kind":"other"}"#).unwrap();
        fs::create_dir(p.workspace.join("numeric")).unwrap();
        fs::write(p.workspace.join("numeric/project.json"), r#"{"kind":42}"#).unwrap();

        for size in [8, 5000] {
            if size == 5000 {
                let file = p.workspace.join("audio/project.json");
                let length = file.metadata().unwrap().len();
                recording.name = "Other".into();
                crate::listening::save(&p.workspace, "audio", &recording).unwrap();
                stamp("audio", 1700000000);
                assert_eq!(file.metadata().unwrap().len(), length);
                audio["name"] = json!(recording.name);
            }
            let mut book = sp::from_lines("Book", &"Hello.\n".repeat(size), "N");
            book.settings.continuation = true;
            let blocks = &mut book.chapters[0].blocks;
            assert_eq!(blocks.len(), size);
            blocks[1].hidden = true;
            blocks[2].text.clear();
            for i in [0, 3, 5, 6] {
                blocks[i].active = Some(1);
                blocks[i].takes.push(sp::Take {
                    n: 1, file: format!("{i}.wav"), key: "stale".into(), ..Default::default()
                });
            }
            let keys = speech_jobs::keys_checked(&p, &book).unwrap();
            for i in [0, 3, 5] {
                let block = &mut book.chapters[0].blocks[i];
                block.takes[0].key = keys[&block.id].clone();
            }
            crate::speech::save(&p.workspace, "book", &book).unwrap();
            let mtime = if size == 8 { 1700000000 } else { 1700000001 };
            stamp("book", mtime);
            let full = crate::speech::load(&p.workspace, "book").unwrap();
            let silent = speech_jobs::output_silence(&p, &full).unwrap();
            let keys = speech_jobs::keys_cached(&p, &full);
            let ready = full.blocks().filter(|b| !silent.contains(&b.id)
                && sp::status_for(&full, b, &keys[&b.id]) == "ready").count();
            assert_eq!(ready, 3);
            let expected = json!({
                "pid":"book","kind":sp::KIND,"mtime":mtime,"created":full.created,
                "name":full.name,"blocks":size - silent.len(),"ready":ready
            });
            PARSES.set(0);
            KEYS.set(0);
            BATCHES.set(0);
            assert_eq!(summary(&p, "book", Scope::Library).unwrap().unwrap(), expected);
            assert_eq!(PARSES.get(), 1);
            assert_eq!(KEYS.get(), 5);
            assert_eq!(BATCHES.get(), 1);
            let mut cards = Vec::new();
            for entry in fs::read_dir(&p.workspace).unwrap() {
                let name = entry.unwrap().file_name();
                match name.to_str() {
                    Some("audio") => cards.push(audio.clone()),
                    Some("book") => cards.push(expected.clone()),
                    _ => {}
                }
            }
            cards.sort_by_key(|card| std::cmp::Reverse(card["mtime"].as_u64().unwrap()));
            let response = crate::speech::storage::measured_list(state.clone(), &[
                &p.workspace.join("book/project.json"), &p.workspace.join("audio/project.json"),
            ]).await;
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({"projects":cards}));
        }
    }
}
