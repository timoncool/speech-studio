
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
        let key = keys_checked(p, &project)?.remove(id).ok_or_else(|| format!("missing synthesis key for block {id}"))?;
        if let Some(scope) = scope {
            // A take in this series makes the block ready, not the series complete.
            if keep_approval(b, scope) || (made.is_empty() && source != "retry" && !needs_synthesis(&project, b, &key, scope)) {
                return Ok(made);
            }
        }
        // the number seeds and caches the synthesis; the take it makes is numbered under the commit lock, where a
        // recording imported meanwhile is numbered too
        let attempt = b.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        let result = synth_block(p, pid, &project, b, attempt);
        if result.as_ref().is_err_and(|e| e == crate::jobs::CANCELLED) {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        let kept = crate::speech::edit(&p.workspace, pid, |fresh| -> Option<Result<(u32, Value), String>> {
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
