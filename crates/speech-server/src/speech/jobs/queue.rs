
/// Какие блоки озвучивать: `ids` — эти (нет — все), `from` — начиная с этого (Play until end), `force` — и готовые
/// (новый дубль), иначе только `pending`, `stale` и `failed`.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Scope {
    pub ids: Option<Vec<String>>,
    pub from: Option<String>,
    pub force: bool,
    /// Повтор с теми же параметрами: сид дубля, по которому повторяют.
    #[serde(default)]
    pub seed: Option<u64>,
}

impl Scope {
    fn includes(&self, project: &SpeechProject, block: &Block) -> bool {
        self.ids.as_ref().is_none_or(|ids| ids.contains(&block.id)) && self.from.as_ref().is_none_or(|from| {
            project.blocks().skip_while(|b| &b.id != from).any(|b| b.id == block.id)
        })
    }
}

/// Запрос озвучки, вставший в очередь, пока проект озвучивается.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Queued {
    pub n: u64,
    pub scope: Scope,
    pub added: u64,
}

/// Очереди озвучки по проектам. `None` — задача проекта уже заканчивается: новые запросы ставятся новой задачей.
pub static QUEUE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Option<Vec<Queued>>>>> = std::sync::LazyLock::new(Default::default);

pub fn queue_of(pid: &str) -> Vec<Queued> {
    QUEUE.lock().map(|q| q.get(pid).cloned().flatten().unwrap_or_default()).unwrap_or_default()
}

/// Встать в очередь работающей задачи проекта; `None` — задачи нет или она уже заканчивается.
pub fn try_queue(pid: &str, scope: &Scope) -> Option<u64> {
    let mut q = QUEUE.lock().ok()?;
    let list = q.get_mut(pid)?.as_mut()?;
    let n = list.iter().map(|x| x.n).max().unwrap_or(0) + 1;
    list.push(Queued { n, scope: scope.clone(), added: sp::now() });
    Some(n)
}

pub fn unqueue(pid: &str, n: Option<u64>) -> usize {
    let Ok(mut q) = QUEUE.lock() else { return 0 };
    let Some(Some(list)) = q.get_mut(pid) else { return 0 };
    let before = list.len();
    list.retain(|x| n.is_some_and(|n| x.n != n));
    before - list.len()
}

/// Whether project `pid` is being voiced now.
pub fn voicing(pid: &str) -> bool {
    QUEUE.lock().is_ok_and(|q| q.contains_key(pid))
}

thread_local! {
    /// Сид повтора «с теми же параметрами» для текущей задачи.
    static REPEAT_SEED: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Озвучить один блок `count` дублями и записать их в проект; номера новых дублей. Ошибка — в блок.
fn voice_block(p: &SpeechPaths, pid: &str, id: &str, count: u32, source: &str, progress: &dyn Fn(Value)) -> Result<Vec<u32>, String> {
    voice_block_in_scope(p, pid, id, count, source, progress, None)
}

fn voice_block_in_scope(p: &SpeechPaths, pid: &str, id: &str, count: u32, source: &str, progress: &dyn Fn(Value), scope: Option<&Scope>) -> Result<Vec<u32>, String> {
    render_series(p, pid, id, count, source, progress, scope, &mut BTreeMap::new())
}

struct RenderSeries {
    block: Block,
    key: String,
}

fn unchanged_series(block: &Block, before: &Block) -> bool {
    same_selection(block, before) && block.error == before.error
        && block.direction == before.direction && block.engine == before.engine
        && block.voice == before.voice && block.lang == before.lang && block.params == before.params
        && block.takes.len() == before.takes.len()
        && before.takes.iter().all(|take| same_recording(block, take))
}

impl RenderSeries {
    fn current(&self, block: &Block, key: &str) -> bool {
        self.key == key && unchanged_series(block, &self.block)
    }
}

// The host returns localized strings, but neither the UI language nor the diagnostic
// translation history is stable for the lifetime of a render.
fn model_conflict(error: &str) -> bool {
    use fluent_templates::{static_loader, Loader};

    static_loader! {
        static MESSAGES = {
            locales: "../speech-i18n/locales",
            fallback_language: "en",
            customise: |bundle| bundle.set_use_isolating(false),
        };
    }
    static CONFLICTS: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        crate::i18n::LANGUAGES.iter().map(|code| {
            let language = code.parse().expect("interface language");
            MESSAGES.lookup(&language, "render-model-changed")
        }).collect()
    });
    CONFLICTS.iter().any(|message| message == error)
}

fn render_series(
    p: &SpeechPaths, pid: &str, id: &str, count: u32, source: &str, progress: &dyn Fn(Value),
    scope: Option<&Scope>, series: &mut BTreeMap<String, RenderSeries>,
) -> Result<Vec<u32>, String> {
    const DISCARDED: &str = "speech: superseded render";
    let mut made = Vec::new();
    let ids = [id.to_string()];
    let dir = p.workspace.join(pid);
    for _ in 0..count {
        crate::jobs::check_cancelled()?;
        let revision = crate::app::project_revision_at(&dir)?;
        let project = crate::speech::load(&p.workspace, pid)?;
        let Some((_, b)) = speech_selection(p, &project, &ids)?.render.pop() else { return Ok(made) };
        if let Some(scope) = scope {
            if keep_approval(&project, b, scope) || !scope.includes(&project, b) {
                return Ok(made);
            }
        }
        let expected = series.get(id);
        if expected.is_some_and(|series| !unchanged_series(b, &series.block))
            || (source == "retry" && !auto_select(b))
            || (scope.is_none() && sp::active_approved(b))
        {
            return Ok(made);
        }
        let (key, snapshot) = attempt_key(p, &project, b)?;
        if let Some(scope) = scope {
            // A take in this series makes the block ready, not the series complete.
            let requested_key = expected.map_or(&key, |series| &series.key);
            if made.is_empty() && source != "retry" && !needs_synthesis(&project, b, requested_key, scope) {
                return Ok(made);
            }
        }
        // Failed capture can yield a discovery key for another installed quant.
        if let Err(error) = &snapshot {
            if model_conflict(error) {
                return Err(error.clone());
            }
        }
        if expected.is_some_and(|series| series.key != key) {
            return Ok(made);
        }
        // the number seeds and caches the synthesis; the take it makes is numbered under the commit lock, where a
        // recording imported meanwhile is numbered too
        if made.is_empty() {
            last_attempt(b, count)?;
        }
        let attempt = last_attempt(b, 1)?;
        let result = match &snapshot {
            Err(error) => Err(error.clone()),
            Ok(None) if crate::engines::is_cloud(project.engine_of(b)) => {
                cloud_request(p, pid, &project, b, attempt, None, || {
                    crate::jobs::check_cancelled()?;
                    let fresh = crate::speech::load(&p.workspace, pid)?;
                    let Some((_, current)) = speech_selection(p, &fresh, &ids)?.render.pop() else {
                        return Err(DISCARDED.into());
                    };
                    if sp::active_approved(current) || !unchanged_series(current, b) || block_key(p, &fresh, current)? != key
                        || scope.is_some_and(|s| !s.includes(&fresh, current))
                    {
                        return Err(DISCARDED.into());
                    }
                    Ok(())
                })
            }
            Ok(None) => synth_block(p, pid, &project, b, attempt),
            Ok(Some(selected)) => synth_local(p, pid, &project, b, attempt, &dictionary(p, &project), None, Some(selected)),
        };
        if let Err(e) = &result {
            if e == DISCARDED {
                return Ok(made);
            }
            if e == crate::jobs::CANCELLED || model_conflict(e) {
                return Err(e.clone());
            }
        }
        let mut output = None;
        let kept = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
            crate::jobs::check_cancelled()?;
            let current = fresh.blocks().find(|block| block.id == id).ok_or(DISCARDED)?;
            if let (Ok(Some(selected)), Ok(rendered)) = (&snapshot, &result) {
                if fresh.voice_of(current) != project.voice_of(b) {
                    return Err(t!("render-model-changed"));
                }
                selected.verify(fresh.engine_of(current), render_preset(fresh, current), &rendered.2.engine)?;
            }
            // A recording may consume the attempt number while synthesis runs. Only append
            // beside it; neither selection nor the next attempt belongs to us any more.
            let imported = result.is_ok() && current.takes.len() > b.takes.len()
                && current.takes.starts_with(&b.takes)
                && current.takes[b.takes.len()..].iter().all(|take| take.source == "own")
                && current.text == b.text && current.review == b.review
                && sp::approved_number(current) == sp::approved_number(b)
                && current.approved_take_inferred == b.approved_take_inferred;
            if (!imported && (!unchanged_series(current, b) || current.takes != b.takes))
                || (crate::app::project_revision_at(&dir)? != revision && *fresh == project)
                || speech_selection(p, fresh, &ids)?.render.is_empty()
                || block_key(p, fresh, current)? != key
            {
                if let Err(e) = &result {
                    if e.starts_with(crate::jobs::ENGINE_STUCK) {
                        return Err(e.clone());
                    }
                }
                return Err(DISCARDED.into());
            }
            let block = fresh.block_mut(id).ok_or(DISCARDED)?;
            let select = !imported && auto_select(block);
            Ok(match result {
                Ok((samples, ignored, mut take)) => {
                    let n = last_attempt(block, 1)?;
                    let file = format!("{}-{n}.flac", b.id);
                    let path = takes_dir(p, pid).join(&file);
                    if path.try_exists().map_err(|e| e.to_string())? {
                        return Err(format!("{}: take already exists", path.display()));
                    }
                    output = Some(path.clone());
                    let written = write_flac(&samples, &path).and_then(|()| std::fs::metadata(&path).map(|m| m.len()).map_err(|e| e.to_string()));
                    match written {
                        Ok(bytes) => {
                            crate::jobs::check_cancelled()?;
                            take.n = n;
                            take.file = file;
                            take.bytes = bytes;
                            take.key = key.clone();
                            take.source = source.into();
                            block.takes.push(take);
                            if select {
                                block.active = Some(n);
                                block.error = None;
                                if block.review == "approved" && block.approved_take.is_none() {
                                    clear_review(block);
                                }
                            }
                            Ok((n, ignored, (!imported).then(|| block.clone())))
                        }
                        Err(e) => {
                            if !select {
                                return Err(e);
                            }
                            block.error = Some(sp::BlockError { key: key.clone(), text: e.clone() });
                            Err(e)
                        }
                    }
                }
                Err(e) => {
                    if !select {
                        return Err(e);
                    }
                    block.error = Some(sp::BlockError { key: key.clone(), text: e.clone() });
                    Err(e)
                }
            })
        });
        if !matches!(kept, Ok(Ok(_))) {
            if let Some(path) = output {
                if let Err(e) = std::fs::remove_file(&path) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Err(format!("{}: {e}", path.display()));
                    }
                }
            }
        }
        match kept {
            Err(e) if e == DISCARDED => return Ok(made),
            Ok(Ok((n, ignored, next))) => {
                made.push(n);
                progress(json!({ "type": "progress", "stage": "speech_block_done", "block": id, "ignored": ignored }));
                let Some(block) = next else { return Ok(made) };
                series.insert(id.to_string(), RenderSeries { block, key });
            }
            Err(e) | Ok(Err(e)) => return Err(e),
        }
    }
    Ok(made)
}

#[cfg(test)]
mod manual_choice_tests {
    use super::*;
    use std::{cell::Cell, fs, rc::Rc};

    fn fixture(root: &Path) -> (SpeechPaths, String, Scope) {
        let p = SpeechPaths {
            repo_root: root.into(), models_root: root.join("models"),
            voices_dir: root.join("voices"), workspace: root.join("workspace"),
        };
        fs::create_dir_all(p.models_root.join("higgs-q8_0")).unwrap();
        fs::write(p.models_root.join("higgs-q8_0/q8_0.gguf"), b"marker").unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.qc.heuristics.clear();
        let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        let b = &mut project.chapters[0].blocks[0];
        b.id = "line".into();
        b.active = Some(1);
        for n in [1, 2] {
            b.takes.push(Take { n, file: format!("original-{n}.flac"), key: key.clone(), text: b.text.clone(), ..Default::default() });
        }
        let pid = sp::new_id();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        (p, pid, Scope { ids: Some(vec!["line".into()]), force: true, ..Default::default() })
    }

    fn mock_render(calls: &Rc<Cell<u32>>, during: impl FnOnce() + 'static) {
        let calls = calls.clone();
        render_snapshot_tests::RENDER.set(Some(Box::new(move |snapshot, n| {
            calls.set(calls.get() + 1);
            during();
            Ok((vec![0.2; 4800], Value::Null, Take {
                engine: snapshot.tag(), n, text: "Hello.".into(), duration: 0.2, ..Default::default()
            }))
        })));
    }

    #[test]
    fn capture_conflict_precedes_a_fallback_key_but_not_manual_edits() {
        let _language = crate::i18n::test_language("en");
        for prepopulated in [false, true] {
            for edit in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let (p, pid, mut scope) = fixture(root.path());
                let settings = p.models_root.join("active.json");
                fs::create_dir_all(p.models_root.join("higgs-q6_k")).unwrap();
                fs::write(p.models_root.join("higgs-q6_k/q6_k.gguf"), b"marker").unwrap();
                fs::write(&settings, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
                if prepopulated {
                    scope.force = false;
                } else {
                    crate::speech::edit(&p.workspace, &pid, |project| {
                        let b = project.block_mut("line").unwrap();
                        b.review = "approved".into();
                        b.approved_take = b.active;
                    }).unwrap();
                }
                let before = crate::speech::load(&p.workspace, &pid).unwrap();
                let b = &before.chapters[0].blocks[0];
                let key = block_key(&p, &before, b).unwrap();
                assert!(needs_synthesis(&before, b, &key, &scope));
                let mut series = BTreeMap::new();
                let invalidate = || {
                    fs::write(&settings, "{").unwrap();
                    if edit {
                        crate::speech::edit(&p.workspace, &pid, |project| {
                            project.block_mut("line").unwrap().direction = "quiet".into();
                        }).unwrap();
                    }
                };
                if prepopulated {
                    series.insert(b.id.clone(), RenderSeries { block: b.clone(), key: key.clone() });
                    invalidate();
                } else {
                    render_snapshot_tests::RENDER.set(Some(Box::new(|snapshot, n| {
                        assert_eq!(snapshot.tag(), "higgs:q6_k");
                        Ok((vec![0.2; 4800], Value::Null, Take { engine: snapshot.tag(), n, ..Default::default() }))
                    })));
                }
                let done = Cell::new(0);
                let progress = |event: Value| {
                    assert_eq!(event["stage"], "speech_block_done");
                    assert!(!prepopulated && done.replace(1) == 0);
                    invalidate();
                };
                let result = render_series(&p, &pid, "line", 2, "multitake", &progress, Some(&scope), &mut series);
                let after = crate::speech::load(&p.workspace, &pid).unwrap();
                let current = &after.chapters[0].blocks[0];
                let (fallback, capture) = attempt_key(&p, &after, current).unwrap();
                assert_ne!(fallback, key);
                let conflict = capture.err().expect("invalid selection");
                assert_eq!(conflict, t!("render-model-changed"));
                if edit {
                    assert_eq!(result.unwrap(), if prepopulated { vec![] } else { vec![3u32] });
                    assert_eq!(current.direction, "quiet");
                } else {
                    assert_eq!(result.unwrap_err(), conflict);
                }
                assert_eq!(done.get(), usize::from(!prepopulated));
                assert_eq!((current.active, current.approved_take), (b.active, b.approved_take));
                assert!(current.error.is_none() && current.takes.starts_with(&b.takes));
                assert_eq!(current.takes.len(), b.takes.len() + done.get());
                let dir = takes_dir(&p, &pid);
                if prepopulated {
                    assert!(!dir.exists());
                } else {
                    assert_eq!(current.takes[2].key, key);
                    assert_eq!(current.takes[2].engine, "higgs:q6_k");
                    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
                    assert!(fs::read(dir.join("line-3.flac")).unwrap().starts_with(b"fLaC"));
                }
            }
        }
    }

    #[test]
    fn model_conflict_survives_a_changed_key_and_preserves_approval() {
        let _language = crate::i18n::test_language("ru");
        let original = t!("render-model-changed");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            let b = project.block_mut("line").unwrap();
            b.review = "approved".into();
            b.approved_take = b.active;
        }).unwrap();
        let before = crate::speech::load(&p.workspace, &pid).unwrap();
        let key = block_key(&p, &before, &before.chapters[0].blocks[0]).unwrap();
        let settings = p.models_root.join("active.json");
        fs::create_dir_all(p.models_root.join("higgs-q6_k")).unwrap();
        fs::write(p.models_root.join("higgs-q6_k/q6_k.gguf"), b"marker").unwrap();
        render_snapshot_tests::RENDER.set(Some(Box::new(move |snapshot, _| {
            assert_eq!(snapshot.tag(), "higgs:q8_0");
            fs::write(settings, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
            let conflict = t!("render-model-changed");
            // Concurrent renders must not refresh the Russian entry during eviction.
            crate::i18n::set_language("fr").unwrap();
            let diagnostics: std::collections::HashSet<_> = (0..513)
                .map(|n| t!("render-higgs-model-missing", path = format!("model-{n}.gguf")))
                .collect();
            assert_eq!(diagnostics.len(), 513);
            crate::i18n::set_language("en").unwrap();
            assert_ne!(conflict, t!("render-model-changed"));
            assert_eq!(crate::i18n::in_english(&conflict), conflict);
            Err(conflict)
        })));
        let result = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!("not committed"), Some(&scope));
        assert_eq!(result.unwrap_err(), original);
        let after = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_ne!(key, block_key(&p, &after, &after.chapters[0].blocks[0]).unwrap());
        assert!(before == after);
        assert!(!takes_dir(&p, &pid).exists());
    }

    #[test]
    fn manual_choice_during_render_stops_the_series() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let calls = Rc::new(Cell::new(0));
        let workspace = p.workspace.clone();
        let project_id = pid.clone();
        mock_render(&calls, move || {
            crate::speech::edit(&workspace, &project_id, |project| project.block_mut("line").unwrap().active = Some(2)).unwrap();
        });
        let made = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(&scope)).unwrap();
        assert_eq!(calls.get(), 1);
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!(b.active, Some(2));
        assert!(made.is_empty() && b.error.is_none() && !takes_dir(&p, &pid).exists());
    }

    #[test]
    fn qc_scores_only_the_checked_recording_after_manual_selection() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let made = BTreeMap::from([("line".into(), vec![1])]);
        let calls = Cell::new(0);
        let failed = check_takes(&p, &pid, &made, false, &|event| {
            assert_eq!(event["stage"], "speech_qc");
            calls.set(calls.get() + 1);
            crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().active = Some(2)).unwrap();
        }).unwrap();
        assert_eq!(calls.get(), 1);
        assert!(failed.is_empty());
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!((b.active, b.review.as_str()), (Some(2), ""));
        assert!(b.takes[0].qc.is_some() && b.takes[1].qc.is_none());
        let key = block_key(&p, &project, b).unwrap();
        let input = CheckInput::prepare(&b.takes[1], "unused".into(), false, decode_for_check).unwrap();
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.block_mut("line").unwrap().takes[1].file = "replacement.flac".into();
        }).unwrap();
        let checks = [(2, crate::audio::qc::Check::default())];
        assert!(save_checks(&p, &pid, b, &key, &[input], &checks, || Ok(())).unwrap_err().contains("take 2 changed"));
        let stored = crate::speech::load(&p.workspace, &pid).unwrap();
        assert!(stored.chapters[0].blocks[0].takes[1].qc.is_none());
    }

    #[test]
    fn force_respects_the_approved_number_and_does_not_transfer_it() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, direct) = fixture(root.path());
        let bulk = Scope { force: true, ..Default::default() };
        let calls = Rc::new(Cell::new(0));
        crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().review = "approved".into()).unwrap();
        mock_render(&calls, || {});
        let run = |scope| voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(scope)).unwrap();
        assert!(run(&bulk).is_empty());
        assert_eq!(calls.get(), 0);
        assert_eq!(run(&direct), [3]);
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!((b.active, b.approved_take, b.approved_take_inferred), (Some(1), Some(1), true));
        assert_eq!(b.takes[2].key, block_key(&p, &project, b).unwrap());
        crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().active = Some(2)).unwrap();
        mock_render(&calls, || {});
        assert_eq!(run(&bulk), [4]);
        assert_eq!(calls.get(), 2);
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!((b.active, sp::approved_number(b), b.review.as_str()), (Some(4), Some(1), "approved"));
        assert!(!sp::active_approved(b));
    }

    #[test]
    fn own_selection_continues_but_new_protection_stops_attempts_and_retry() {
        for change in ["none", "approved", "pin", "unpin", "fix", "active", "key"] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, direct) = fixture(root.path());
            if change == "unpin" {
                crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().pinned = Some(1)).unwrap();
            }
            let calls = Rc::new(Cell::new(0));
            let mut series = BTreeMap::new();
            mock_render(&calls, || {});
            let progress = |_: Value| {
                mock_render(&calls, || {});
                if calls.get() != 1 || change == "none" {
                    return;
                }
                crate::speech::edit(&p.workspace, &pid, |project| {
                    let b = project.block_mut("line").unwrap();
                    match change {
                        "approved" => {
                            b.review = "approved".into();
                            b.approved_take = b.active;
                        }
                        "pin" => b.pinned = b.active,
                        "unpin" => b.pinned = None,
                        "fix" => b.review = "fix".into(),
                        "active" => b.active = Some(2),
                        "key" => b.direction = "quiet".into(),
                        _ => unreachable!(),
                    }
                }).unwrap();
            };
            let made = render_series(&p, &pid, "line", 2, "multitake", &progress, Some(&direct), &mut series).unwrap();
            let retry = render_series(&p, &pid, "line", 1, "retry", &progress, Some(&direct), &mut series).unwrap();
            let project = crate::speech::load(&p.workspace, &pid).unwrap();
            let b = &project.chapters[0].blocks[0];
            if change == "none" {
                assert_eq!((made, retry, calls.get(), b.active), (vec![3, 4], vec![5], 3, Some(5)));
                assert_eq!(b.takes[4].key, block_key(&p, &project, b).unwrap());
            } else {
                assert_eq!((made, retry, calls.get()), (vec![3], vec![], 1), "{change}");
                let selected = match change { "unpin" => 1, "active" => 2, _ => 3 };
                assert_eq!(b.active, Some(selected));
                assert_eq!(b.review, if matches!(change, "approved" | "fix") { change } else { "" });
                assert_eq!(b.pinned, (change == "pin").then_some(3));
                assert_eq!(sp::approved_number(b), (change == "approved").then_some(3));
            }
            assert!(render_snapshot_tests::RENDER.take().is_some());
        }
    }

    #[test]
    fn qc_rank_advances_the_series_only_while_it_owns_the_selection() {
        for change in ["none", "pin", "unpin", "approved", "fix"] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            if change == "unpin" {
                crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().pinned = Some(1)).unwrap();
            }
            let project = crate::speech::load(&p.workspace, &pid).unwrap();
            let b = &project.chapters[0].blocks[0];
            let key = block_key(&p, &project, b).unwrap();
            let mut expected = RenderSeries { block: b.clone(), key: key.clone() };
            let inputs: Vec<_> = b.takes.iter().map(|take| {
                CheckInput::prepare(take, "unused".into(), false, decode_for_check).unwrap()
            }).collect();
            let checks = [1, 2].map(|n| (n, crate::audio::qc::Check {
                passed: false, wer: if n == 1 { 0.7 } else { 0.2 }, ..Default::default()
            }));
            if change != "none" {
                crate::speech::edit(&p.workspace, &pid, |project| {
                    let b = project.block_mut("line").unwrap();
                    match change {
                        "pin" => b.pinned = b.active,
                        "unpin" => b.pinned = None,
                        _ => b.review = change.into(),
                    }
                }).unwrap();
            }
            let retry = publish_checks(&p, &pid, b, &key, &inputs, &checks, || Ok(()), Some(&mut expected), true).unwrap();
            let stored = crate::speech::load(&p.workspace, &pid).unwrap();
            let block = &stored.chapters[0].blocks[0];
            assert_eq!(retry, change == "none");
            assert_eq!(block.active, Some(if retry { 2 } else { 1 }));
            assert_eq!(expected.current(block, &key), retry);
            assert!(block.takes.iter().all(|take| take.qc.is_some()));
        }
    }

    #[test]
    fn concurrent_import_owns_its_number_and_selection() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let calls = Rc::new(Cell::new(0));
        let workspace = p.workspace.clone();
        let project_id = pid.clone();
        let dir = takes_dir(&p, &pid);
        fs::create_dir_all(&dir).unwrap();
        let original = dir.join("line-3.flac");
        mock_render(&calls, move || {
            crate::speech::edit(&workspace, &project_id, |project| {
                let b = project.block_mut("line").unwrap();
                fs::write(original, b"recording").unwrap();
                b.takes.push(Take { n: 3, file: "line-3.flac".into(), source: "own".into(), ..b.takes[0].clone() });
                b.active = Some(3);
            }).unwrap();
        });
        let made = voice_block_in_scope(&p, &pid, "line", 2, "multitake", &|_| {}, Some(&scope)).unwrap();
        assert_eq!((made, calls.get()), (vec![4], 1));
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!((b.active, b.takes[3].n, b.takes[3].file.as_str()), (Some(3), 4, "line-4.flac"));
        assert_eq!(b.takes[3].key, block_key(&p, &project, b).unwrap());
        assert_eq!(fs::read(dir.join("line-3.flac")).unwrap(), b"recording");
        assert!(fs::read(dir.join("line-4.flac")).unwrap().starts_with(b"fLaC"));
    }

    #[test]
    fn deleted_edited_reverted_cancelled_or_superseded_attempt_publishes_nothing() {
        for change in ["delete", "edit", "revert", "cancel", "error"] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, scope) = fixture(root.path());
            let workspace = p.workspace.clone();
            let project_id = pid.clone();
            let calls = Rc::new(Cell::new(0));
            let counter = calls.clone();
            render_snapshot_tests::RENDER.set(Some(Box::new(move |snapshot, n| {
                counter.set(counter.get() + 1);
                if change == "cancel" {
                    return Err(crate::jobs::CANCELLED.into());
                }
                crate::speech::edit(&workspace, &project_id, |project| {
                    match change {
                        "delete" => project.chapters[0].blocks.clear(),
                        "error" => project.block_mut("line").unwrap().active = Some(2),
                        _ => project.block_mut("line").unwrap().text = "Different.".into(),
                    }
                }).unwrap();
                if change == "revert" {
                    crate::speech::edit(&workspace, &project_id, |project| project.block_mut("line").unwrap().text = "Hello.".into()).unwrap();
                }
                if change == "error" {
                    return Err("old error".into());
                }
                Ok((vec![0.1; 4800], Value::Null, Take { n, engine: snapshot.tag(), ..Default::default() }))
            })));
            let result = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!("not committed"), Some(&scope));
            if change == "cancel" {
                assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
            } else {
                assert!(result.unwrap().is_empty());
            }
            assert_eq!(calls.get(), 1);
            assert!(!takes_dir(&p, &pid).exists());
            let project = crate::speech::load(&p.workspace, &pid).unwrap();
            assert_eq!(project.blocks().count(), usize::from(change != "delete"));
            for b in project.blocks() {
                assert_eq!(b.active, Some(if change == "error" { 2 } else { 1 }));
                assert!(b.error.is_none() && b.takes.len() == 2);
            }
        }
    }

    #[test]
    fn google_rechecks_approval_even_for_addressed_force_before_dispatch() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.settings.engine = "google".into();
            project.settings.cloud_voice = "test".into();
        }).unwrap();
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let before = &project.chapters[0].blocks[0];
        let key = block_key(&p, &project, before).unwrap();
        let keys = BTreeMap::from([(before.id.clone(), key)]);
        let calls = Cell::new(0);
        let run = |b: &Block, scope: &Scope| {
            let wants = [3, 4].map(|n| (b, crate::app::google::Want { n, text: b.text.clone(), style: String::new() }));
            dispatch_prefetch(&p, &pid, scope, &keys, wants.into(), |requests| {
                calls.set(calls.get() + 1);
                assert_eq!(requests.iter().map(|w| w.n).collect::<Vec<_>>(), [3, 4]);
                Ok(())
            }).unwrap();
        };
        run(before, &scope);
        assert_eq!(calls.replace(0), 1);
        crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().review = "approved".into()).unwrap();
        run(before, &scope);
        let approved = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &approved.chapters[0].blocks[0];
        run(b, &Scope { force: true, ..Default::default() });
        assert_eq!(calls.get(), 0);
        run(b, &scope);
        assert_eq!(calls.get(), 0);
        assert!(voice_block_in_scope(&p, &pid, "line", 2, "synth", &|_| panic!(), Some(&scope)).unwrap().is_empty());
        assert!(synth_block_cloud(&p, &pid, &approved, b, 3, None).is_err());
    }
}

#[cfg(test)]
mod render_snapshot_tests {
    use super::*;
    use std::{cell::Cell, fs};

    type Render = Box<dyn FnOnce(&tts_host::RenderSnapshot, u32) -> Result<(Vec<f32>, Value, Take), String>>;
    thread_local! {
        pub(super) static RENDER: Cell<Option<Render>> = const { Cell::new(None) };
    }

    #[test]
    fn commit_rechecks_quant_and_weights_before_writing_a_take() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), models_root: root.path().join("models"),
            voices_dir: root.path().join("voices"), workspace: root.path().join("workspace"),
        };
        let weights = |quant: &str| p.models_root.join(format!("higgs-{quant}/{quant}.gguf"));
        for quant in ["q8_0", "q6_k"] {
            let path = weights(quant);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"marker").unwrap();
        }
        let settings = p.models_root.join("active.json");
        fs::write(&settings, r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.engine = "higgs".into();
        let block = &project.chapters[0].blocks[0];
        let id = block.id.clone();
        let old_key = block_key(&p, &project, block).unwrap();
        let dir = takes_dir(&p, &pid);
        let original = dir.join("original.flac");
        write_flac(&[0.1; 4800], &original).unwrap();
        let bytes = fs::read(&original).unwrap();
        assert!(bytes.starts_with(b"fLaC"));
        let block = project.block_mut(&id).unwrap();
        block.takes.push(Take {
            n: 7, file: "original.flac".into(), key: old_key.clone(), engine: "higgs:q8_0".into(),
            text: block.text.clone(), bytes: bytes.len() as u64, ..Default::default()
        });
        block.active = Some(7);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let reopen = || crate::speech::load(&p.workspace, &pid).unwrap();
        let previous = serde_json::to_value(&reopen().chapters[0].blocks[0].takes[0]).unwrap();
        let scope = Scope { ids: Some(vec![id.clone()]), force: true, ..Default::default() };
        let done = Cell::new(0);
        let progress = |event: Value| {
            assert_eq!(event["stage"], "speech_block_done");
            done.set(done.get() + 1);
        };
        for step in 0..3 {
            let settings = settings.clone();
            let selected = weights("q6_k");
            if step == 2 {
                fs::write(&selected, b"restored").unwrap();
            }
            RENDER.set(Some(Box::new(move |snapshot, n| {
                assert_eq!(n, 8);
                let engine = snapshot.tag();
                assert_eq!(engine, if step == 0 { "higgs:q8_0" } else { "higgs:q6_k" });
                match step {
                    0 => fs::write(settings, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap(),
                    1 => fs::remove_file(selected).unwrap(),
                    _ => {}
                }
                Ok((vec![0.2; 4800], Value::Null, Take { engine, n, text: "Hello.".into(), ..Default::default() }))
            })));
            let result = if step == 0 {
                voice_block(&p, &pid, &id, 1, "synth", &progress)
            } else {
                voice_block_in_scope(&p, &pid, &id, 1, "synth", &progress, Some(&scope))
            };
            assert!(RENDER.take().is_none());
            let book = reopen();
            let block = &book.chapters[0].blocks[0];
            assert_eq!(serde_json::to_value(&block.takes[0]).unwrap(), previous);
            assert_eq!(fs::read(&original).unwrap(), bytes);
            let files: Vec<_> = fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().path()).collect();
            if step < 2 {
                assert!(result.is_err());
                assert_eq!(done.get(), 0);
                assert_eq!(block.active, Some(7));
                assert_eq!(block.takes.len(), 1);
                assert_eq!(files, [original.clone()]);
            } else {
                assert_eq!(result.unwrap(), [8]);
                assert_eq!(done.get(), 1);
                assert_eq!(block.active, Some(8));
                assert_eq!(block.takes.len(), 2);
                let take = &block.takes[1];
                assert_eq!(take.engine, "higgs:q6_k");
                assert_ne!(take.key, old_key);
                assert_eq!(take.key, block_key(&p, &book, block).unwrap());
                assert_eq!(files.len(), 2);
                assert_eq!(take.file, format!("{id}-8.flac"));
                let rendered = fs::read(dir.join(&take.file)).unwrap();
                assert!(rendered.starts_with(b"fLaC"));
                assert_eq!(take.bytes, rendered.len() as u64);
                assert!(block.error.is_none());
            }
        }
    }
}
