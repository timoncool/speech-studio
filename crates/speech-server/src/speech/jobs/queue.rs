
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
    let mut made = Vec::new();
    let ids = [id.to_string()];
    for _ in 0..count {
        crate::jobs::check_cancelled()?;
        let project = crate::speech::load(&p.workspace, pid)?;
        let Some((_, b)) = speech_selection(p, &project, &ids)?.render.pop() else { return Ok(made) };
        let (key, snapshot) = attempt_key(p, &project, b)?;
        if let Some(scope) = scope {
            // A take in this series makes the block ready, not the series complete.
            if keep_approval(b, scope) || (made.is_empty() && source != "retry" && !needs_synthesis(&project, b, &key, scope)) {
                return Ok(made);
            }
        }
        // the number seeds and caches the synthesis; the take it makes is numbered under the commit lock, where a
        // recording imported meanwhile is numbered too
        let attempt = b.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        let result = match &snapshot {
            Err(error) => Err(error.clone()),
            Ok(None) => synth_block(p, pid, &project, b, attempt),
            Ok(Some(selected)) => {
                let generate = || {
                    #[cfg(test)]
                    if let Some(render) = render_snapshot_tests::RENDER.take() {
                        return render(selected, attempt);
                    }
                    synth_local(p, pid, &project, b, attempt, &dictionary(p, &project), None, Some(selected))
                };
                generate()
            }
        };
        if result.as_ref().is_err_and(|e| e == crate::jobs::CANCELLED) {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        let kept = crate::speech::edit(&p.workspace, pid, |fresh| -> Option<Result<(u32, Value), String>> {
            let result = result.and_then(|rendered| {
                if let Ok(Some(selected)) = &snapshot {
                    let Some(current) = fresh.blocks().find(|block| block.id == id) else { return Ok(rendered) };
                    if fresh.voice_of(current) != project.voice_of(b) {
                        return Err(t!("render-model-changed"));
                    }
                    selected.verify(fresh.engine_of(current), render_preset(fresh, current), &rendered.2.engine)?;
                }
                Ok(rendered)
            });
            let block = fresh.block_mut(id)?;
            Some(match result {
                Ok((samples, ignored, mut take)) => {
                    let n = block.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
                    let file = format!("{}-{n}.flac", b.id);
                    let path = takes_dir(p, pid).join(&file);
                    let written = write_flac(&samples, &path).and_then(|()| std::fs::metadata(&path).map(|m| m.len()).map_err(|e| e.to_string()));
                    match written {
                        Ok(bytes) => {
                            take.n = n;
                            take.file = file;
                            take.bytes = bytes;
                            take.key = key.clone();
                            take.source = source.into();
                            block.takes.push(take);
                            if block.pinned.is_none() {
                                block.active = Some(n);
                            }
                            block.error = None;
                            Ok((n, ignored))
                        }
                        Err(e) => {
                            block.error = Some(sp::BlockError { key: key.clone(), text: e.clone() });
                            Err(e)
                        }
                    }
                }
                Err(e) => {
                    if e != crate::jobs::CANCELLED {
                        block.error = Some(sp::BlockError { key: key.clone(), text: e.clone() });
                    }
                    Err(e)
                }
            })
        })?;
        match kept {
            None => return Ok(made),
            Some(Ok((n, ignored))) => {
                made.push(n);
                progress(json!({ "type": "progress", "stage": "speech_block_done", "block": id, "ignored": ignored }));
            }
            Some(Err(e)) => return Err(e),
        }
    }
    Ok(made)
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
