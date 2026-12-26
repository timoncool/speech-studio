// ── Статус одного компонента ────────────────────────────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentStatus {
    pub id: String,
    pub name: String,
    pub purpose: String,
    pub requirement: Requirement,
    pub delivery: Delivery,
    /// Размер закачки компонента, байт (сумма files).
    pub size: u64,
    /// External — драйвер и видеокарта годятся под CUDA 13; Download — все files закреплённой версии на месте
    /// (прямые файлы точного размера, архивы с записью об установке) и маркеры целы.
    pub installed: bool,
    /// Сколько байт закачки уже на диске: целые файлы, принятые архивы и докачанные куски .part.
    pub bytes_on_disk: u64,
    /// Сколько места на томе моделей нужно, чтобы докачать компонент (остаток + распаковка архивов).
    pub space_needed: u64,
    /// Чего не хватает (пути относительно repo_root).
    pub missing: Vec<String>,
    /// External — видеокарта, драйвер, CUDA и compute capability; ffmpeg — "PATH", если взят оттуда;
    /// vcruntime — "system", если часть DLL даёт системный каталог.
    pub detail: Option<String>,
    /// URL внешней страницы (драйвер).
    pub external_url: Option<String>,
    /// Оценка VRAM при загрузке модели, байт (0 для движков/рантаймов без весов).
    pub vram: u64,
    /// Влезает ли модель в видеопамять карты; None — модель без весов, карты нет или стадии идут на CPU.
    pub fits_vram: Option<bool>,
    /// Программа (id из CONTRACT.md), у которой файл компонента взят в этом запуске вместо закачки.
    pub taken_from: Option<String>,
}

/// A program's name by its id (CONTRACT.md, "Program ids").
pub fn program_name(id: &str) -> &str {
    match id {
        "yue2" => "YuE2 Studio",
        "minimax" => "MiniMax Music3 Studio",
        "ace" => "ACE-Step Studio",
        "dub" => "Dub Studio",
        "speech" => "Speech Studio",
        "dungeon" => "Dungeon Ultimate",
        "bulka" => "Bulka",
        "videosos" => "VideoSOS",
        other => other,
    }
}

fn taken() -> &'static Mutex<std::collections::BTreeMap<String, String>> {
    static TAKEN: std::sync::OnceLock<Mutex<std::collections::BTreeMap<String, String>>> = std::sync::OnceLock::new();
    TAKEN.get_or_init(Default::default)
}

/// A file another program of timoncool's has (same name and size, the folder name too), taken instead of downloaded
/// and accepted only when its SHA-256 is the pinned one; the program's id, or None when nobody has it.
fn take_from_neighbor(dest: &Path, f: &FileSpec, cancel: &dyn Fn() -> bool) -> Option<String> {
    take_neighbor_file(dest, f.size, f.sha256, cancel)
}

/// `dest` from another program of timoncool's that has a file of its name in a folder of its folder's name, of `size`
/// bytes and SHA-256 `sha256`: linked, or copied from another disk; the program's id, or None when nobody has it.
pub fn take_neighbor_file(dest: &Path, size: u64, sha256: &str, cancel: &dyn Fn() -> bool) -> Option<String> {
    let (source, app) = studio_hub_client::neighbors::find_file(dest.file_name()?, size, dest.parent().and_then(Path::file_name))?;
    let accept = |p: &Path| matches!(sha256_file(p, cancel), Ok(Some(h)) if h == sha256);
    match studio_hub_client::neighbors::take_file(&source, dest, true, accept) {
        Ok(()) => {
            tracing::info!("[OK] {} taken from {app} instead of downloading", dest.display());
            Some(app)
        }
        Err(e) => {
            tracing::warn!("{} from {app} ({}): {e}", dest.display(), source.display());
            None
        }
    }
}

/// Оценка VRAM загруженной модели по id (движки/рантаймы = 0). Грубо, для показа в UI.
fn vram_estimate(id: &str) -> u64 {
    let gb = |g: f64| (g * 1024.0 * 1024.0 * 1024.0) as u64;
    match id {
        "higgs" => gb(5.6),
        "higgs-q6_k" => gb(5.1),
        "higgs-q4_k_m" => gb(4.2),
        // меньшее, на чём она идёт: эксперты в оперативной памяти (целиком модель занимает 22,6)
        "drama3" => gb(5.0),
        "gemma" => gb(8.5),
        "gemma-q5_0" => gb(9.9),
        "gemma-q6_k" => gb(11.2),
        "gemma-q8_0" => gb(14.0),
        "parakeet" => gb(1.1),
        "parakeet-ultra" => gb(1.1),
        "asr-gguf-nemotron" => gb(1.5),
        "asr-gguf-gigaam-v4" => gb(0.6),
        "asr-gguf-gigaam-multilingual" => gb(1.0),
        "supertonic3" => gb(0.6),
        "audio8" => gb(2.0),
        "qwen3-tts" => gb(2.8),
        "qwen3-tts-q8_0" => gb(3.7),
        "qwen3-tts-ru-stress" => gb(0.1),
        "sortformer" => gb(0.5),
        "roformer" => gb(0.5),
        "roformer-q5" => gb(0.45),
        "roformer-q4" => gb(0.4),
        _ => 0,
    }
}

/// Файл на месте и (если размер задан) ровно этого размера. Ревизии закреплены, поэтому допуска нет:
/// другой размер — другой или оборванный файл.
fn file_ok(path: &Path, size: u64) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file() && (size == 0 || m.len() == size))
        .unwrap_or(false)
}

fn marker_ok(repo_root: &Path, m: &Marker) -> bool {
    file_ok(&repo_root.join(m.rel), m.expect)
}

/// Компоненты, чьи DLL годятся и из системного каталога: VC++ Redistributable кладёт их в System32, а
/// загрузчик ищет зависимости движков там раньше PATH (где models/higgs-engine).
const FOUND_IN_SYSTEM_DIR: &[&str] = &["vcruntime"];

/// Маркер-DLL лежит в системном каталоге.
fn in_system_dir(system: &Path, m: &Marker) -> bool {
    Path::new(m.rel).file_name().is_some_and(|name| file_ok(&system.join(name), m.expect))
}

#[cfg(windows)]
fn system_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buf = [0u16; 1024];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        tracing::warn!("GetSystemDirectoryW did not answer ({}); DLLs of the system folder are not counted", std::io::Error::last_os_error());
        return None;
    }
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])))
}

#[cfg(not(windows))]
fn system_dir() -> Option<PathBuf> {
    None
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// Каталог архивов на время закачки — на томе моделей: не забивает системный диск и переживает чистку %TEMP%.
fn download_dir(repo_root: &Path) -> PathBuf {
    repo_root.join("models").join(".download")
}

/// Куда качается файл до проверки: прямой — рядом с финальным (публикация = rename на том же томе), архив —
/// в каталог закачек.
pub fn part_path(repo_root: &Path, f: &FileSpec) -> PathBuf {
    match f.extract {
        Extract::None => with_suffix(&repo_root.join(f.dest_rel), ".part"),
        _ => download_dir(repo_root).join(format!("{}.part", f.dest_rel.replace('/', "_"))),
    }
}

/// Манифест завершённых чанков рядом с .part: офсеты готовых чанков (u64 LE) для докачки.
fn done_manifest_path(part: &Path) -> PathBuf {
    with_suffix(part, ".done")
}

/// Офсеты готовых чанков из манифеста (нет манифеста — ничего не готово).
fn completed_offsets(part: &Path, total: u64) -> std::collections::HashSet<u64> {
    std::fs::read(done_manifest_path(part))
        .map(|b| {
            b.as_chunks::<8>() // рваный хвост (<8 байт при килле) отбрасывается
                .0
                .iter()
                .map(|c| u64::from_le_bytes(*c))
                .filter(|off| *off < total && off % CHUNK == 0)
                .collect()
        })
        .unwrap_or_default()
}

/// Сколько байт файла уже докачано в .part (по манифесту готовых чанков).
fn resumed_bytes(part: &Path, total: u64) -> u64 {
    if total == 0 || file_len(part) != total {
        return 0;
    }
    completed_offsets(part, total).iter().map(|off| CHUNK.min(total - off)).sum()
}

// ── Запись об установке архива ───────────────────────────────────────────────

#[derive(Serialize, serde::Deserialize)]
struct ArchiveRecord {
    sha256: String,
    url: String,
    files: Vec<RecordedFile>,
}

#[derive(Serialize, serde::Deserialize)]
struct RecordedFile {
    /// Относительно repo_root, через '/'.
    path: String,
    size: u64,
}

fn record_path(repo_root: &Path, f: &FileSpec) -> PathBuf {
    with_suffix(&repo_root.join(f.dest_rel), ".json")
}

fn read_record(repo_root: &Path, f: &FileSpec) -> Option<ArchiveRecord> {
    let p = record_path(repo_root, f);
    let text = std::fs::read_to_string(&p).ok()?;
    match serde_json::from_str(&text) {
        Ok(r) => Some(r),
        Err(e) => {
            tracing::warn!("the install record {} is unreadable ({e}); the archive counts as not installed", p.display());
            None
        }
    }
}

fn write_record(repo_root: &Path, f: &FileSpec, written: &[PathBuf]) -> Result<(), DlError> {
    write_record_of(repo_root, f, f.sha256, written)
}

/// The record with the sha256 the file on disk has, which is the pinned one unless the file is another build.
fn write_record_of(repo_root: &Path, f: &FileSpec, sha256: &str, written: &[PathBuf]) -> Result<(), DlError> {
    let files = written
        .iter()
        .map(|p| RecordedFile {
            path: p.strip_prefix(repo_root).unwrap_or(p).to_string_lossy().replace('\\', "/"),
            size: file_len(p),
        })
        .collect();
    let rec = ArchiveRecord { sha256: sha256.to_string(), url: f.url.to_string(), files,
    };
    let path = record_path(repo_root, f);
    let tmp = with_suffix(&path, ".tmp");
    let body = serde_json::to_vec_pretty(&rec).map_err(|e| DlError::new("io", t!("setup-install-record", error = e.to_string())))?;
    std::fs::write(&tmp, body).map_err(|e| DlError::new("io", t!("common-write", what = tmp.display().to_string(), error = e.to_string())))?;
    std::fs::rename(&tmp, &path).map_err(|e| DlError::new("io", t!("common-write", what = path.display().to_string(), error = e.to_string())))
}

/// ffmpeg и ffprobe доступны в системном PATH? Студия зовёт оба по имени, а ffmpeg без ffprobe рядом
/// валит анализ на первом же замере длительности.
pub fn ffmpeg_on_path() -> bool {
    let names: &[&str] = if cfg!(windows) { &["ffmpeg.exe", "ffprobe.exe"] } else { &["ffmpeg", "ffprobe"] };
    let Some(paths) = std::env::var_os("PATH") else { return false };
    let dirs: Vec<PathBuf> = std::env::split_paths(&paths).collect();
    names.iter().all(|name| dirs.iter().any(|dir| dir.join(name).is_file()))
}

/// Место под докачку одного файла: чего ещё не занял его .part (под докачку по Range он сразу занимает полный
/// размер) плюс, для архива, двойной его размер под распаковку.
fn file_space_needed(repo_root: &Path, f: &FileSpec) -> u64 {
    if file_installed(repo_root, f) {
        return 0;
    }
    let rest = f.size - file_len(&part_path(repo_root, f)).min(f.size);
    if f.extract == Extract::None { rest } else { rest + 2 * f.size }
}

// ── Импорт готовых моделей из выбранной папки ────────────────────────────────

/// Рекурсивно собрать карту basename(lower) -> [(path, size)] под dir (лимит глубины/файлов, чтоб не уйти в
/// бесконечность на большом диске). Скрытые каталоги (.git, .download, .cache) пропускаем.
fn index_dir(dir: &Path, map: &mut std::collections::HashMap<String, Vec<(PathBuf, u64)>>, depth: usize, budget: &mut usize,
) {
    if depth > 8 || *budget == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return;
    };
    for e in rd.flatten() {
        if *budget == 0 {
            return;
        }
        let p = e.path();
        let Some(name) = p.file_name().and_then(|s| s.to_str()).map(str::to_string) else { continue;
        };
        if p.is_dir() {
            if !name.starts_with('.') {
                index_dir(&p, map, depth + 1, budget);
            }
        } else {
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            map.entry(name.to_lowercase()).or_default().push((p, size));
            *budget -= 1;
        }
    }
}

/// Итог импорта: компоненты, ставшие установленными, число положенных файлов и ошибки по файлам.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub imported: Vec<String>,
    pub files: usize,
    pub errors: Vec<String>,
}

/// Положить src на место dest: жёсткая ссылка (тот же том — мгновенно и без второй копии гигабайт), иначе
/// копия через .part + rename (частичной копии под финальным именем не бывает). The file already at dest is replaced
/// only by a finished link or copy: a link that fails (another drive) leaves it as it was.

fn adopt_file(src: &Path, dest: &Path, copy: bool) -> std::io::Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = with_suffix(dest, ".import");
    if tmp.exists() {
        std::fs::remove_file(&tmp)?;
    }
    if let Err(e) = std::fs::hard_link(src, &tmp) {
        if !copy {
            return Err(e);
        }
        std::fs::copy(src, &tmp)?;
    }
    std::fs::rename(&tmp, dest).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Импорт готовых весов из папки без закачки: для каждого недостающего ПРЯМОГО файла компонента ищем в src_dir
/// файл того же имени и ТОЧНО того же размера. Архивные компоненты (движки, CUDA) не импортируются: по россыпи
/// файлов не проверить, что это закреплённая версия, — их докачивает «Первый запуск».
pub fn import_from_dir(repo_root: &Path, src_dir: &Path, only: Option<&str>, copy: bool, same_folder: bool) -> ImportReport {
    let mut map = std::collections::HashMap::new();
    let mut budget = 200_000usize;
    index_dir(src_dir, &mut map, 0, &mut budget);
    let mut report = ImportReport::default();
    for c in manifest() {
        if c.delivery != Delivery::Download || only.is_some_and(|id| c.id != id) {
            continue;
        }
        let mut any = false;
        for f in c.files.iter().filter(|f| f.extract == Extract::None) {
            let dest = repo_root.join(f.dest_rel);
            if file_ok(&dest, f.size) {
                continue;
            }
            // у соседней программы — ещё и та же папка модели: config.json и словари совпадают по имени и размеру у
            // разных моделей, а контрольной суммы, которая отличила бы их, здесь нет
            let folder = dest.parent().and_then(Path::file_name);
            let in_place = |p: &Path| !same_folder || p.parent().and_then(Path::file_name) == folder;
            let src = match c.markers.iter().find(|m| m.rel == f.dest_rel) {
                Some(m) => pick_import_source(&c, m, &map).filter(|p| file_len(p) == f.size && in_place(p)),
                None => Path::new(f.dest_rel)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_lowercase())
                    .and_then(|base| map.get(&base))
                    .and_then(|cands| cands.iter().find(|(p, sz)| *sz == f.size && in_place(p)))
                    .map(|(p, _)| p),
            };
            let Some(src) = src else { continue };
            match adopt_file(src, &dest, copy) {
                Ok(()) => {
                    let part = part_path(repo_root, f);
                    let _ = std::fs::remove_file(done_manifest_path(&part));
                    let _ = std::fs::remove_file(&part);
                    report.files += 1;
                    any = true;
                }
                Err(e) => {
                    report.errors.push(format!("{} -> {}: {e}", src.display(), dest.display()))
                }
            }
        }
        if any && component_status(repo_root, &c).installed {
            report.imported.push(c.id.to_string());
        }
    }
    report
}

/// Недостающие веса из папок соседних программ (YuE2, MiniMax, Dub...) тем же импортом, что и из папки
/// пользователя: имя файла, точный размер и та же папка модели. При старте — только жёсткие ссылки (место не
/// тратится); перед закачкой и копией, если программа на другом диске, — это всё равно быстрее сети. Отдаёт
/// (компонент, программа).
pub fn import_from_neighbors(repo_root: &Path, neighbors: &[(String, PathBuf)], copy: bool) -> Vec<(String, String)> {
    let mut took = Vec::new();
    for (app, dir) in neighbors {
        for id in import_from_dir(repo_root, dir, None, copy, true).imported {
            lock(taken()).insert(id.clone(), app.clone());
            took.push((id, app.clone()));
        }
    }
    took
}

// ── Место на диске ───────────────────────────────────────────────────────────

/// Свободное место на томе пути (для пользователя, с учётом квот), байт. Путь может ещё не существовать —
/// берём ближайший существующий каталог. None — ОС не ответила: место тогда не проверяем.
#[cfg(windows)]
pub fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let dir = path.ancestors().find(|p| p.is_dir())?;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut avail = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut(),
        ) };
    (ok != 0).then_some(avail)
}

#[cfg(windows)]
extern "system" {
    fn GetDiskFreeSpaceExW(dir: *const u16, free_to_caller: *mut u64, total: *mut u64, total_free: *mut u64,
    ) -> i32;
    fn GetSystemDirectoryW(buf: *mut u16, size: u32) -> u32;
}

#[cfg(not(windows))]
pub fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let dir = path.ancestors().find(|p| p.is_dir())?;
    let c_path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } == 0;
    ok.then(|| stat.f_bavail as u64 * stat.f_frsize as u64)
}

/// Отказ, если на томе моделей меньше места, чем нужно под докачку `need` байт.
fn ensure_space(repo_root: &Path, need: u64) -> Result<(), DlError> {
    let models = repo_root.join("models");
    match free_bytes(&models) {
        Some(free) if free < need => Err(DlError::new(
            "disk_space",
            t!("setup-disk-space", need = format!("{:.1}", need as f64 / 1e9), free = format!("{:.1}", free as f64 / 1e9), path = models.display().to_string()),
        )),
        _ => Ok(()),
    }
}

/// Проверка места под докачку выбранных компонентов до старта (без хэширования — по размерам и записям).
pub fn check_space(repo_root: &Path, ids: &[String]) -> Result<(), DlError> {
    let need: u64 = manifest()
        .iter()
        .filter(|c| c.delivery == Delivery::Download && ids.iter().any(|x| x == c.id))
        .flat_map(|c| c.files.iter())
        .map(|f| file_space_needed(repo_root, f))
        .sum();
    ensure_space(repo_root, need)
}

/// Размер `sz` годится для маркера: неизвестный expect — любой, иначе в пределах ±3% от expect.
fn import_size_fits(m: &Marker, sz: u64) -> bool {
    m.expect == 0 || sz.abs_diff(m.expect).saturating_mul(100) <= m.expect.saturating_mul(3)
}

/// Исходный файл для маркера `m` компонента `c` из индекса `map` (basename в нижнем регистре -> файлы).
/// Кандидат — файл с тем же именем и подходящим размером (точный в приоритете). Каталог-источник
/// отбрасывается, если в нём лежит одноимённый файл ДРУГОГО маркера той же папки назначения с неподходящим
/// размером: это файлы другой модели. Так Parakeet и Parakeet Ultra (одинаковые имена, у
/// encoder-model.onnx.data ещё и одинаковый размер) не смешиваются в одной папке.
fn pick_import_source<'a>(
    c: &Component,
    m: &Marker,
    map: &'a std::collections::HashMap<String, Vec<(PathBuf, u64)>>,
) -> Option<&'a PathBuf> {
    let base_of = |rel: &str| {
        Path::new(rel).file_name().and_then(|s| s.to_str()).map(|s| s.to_lowercase())
    };
    let cands = map.get(&base_of(m.rel)?)?;
    let others: Vec<Marker> = manifest().into_iter().filter(|o| o.id != c.id).flat_map(|o| o.markers.iter().copied()).collect();
    let fits = |marker: &Marker, sz: u64| {
        import_size_fits(marker, sz)
            && !others.iter().any(|o| o.expect == sz && o.expect != marker.expect && base_of(o.rel) == base_of(marker.rel))
    };
    let dest_dir = Path::new(m.rel).parent();
    let siblings: Vec<&Marker> = c
        .markers
        .iter()
        .filter(|s| s.rel != m.rel && Path::new(s.rel).parent() == dest_dir)
        .collect();
    let dir_conflicts = |dir: Option<&Path>| {
        siblings.iter().any(|s| {
            base_of(s.rel)
                .and_then(|b| map.get(&b))
                .is_some_and(|files| {
                    files.iter().any(|(p, sz)| p.parent() == dir && !fits(s, *sz))
                })
        })
    };
    let ok: Vec<&(PathBuf, u64)> = cands
        .iter()
        .filter(|(p, sz)| fits(m, *sz) && !dir_conflicts(p.parent()))
        .collect();
    ok.iter()
        .find(|(_, sz)| m.expect != 0 && *sz == m.expect)
        .or_else(|| ok.first())
        .map(|(p, _)| p)
}

// ── Удаление компонентов ─────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalReport {
    pub removed: Vec<String>,
    pub freed_bytes: u64,
    /// Файлы, которые не удалось снять (например, заняты работающим движком).
    pub errors: Vec<String>,
}

/// Удалить скачанные компоненты и освободить место: прямые файлы, всё, что положили их архивы (по записи об
/// установке — в общих каталогах вроде models/higgs-engine снимается ровно своё), недокачанные .part/.done и
/// маркеры старой установки без записи. `after_remove` выполняется под тем же claim для каждого компонента,
/// даже если его файлов уже нет. Идущую закачку этих компонентов не трогаем (отказ «busy»).
pub fn remove_files(repo_root: &Path, ids: &[String], after_remove: impl Fn(&str) -> Vec<String>) -> Result<RemovalReport, DlError> {
    let all = manifest();
    let mut targets: Vec<&Component> = Vec::new();
    for id in ids {
        let c = all
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| DlError::new("unknown_component", t!("setup-unknown-component", id = id.to_string())))?;
        if c.delivery != Delivery::Download {
            return Err(DlError::new("not_removable", t!("setup-not-removable", id = id.to_string()),
            ));
        }
        targets.push(c);
    }
    let claim_ids: Vec<String> = targets.iter().map(|c| c.id.to_string()).collect();
    let Some(_claim) = try_claim(&claim_ids) else {
        return Err(DlError::new("busy", t!("setup-component-busy"),
        ));
    };
    let mut report = RemovalReport::default();
    for c in targets {
        let before = report.freed_bytes;
        let mut touched: Vec<PathBuf> = Vec::new();
        let mut drop_file = |p: &Path, report: &mut RemovalReport| {
            let Ok(meta) = std::fs::metadata(p) else { return;
            };
            if !meta.is_file() {
                return;
            }
            match std::fs::remove_file(p) {
                Ok(()) => {
                    report.freed_bytes += meta.len();
                    touched.push(p.to_path_buf());
                }
                Err(e) => report.errors.push(format!("{}: {e}", p.display())),
            }
        };
        for f in c.files {
            let part = part_path(repo_root, f);
            drop_file(&part, &mut report);
            drop_file(&done_manifest_path(&part), &mut report);
            if f.extract == Extract::None {
                drop_file(&repo_root.join(f.dest_rel), &mut report);
                drop_file(&record_path(repo_root, f), &mut report);
            } else {
                if let Some(rec) = read_record(repo_root, f) {
                    for x in &rec.files {
                        drop_file(&repo_root.join(&x.path), &mut report);
                    }
                }
                drop_file(&record_path(repo_root, f), &mut report);
            }
        }
        for m in c.markers {
            drop_file(&repo_root.join(m.rel), &mut report);
        }
        prune_empty_dirs(repo_root, &touched);
        if report.freed_bytes > before {
            report.removed.push(c.id.to_string());
        }
        report.errors.extend(after_remove(c.id));
    }
    Ok(report)
}

/// Снять опустевшие каталоги после удаления (вверх до models/ или tools/, сами они остаются).
fn prune_empty_dirs(repo_root: &Path, removed: &[PathBuf]) {
    let stops = [repo_root.join("models"), repo_root.join("tools"), repo_root.to_path_buf(),
    ];
    for p in removed {
        let mut dir = p.parent();
        while let Some(d) = dir {
            if stops.iter().any(|s| s == d) || !d.starts_with(repo_root) {
                break;
            }
            if std::fs::remove_dir(d).is_err() {
                break; // не пуст (или занят) — выше тем более не пуст
            }
            dir = d.parent();
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
//  ЗАКАЧКА (фоновый менеджер downloads или on-demand догрузка внутри джобы)
// ═══════════════════════════════════════════════════════════════════════════

/// Колбэк прогресса скачивания: менеджер пишет его в своё состояние, джоба — в SSE.
pub type ProgressCb<'a> = dyn Fn(Value) + 'a;

/// Ошибка закачки: код для UI/агента и подробность для журнала.
#[derive(Clone, Debug)]
pub struct DlError {
    pub code: &'static str,
    pub detail: String,
}

impl DlError {
    pub fn new(code: &'static str, detail: impl Into<String>) -> Self {
        DlError { code, detail: detail.into(),
        }
    }
}

impl std::fmt::Display for DlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

/// Код «остановлено пользователем»: закачка на паузе, .part и манифесты чанков остаются для докачки.
pub const CANCELLED: &str = "cancelled";

fn cancelled() -> DlError {
    DlError::new(CANCELLED, t!("setup-paused"))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ── Занятые компоненты: один писатель на компонент ───────────────────────────
//
// Фоновая закачка и on-demand догрузка внутри джобы могут идти одновременно; два писателя в один .part
// испортили бы файл. Компонент «занят» на всё время закачки — вторая закачка того же компонента ждёт первую
// (и затем видит файл готовым), закачки разных компонентов идут параллельно в общем бюджете соединений.

struct Claims {
    ids: Mutex<std::collections::HashSet<String>>,
    freed: Condvar,
}

fn claims() -> &'static Claims {
    static C: OnceLock<Claims> = OnceLock::new();
    C.get_or_init(|| Claims { ids: Mutex::new(Default::default()), freed: Condvar::new(),
    })
}

pub struct ClaimGuard {
    ids: Vec<String>,
}

impl Drop for ClaimGuard {
    fn drop(&mut self) {
        let c = claims();
        let mut held = lock(&c.ids);
        for id in &self.ids {
            held.remove(id);
        }
        c.freed.notify_all();
    }
}

pub fn try_claim(ids: &[String]) -> Option<ClaimGuard> {
    let mut held = lock(&claims().ids);
    if ids.iter().any(|id| held.contains(id)) {
        return None;
    }
    held.extend(ids.iter().cloned());
    Some(ClaimGuard { ids: ids.to_vec() })
}

fn claim(ids: &[String], stop: &dyn Fn() -> bool, on_wait: &dyn Fn(),
) -> Result<ClaimGuard, DlError> {
    let mut told = false;
    loop {
        if let Some(g) = try_claim(ids) {
            return Ok(g);
        }
        if stop() {
            return Err(cancelled());
        }
        if !told {
            on_wait();
            told = true;
        }
        let c = claims();
        let held = lock(&c.ids);
        let _ = c.freed.wait_timeout(held, Duration::from_millis(500));
    }
}

// ── Бюджет соединений и ожидание сервера ─────────────────────────────────────

// Общий пул соединений на ВЕСЬ процесс: сколько бы закачек ни шло, одновременно открыто не больше POOL_SLOTS
// соединений. 4, не 16: HF Xet-CAS (cas-bridge.xethub.hf.co — туда уехали все альт-кванты) роняет соединения
// при высокой параллели, файл собирается с дырами. Слот держится всё время передачи тела, а не только запроса.
const POOL_SLOTS: usize = 4;
const CHUNK: u64 = 16 * 1024 * 1024; // 16МБ на задачу — балансирует очередь между большими и мелкими файлами
/// Попыток на один кусок/пробу при сетевом сбое (экспоненциальная пауза 0.5, 1, 2… с). Ожидание по 429/5xx
/// попытки не тратит.
const RETRIES: u32 = 8;
/// Сколько всего можно ждать сервер, отвечающий 429/5xx, прежде чем сдаться: лимиты HF сбрасываются минутами.
const RATE_LIMIT_BUDGET_S: u64 = 20 * 60;
/// Ниже стольких оставшихся запросов в окне RateLimit закачка сама ждёт сброса окна, а не упирается в 429.
const KEEP_IN_RESERVE: u64 = 25;

struct Slots {
    used: Mutex<usize>,
    freed: Condvar,
}

fn slots() -> &'static Slots {
    static S: OnceLock<Slots> = OnceLock::new();
    S.get_or_init(|| Slots { used: Mutex::new(0), freed: Condvar::new(),
    })
}

struct SlotGuard;

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let s = slots();
        *lock(&s.used) -= 1;
        s.freed.notify_one();
    }
}

fn acquire_slot(stop: &dyn Fn() -> bool) -> Result<SlotGuard, DlError> {
    let s = slots();
    let mut used = lock(&s.used);
    loop {
        if *used < POOL_SLOTS {
            *used += 1;
            return Ok(SlotGuard);
        }
        if stop() {
            return Err(cancelled());
        }
        used = s.freed.wait_timeout(used, Duration::from_millis(200)).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// До какого момента все закачки процесса не шлют запросов (сервер попросил подождать).
fn hold_until() -> &'static Mutex<Option<Instant>> {
    static H: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(None))
}

/// Секунд, сколько закачка сейчас ждёт сервер (0 — не ждёт). Идёт в прогресс: очередь, а не зависание.
static WAITING: AtomicU64 = AtomicU64::new(0);

pub fn waiting_for_server() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

fn hold_off(secs: u64) {
    let until = Instant::now() + Duration::from_secs(secs);
    let mut h = lock(hold_until());
    if h.is_none_or(|t| t < until) {
        *h = Some(until);
    }
}

fn wait_for_server(stop: &dyn Fn() -> bool) -> Result<(), DlError> {
    loop {
        let until = *lock(hold_until());
        match until {
            Some(t) if t > Instant::now() => {
                WAITING.store((t - Instant::now()).as_secs().max(1), Ordering::Relaxed);
                if stop() {
                    return Err(cancelled());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            _ => {
                WAITING.store(0, Ordering::Relaxed);
                return Ok(());
            }
        }
    }
}

fn sleep_or_stop(d: Duration, stop: &dyn Fn() -> bool) -> Result<(), DlError> {
    let end = Instant::now() + d;
    while Instant::now() < end {
        if stop() {
            return Err(cancelled());
        }
        std::thread::sleep((end - Instant::now()).min(Duration::from_millis(100)));
    }
    Ok(())
}

/// Окно лимита из заголовка RateLimit (черновик IETF, так его шлёт HF): `"resolvers";r=2871;t=143` —
/// (запросов осталось, секунд до сброса).
fn parse_rate_limit(v: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        v.split(';')
            .filter_map(|p| p.trim().split_once('='))
            .find(|(k, _)| k.trim() == name)
            .and_then(|(_, x)| x.trim().parse::<u64>().ok())
    };
    Some((field("r")?, field("t").unwrap_or(300)))
}

fn header_str<'a>(h: &'a ureq::http::HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

/// Сколько ждать по ответу 429/5xx: Retry-After (секунды), иначе сброс окна RateLimit, иначе 30 с.
fn asked_to_wait(h: &ureq::http::HeaderMap) -> u64 {
    header_str(h, "retry-after")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .or_else(|| {
            header_str(h, "ratelimit").and_then(parse_rate_limit).map(|w| w.1)
        })
        .unwrap_or(30)
        .clamp(1, 310)
}

type Resp = ureq::http::Response<ureq::Body>;

/// Один GET со слотом из общего бюджета. 429/5xx — не ошибка, а очередь: ждём, сколько попросил сервер, не
/// тратя попыток; слот на время ожидания отпускается. Вернувшийся слот держать до конца чтения тела.
fn send(agent: &ureq::Agent, url: &str, range: Option<(u64, u64)>, stop: &dyn Fn() -> bool,
) -> Result<(Resp, SlotGuard), DlError> {
    let mut waited = 0u64;
    loop {
        wait_for_server(stop)?;
        let slot = acquire_slot(stop)?;
        let mut req = agent.get(url);
        if let Some((a, b)) = range {
            // Заглохшее соединение (Xet под нагрузкой) иначе висит вечно: кусок — не дольше 10 минут, потом повтор.
            req = req
                .header("Range", &format!("bytes={a}-{b}"))
                .config()
                .timeout_recv_body(Some(Duration::from_secs(600)))
                .build();
        }
        let resp = req.call().map_err(|e| DlError::new("network", format!("{url}: {e}")))?;
        let status = resp.status().as_u16();
        if status == 429 || (500..600).contains(&status) {
            let pause = asked_to_wait(resp.headers());
            drop(resp);
            drop(slot);
            if waited + pause > RATE_LIMIT_BUDGET_S {
                return Err(DlError::new(
                    "rate_limited",
                    t!("setup-rate-limited", url = url.to_string(), status = status, minutes = waited / 60),
                ));
            }
            waited += pause;
            hold_off(pause);
            continue;
        }
        if let Some((left, resets)) = header_str(resp.headers(), "ratelimit").and_then(parse_rate_limit) {
            if left < KEEP_IN_RESERVE {
                hold_off(resets.clamp(1, 310));
            }
        }
        return Ok((resp, slot));
    }
}

/// Построить ureq-агента для закачки. Статусы 4xx/5xx читаем сами (429 и заголовки ожидания). Прокси из
/// active.json — все запросы через него; иначе Config::default берёт HTTP(S)_PROXY из env.
fn dl_agent() -> Result<ureq::Agent, DlError> {
    let mut cfg = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        // certificates by the system's store, as reqwest does: a proxy or antivirus that re-signs HTTPS with its own
        // root installed in Windows is trusted there, not in the bundled webpki roots
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build());
    // Маршрут прокси для Hugging Face, откуда идут модели (свой / как в Windows / напрямую). ureq не спрашивает
    // прокси на каждый запрос, поэтому агент строится на каждую закачку — смена прокси действует со следующей.
    if let Some(url) = dub_llm::net::proxy_url_for("https://huggingface.co/") {
        cfg = cfg.proxy(Some(dl_proxy(&url).map_err(|e| DlError::new("proxy", e))?));
    }
    Ok(cfg.build().into())
}

/// ureq-прокси из адреса маршрута. Строителю ureq логин и пароль отдаются раскодированными: он сам кодирует их в
/// свой адрес и шлёт прокси как есть. Логин и пароль, которые ureq отдал бы прокси иными, — ошибка с причиной, а не
/// неверный пароль у прокси.
fn dl_proxy(url: &reqwest::Url) -> Result<ureq::Proxy, String> {
    use ureq::ProxyProtocol;
    let shown = dub_llm::net::masked(url.as_str());
    let protocol = match url.scheme() {
        "http" => ProxyProtocol::Http,
        "https" => ProxyProtocol::Https,
        "socks4" => ProxyProtocol::Socks4,
        "socks4a" => ProxyProtocol::Socks4A,
        "socks5" => ProxyProtocol::Socks5,
        "socks5h" => ProxyProtocol::Socks5h,
        other => return Err(t!("setup-proxy-scheme", proxy = shown.to_string(), scheme = other.to_string())),
    };
    let host = url.host_str().filter(|host| !host.is_empty()).ok_or_else(|| t!("setup-proxy-no-host", proxy = shown.to_string()))?;
    let port = url.port_or_known_default().ok_or_else(|| t!("setup-proxy-no-port", proxy = shown.to_string()))?;
    let user = dub_llm::net::decode_userinfo(url.username());
    let password = url.password().map(dub_llm::net::decode_userinfo);
    let mut builder = ureq::Proxy::builder(protocol).host(host).port(port);
    if !user.is_empty() || password.is_some() {
        builder = builder.username(&user);
    }
    if let Some(password) = &password {
        builder = builder.password(password);
    }
    let unfit = || t!("setup-proxy-credentials", proxy = shown.to_string());
    let proxy = builder.build().map_err(|e| format!("{} ({e})", unfit()))?;
    let sent_user = proxy.username().unwrap_or_default();
    let sent_password = proxy.password();
    let carried = match protocol {
        // CONNECT шлёт base64 от «логин:пароль»: прокси делит его по первому двоеточию.
        ProxyProtocol::Http | ProxyProtocol::Https => {
            format!("{sent_user}:{}", sent_password.unwrap_or_default()) == format!("{user}:{}", password.as_deref().unwrap_or_default())
        }
        _ => sent_user == user && sent_password == password.as_deref(),
    };
    if !carried || proxy.host() != host || proxy.port() != port {
        return Err(unfit());
    }
    Ok(proxy)
}

/// Размер файла + поддержка byte-range: 1-байтовый ranged-пробник. HF CDN (в т.ч. Xet-CAS) отдаёт 206 +
/// content-range на ureq-запрос (reqwest/curl-UA CAS душит 403). Сетевой сбой — повтор с паузой.
fn probe(agent: &ureq::Agent, url: &str, stop: &dyn Fn() -> bool) -> Result<(u64, bool), DlError> {
    let mirrored = mirror_url(url);
    let url = download_url(url, &mirrored);
    let mut last = String::new();
    for attempt in 0..RETRIES {
        match probe_once(agent, url, stop) {
            Ok(v) => return Ok(v),
            Err(e) if e.code != "network" => return Err(e),
            Err(e) => last = e.detail,
        }
        sleep_or_stop(Duration::from_millis(500 << attempt.min(7)), stop)?;
    }
    Err(DlError::new("network", t!("setup-start-failed", url = url.to_string(), retries = RETRIES, error = last.clone()),
    ))
}

fn probe_once(agent: &ureq::Agent, url: &str, stop: &dyn Fn() -> bool,
) -> Result<(u64, bool), DlError> {
    let (resp, _slot) = send(agent, url, Some((0, 0)), stop)?;
    let status = resp.status().as_u16();
    let header_num = |name: &str, last_part: bool| {
        header_str(resp.headers(), name)
            .map(|s| {
                if last_part { s.rsplit('/').next().unwrap_or("") } else { s }
            })
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    if status == 206 {
        let total = header_num("content-range", true);
        if total > 0 {
            return Ok((total, true));
        }
    }
    if !(200..300).contains(&status) {
        return Err(DlError::new("http_status", t!("setup-http-status", url = url.to_string(), status = status),
        ));
    }
    Ok((header_num("content-length", false), false))
}

#[cfg(windows)]
fn write_at(f: &File, buf: &[u8], off: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    f.seek_write(buf, off)
}
#[cfg(not(windows))]
fn write_at(f: &File, buf: &[u8], off: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    f.write_at(buf, off)
}

/// Скачать ОДИН диапазон [start,end] в общий файл по офсету (write_at, без seek-гонок). HF Xet-CAS роняет
/// соединения под параллелью или отдаёт неполный range — это транзиентно, повтор спасает. downloaded —
/// счётчик прогресса; вклад неудачной попытки откатываем, чтобы повтор не задвоил прогресс. Принимается только
/// 206 + РОВНО (end-start+1) байт, иначе дыра в файле.
#[allow(clippy::too_many_arguments)]
fn download_range(
    agent: &ureq::Agent,
    url: &str,
    file: &Arc<File>,
    start: u64,
    end: u64,
    downloaded: &Arc<AtomicU64>,
    abort: &Arc<AtomicBool>,
    done: &Arc<Mutex<File>>,
) -> Result<(), DlError> {
    let mirrored = mirror_url(url);
    let url = download_url(url, &mirrored);
    let stop = || abort.load(Ordering::Relaxed);
    let want = end - start + 1;
    let mut last = String::new();
    for attempt in 0..RETRIES {
        if stop() {
            return Err(cancelled());
        }
        let mut got = 0u64;
        let res = download_range_once(agent, url, file, start, end, downloaded, &stop, &mut got);
        match res {
            Ok(()) if got == want => {
                // Сначала данные чанка на диск, потом отметка в манифесте: иначе при потере питания манифест
                // опередил бы данные, и докачка пропустила бы дыру.
                let _ = file.sync_data();
                let mut m = lock(done);
                use std::io::Write;
                m.write_all(&start.to_le_bytes())
                    .and_then(|_| m.sync_data())
                    .map_err(|e| DlError::new("io", t!("setup-chunk-manifest", error = e.to_string())))?;
                return Ok(());
            }
            Ok(()) => last = t!("setup-range-incomplete", got = got, want = want),
            Err(e) if e.code != "network" => {
                downloaded.fetch_sub(got.min(downloaded.load(Ordering::Relaxed)), Ordering::Relaxed,
                );
                return Err(e);
            }
            Err(e) => last = e.detail,
        }
        downloaded.fetch_sub(got.min(downloaded.load(Ordering::Relaxed)), Ordering::Relaxed,
        );
        sleep_or_stop(Duration::from_millis(500 << attempt.min(7)), &stop)?;
    }
    Err(DlError::new("network", t!("setup-range-failed", start = start, end = end, retries = RETRIES, error = last.clone()),
    ))
}

/// Одна попытка скачать диапазон. Пишет got = сколько байт реально записано (для отката прогресса).
#[allow(clippy::too_many_arguments)]
fn download_range_once(
    agent: &ureq::Agent,
    url: &str,
    file: &Arc<File>,
    start: u64,
    end: u64,
    downloaded: &Arc<AtomicU64>,
    stop: &dyn Fn() -> bool,
    got: &mut u64,
) -> Result<(), DlError> {
    let (resp, _slot) = send(agent, url, Some((start, end)), stop)?;
    let status = resp.status().as_u16();
    if status != 206 {
        return Err(DlError::new("http_status", t!("setup-range-status", start = start, end = end, status = status),
        ));
    }
    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; 262_144];
    let mut offset = start;
    loop {
        if stop() {
            return Err(cancelled());
        }
        let n = reader.read(&mut buf).map_err(|e| DlError::new("network", t!("setup-range-read", error = e.to_string())))?;
        if n == 0 {
            break;
        }
        let mut w = 0;
        while w < n {
            let k = write_at(file, &buf[w..n], offset + w as u64).map_err(|e| DlError::new("io", t!("setup-write", error = e.to_string())))?;
            if k == 0 {
                return Err(DlError::new("io", "short write"));
            }
            w += k;
        }
        offset += n as u64;
        *got += n as u64;
        downloaded.fetch_add(n as u64, Ordering::Relaxed);
    }
    Ok(())
}

/// Скачать файл целиком одним потоком (сервер без Range): каждая попытка начинает файл заново.
fn download_whole(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    downloaded: &Arc<AtomicU64>,
    abort: &Arc<AtomicBool>,
) -> Result<(), DlError> {
    let mirrored = mirror_url(url);
    let url = download_url(url, &mirrored);
    use std::io::Write;
    let stop = || abort.load(Ordering::Relaxed);
    let mut last = String::new();
    for attempt in 0..RETRIES {
        let mut got = 0u64;
        let res = (|| -> Result<(), DlError> {
            let (resp, _slot) = send(agent, url, None, &stop)?;
            let status = resp.status().as_u16();
            if !(200..300).contains(&status) {
                return Err(DlError::new("http_status", t!("setup-http-status", url = url.to_string(), status = status),
                ));
            }
            let mut reader = resp.into_body().into_reader();
            let mut file = File::create(dest).map_err(|e| DlError::new("io", t!("setup-create", path = dest.display().to_string(), error = e.to_string())))?;
            let mut buf = vec![0u8; 262_144];
            loop {
                if stop() {
                    return Err(cancelled());
                }
                let n = reader.read(&mut buf).map_err(|e| DlError::new("network", t!("setup-read", error = e.to_string())))?;
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n]).map_err(|e| DlError::new("io", t!("setup-write", error = e.to_string())))?;
                got += n as u64;
                downloaded.fetch_add(n as u64, Ordering::Relaxed);
            }
            file.flush().map_err(|e| DlError::new("io", format!("flush: {e}")))
        })();
        match res {
            Ok(()) => return Ok(()),
            Err(e) => {
                downloaded.fetch_sub(got.min(downloaded.load(Ordering::Relaxed)), Ordering::Relaxed,
                );
                if e.code != "network" {
                    return Err(e);
                }
                last = e.detail;
            }
        }
        sleep_or_stop(Duration::from_millis(500 << attempt.min(7)), &stop)?;
    }
    Err(DlError::new("network", t!("setup-download-failed", url = url.to_string(), retries = RETRIES, error = last.clone()),
    ))
}

/// Потоковый SHA-256 файла блоками по 1 МиБ. None — остановлено (stop): пауза не ждёт конца хэширования 12 ГБ.
pub fn sha256_file(path: &Path, stop: &dyn Fn() -> bool) -> std::io::Result<Option<String>> {
    sha256_file_with(path, stop, &|_| {})
}

/// `sha256_file`, сообщающий `hashed` (сколько байт файла уже прочитано) каждые 64 МиБ и в конце.
fn sha256_file_with(path: &Path, stop: &dyn Fn() -> bool, hashed: &dyn Fn(u64)) -> std::io::Result<Option<String>> {
    use sha2::{Digest, Sha256};
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut blocks = 0u32;
    let mut read = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
        read += n as u64;
        blocks += 1;
        if blocks.is_multiple_of(64) {
            hashed(read);
            if stop() {
                return Ok(None);
            }
        }
    }
    hashed(read);
    Ok(Some(digest.finalize().iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

fn discard_part(part: &Path) {
    let _ = std::fs::remove_file(part);
    let _ = std::fs::remove_file(done_manifest_path(part));
}

/// Ход проверки SHA-256: `done` из `total` байт проверяемых файлов, имя того, что проверяется сейчас.
fn verify_progress(progress: &ProgressCb, f: &FileSpec, done: u64, total: u64) {
    let pct = if total > 0 { (done as f64 / total as f64 * 100.0).min(100.0) } else { 0.0 };
    progress(json!({
        "stage": "download",
        "phase": "verify",
        "file": f.dest_rel,
        "msg": t!("setup-verifying", file = f.dest_rel),
        "downloaded": done,
        "total": total,
        "speed_bps": 0,
        "pct": pct,
    }));
}

/// Проверить скачанный .part (размер и SHA-256 против закреплённых) и опубликовать: прямой файл — rename в
/// финал, архив — распаковка + запись об установке. Несовпадение — .part удаляется, следующая попытка с нуля.
/// `checked` — сколько байт из `check_total` уже проверено до этого файла: полоса идёт по проверке, а не стоит на 100 %.
fn publish(repo_root: &Path, f: &FileSpec, part: &Path, cancel: &dyn Fn() -> bool, progress: &ProgressCb, checked: u64, check_total: u64,
) -> Result<(), DlError> {
    let size = file_len(part);
    if size != f.size {
        discard_part(part);
        return Err(DlError::new(
            "size_mismatch",
            t!("setup-size-mismatch", file = f.dest_rel, got = size, want = f.size),
        ));
    }
    let hashed = |n: u64| verify_progress(progress, f, checked + n, check_total);
    let hash = sha256_file_with(part, cancel, &hashed).map_err(|e| DlError::new("io", t!("common-read", path = part.display().to_string(), error = e.to_string())))?;
    let Some(hash) = hash else { return Err(cancelled());
    };
    if hash != f.sha256 {
        discard_part(part);
        return Err(DlError::new(
            "hash_mismatch",
            t!("setup-hash-mismatch", file = f.dest_rel, got = hash.clone(), want = f.sha256),
        ));
    }
    let dest = repo_root.join(f.dest_rel);
    let dir = dest.parent().unwrap_or(repo_root);
    if f.extract != Extract::None {
        progress(json!({ "stage": "download", "phase": "extract", "file": f.dest_rel, "msg": t!("setup-unpacking", file = f.dest_rel) }),
        );
    }
    let before = read_record(repo_root, f);
    let written = match f.extract {
        Extract::None => {
            std::fs::rename(part, &dest).map_err(|e| {
                DlError::new("io", t!("setup-rename", path = dest.display().to_string(), error = e.to_string()))
            })?;
            // Прямой файл под tools/ — программа (yt-dlp): на Linux ей нужен бит запуска.
            #[cfg(unix)]
            if f.dest_rel.starts_with("tools/") {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755)).map_err(|e| {
                    DlError::new("io", t!("setup-finalize", path = dest.display().to_string(), error = e.to_string()))
                })?;
            }
            let _ = std::fs::remove_file(done_manifest_path(part));
            if is_program(f) {
                write_record(repo_root, f, &[dest])?;
            }
            return Ok(());
        }
        extract => extract_archive(part, f.dest_rel, extract, dir),
    };
    let written = written.map_err(|e| DlError::new("extract", e))?;
    remove_left_behind(repo_root, before, &written);
    write_record(repo_root, f, &written)?;
    discard_part(part);
    Ok(())
}

/// An archive unpacked over its earlier version leaves that version's files the new one does not have (a library
/// renamed between releases): the files the earlier install record lists and the new unpacking did not write are
/// removed, once the new ones are in place. Only the record's own files; what lies in the folder beside them stays.
fn remove_left_behind(repo_root: &Path, before: Option<ArchiveRecord>, written: &[PathBuf]) {
    let Some(before) = before else { return };
    for old in before.files.iter().map(|x| repo_root.join(&x.path)) {
        if written.iter().any(|w| w == &old) {
            continue;
        }
        match std::fs::remove_file(&old) {
            Ok(()) => tracing::info!("removed {}: the earlier version's file the update no longer has", old.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::error!("[ERROR] the earlier version's file {} is left: {e}", old.display()),
        }
    }
}

/// Whether an earlier version of the component is on disk: an archive of it recorded with another checksum than the
/// pinned one, or one of its marker files there. Such a component is an update, not a first download.
pub fn has_earlier_version(repo_root: &Path, c: &Component) -> bool {
    c.files.iter().any(|f| f.extract != Extract::None && read_record(repo_root, f).is_some_and(|r| r.sha256 != f.sha256))
        || c.markers.iter().any(|m| repo_root.join(m.rel).is_file())
}

/// Why this release updates the component, in the interface language: the release's own table of changes, and a plain
/// «newer version» for a component the table does not name.
pub fn update_reason(id: &str) -> String {
    if dub_tcpp::Build::ALL.iter().any(|b| b.dir() == id) {
        t!("update-reason-transcribe-own-ggml")
    } else {
        t!("update-reason-newer")
    }
}

/// `completed` runs after verification while the selected components are still claimed.
pub fn fetch_components<T>(
    repo_root: &Path,
    ids: &[String],
    cancel: &dyn Fn() -> bool,
    progress: &ProgressCb,
    completed: impl FnOnce(&[&Component]) -> T,
) -> Result<T, DlError> {
    let all = manifest();
    let selected: Vec<&Component> = all
        .iter()
        .filter(|c| ids.iter().any(|x| x == c.id) && c.delivery == Delivery::Download)
        .collect();
    if selected.is_empty() {
        return Err(DlError::new("nothing_to_download", t!("downloads-nothing-to-download"),
        ));
    }
    let selected_ids: Vec<String> = selected.iter().map(|c| c.id.to_string()).collect();
    let _claim = claim(&selected_ids, cancel, &|| {
        progress(json!({ "stage": "download", "phase": "waiting", "msg": t!("setup-waiting-other") }),
        )
    })?;
    let agent = dl_agent()?;

    // Что качать: прямые файлы не той версии/размера и архивы без записи об установке закреплённой версии.
    struct Planned<'a> {
        ci: usize,
        f: &'a FileSpec,
        part: PathBuf,
    }
    let mut planned: Vec<Planned> = Vec::new();
    for (ci, c) in selected.iter().enumerate() {
        for f in c.files {
            if cancel() {
                return Err(cancelled());
            }
            if f.extract == Extract::None {
                let dest = repo_root.join(f.dest_rel);
                if file_ok(&dest, f.size) {
                    let hashed = |n: u64| verify_progress(progress, f, n, f.size);
                    let hash = sha256_file_with(&dest, cancel, &hashed).map_err(|e| {
                        DlError::new("io", t!("common-read", path = dest.display().to_string(), error = e.to_string()))
                    })?;
                    match hash {
                        None => return Err(cancelled()),
                        Some(h) if h == f.sha256 => continue,
                        Some(h) => {
                            tracing::warn!("{}: SHA-256 {h} does not match the pinned one; downloading again", dest.display());
                            std::fs::remove_file(&dest).map_err(|e| {
                                DlError::new("io", t!("setup-delete", path = dest.display().to_string(), error = e.to_string()))
                            })?;
                        }
                    }
                }
                if let Some(app) = take_from_neighbor(&dest, f, cancel) {
                    // the program taken passed the pinned sha256; the record of the build it replaced would keep it uninstalled
                    if installed::is_program(f) {
                        write_record_of(repo_root, f, f.sha256, std::slice::from_ref(&dest))?;
                    }
                    lock(taken()).insert(c.id.to_string(), app.clone());
                    progress(json!({ "stage": "download", "phase": "taken", "file": f.dest_rel, "from": app, "msg": t!("setup-taken-from", file = f.dest_rel, app = program_name(&app).to_string()) }));
                    continue;
                }
            } else if archive_installed(repo_root, f) {
                continue;
            }
            // a file two components share (the Qwen codec of every build) is fetched once
            if planned.iter().any(|p| p.f.dest_rel == f.dest_rel) {
                continue;
            }
            planned.push(Planned { ci, f, part: part_path(repo_root, f),
            });
        }
    }
    if planned.is_empty() {
        #[cfg(unix)]
        make_programs_executable(repo_root, &selected);
        return Ok(completed(&selected));
    }
    let need: u64 = planned.iter().map(|p| file_space_needed(repo_root, p.f)).sum();
    ensure_space(repo_root, need)?;
    std::fs::create_dir_all(download_dir(repo_root))
        .map_err(|e| {
        DlError::new("io", t!("setup-create", path = download_dir(repo_root).display().to_string(), error = e.to_string()),
        )
    })?;

    progress(json!({ "msg": t!("setup-downloading"), "stage": "download", "phase": "download", "downloaded": 0, "total": 0 }));

    // Чанки всех файлов в ОДНУ очередь; счётчик прогресса — на КАЖДЫЙ компонент (comp_done[ci]).
    enum Task {
        // done — манифест завершённых чанков (дозапись offset при успехе) для РЕЗЮМА при следующем запуске.
        Range { file: Arc<File>, url: &'static str, start: u64, end: u64, ci: usize, done: Arc<Mutex<File>>,
        },
        Whole { url: &'static str, dest: PathBuf, ci: usize,
        },
    }
    let ncomp = selected.len();
    let comp_done: Vec<Arc<AtomicU64>> = (0..ncomp).map(|_| Arc::new(AtomicU64::new(0))).collect();
    let mut comp_total = vec![0u64; ncomp];
    let mut tasks: Vec<Task> = Vec::new();
    let mut open_files: Vec<Arc<File>> = Vec::new(); // держим хендлы живыми до конца пула
    for p in &planned {
        if cancel() {
            return Err(cancelled());
        }
        if let Some(parent) = p.part.parent() {
            std::fs::create_dir_all(parent).map_err(|e| DlError::new("io", t!("setup-create", path = parent.display().to_string(), error = e.to_string())))?;
        }
        let (total, ranged) = probe(&agent, p.f.url, cancel)?;
        if total != 0 && total != p.f.size {
            return Err(DlError::new(
                "size_mismatch",
                t!("setup-source-changed", url = p.f.url, got = total, want = p.f.size),
            ));
        }
        comp_total[p.ci] += p.f.size;
        if !(ranged && total > 0) {
            tasks.push(Task::Whole { url: p.f.url, dest: p.part.clone(), ci: p.ci,
            });
            continue;
        }
        // Докачка: .part нужного размера и манифест рядом -> дочитываем только недостающие чанки.
        let done_path = done_manifest_path(&p.part);
        let resuming = file_len(&p.part) == total && done_path.is_file();
        let completed = if resuming {
            completed_offsets(&p.part, total)
        } else {
            let _ = std::fs::remove_file(&done_path);
            Default::default()
        };
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(!resuming)
            .open(&p.part)
            .map_err(|e| DlError::new("io", t!("setup-create", path = p.part.display().to_string(), error = e.to_string())))?;
        if !resuming {
            file.set_len(total).map_err(|e| DlError::new("io", format!("set_len {}: {e}", p.part.display())))?;
        }
        let file = Arc::new(file);
        open_files.push(file.clone());
        let done = Arc::new(Mutex::new(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&done_path)
                .map_err(|e| {
                    DlError::new("io", t!("setup-manifest-write", path = done_path.display().to_string(), error = e.to_string()))
                })?,
        ));
        let mut start = 0u64;
        while start < total {
            let end = (start + CHUNK - 1).min(total - 1);
            if completed.contains(&start) {
                comp_done[p.ci].fetch_add(end - start + 1, Ordering::Relaxed);
            } else {
                tasks.push(Task::Range { file: file.clone(), url: p.f.url, start, end, ci: p.ci, done: done.clone(),
                });
            }
            start += CHUNK;
        }
    }
    let grand_total: u64 = comp_total.iter().sum();

    // Воркеры разбирают ОДНУ очередь чанков всех файлов; соединений не больше общего бюджета процесса.
    let n = POOL_SLOTS.min(tasks.len()).max(1);
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(tasks)));
    let finished = Arc::new(AtomicUsize::new(0));
    let abort = Arc::new(AtomicBool::new(false));
    let error: Arc<Mutex<Option<DlError>>> = Arc::new(Mutex::new(None));

    std::thread::scope(|sc| {
        for _ in 0..n {
            let (queue, comp_done, finished, abort, error, agent) =
                (queue.clone(), comp_done.clone(), finished.clone(), abort.clone(), error.clone(), agent.clone(),
            );
            sc.spawn(move || {
                loop {
                    if abort.load(Ordering::Relaxed) {
                        break;
                    }
                    let Some(task) = lock(&queue).pop_front() else { break;
                    };
                    let res = match &task {
                        Task::Range { file, url, start, end, ci, done,
                        } => download_range(&agent, url, file, *start, *end, &comp_done[*ci], &abort, done,
                        ),
                        Task::Whole { url, dest, ci } => {
                            download_whole(&agent, url, dest, &comp_done[*ci], &abort)
                        }
                    };
                    if let Err(e) = res {
                        if e.code != CANCELLED {
                            abort.store(true, Ordering::Relaxed);
                            let mut slot = lock(&error);
                            if slot.is_none() {
                                *slot = Some(e);
                            }
                        }
                        break;
                    }
                }
                finished.fetch_add(1, Ordering::SeqCst);
            });
        }
        // Главный поток: агрегатный + ПОКОМПОНЕНТНЫЙ прогресс + скорость по окну последних секунд + отмена.
        let mut window: std::collections::VecDeque<(Instant, u64)> = std::collections::VecDeque::new();
        loop {
            if cancel() {
                abort.store(true, Ordering::Relaxed);
            }
            let got: u64 = comp_done.iter().map(|a| a.load(Ordering::Relaxed)).sum();
            let now = Instant::now();
            window.push_back((now, got));
            while window.len() > 2 && now.duration_since(window[0].0) > Duration::from_secs(4) {
                window.pop_front();
            }
            let (t0, g0) = window[0];
            let dt = now.duration_since(t0).as_secs_f64();
            let bps = if dt > 0.5 { (got.saturating_sub(g0) as f64 / dt) as u64 } else { 0 };
            let overall = if grand_total > 0 { (got as f64 / grand_total as f64) * 100.0 } else { 0.0 };
            let parts: Vec<Value> = (0..ncomp)
                .filter(|&i| comp_total[i] > 0)
                .map(|i| {
                    let d = comp_done[i].load(Ordering::Relaxed).min(comp_total[i]);
                    let p = (d as f64 / comp_total[i] as f64 * 100.0).min(100.0);
                    json!({ "component": selected[i].id, "pct": p, "done": d, "total": comp_total[i] })
                })
                .collect();
            progress(json!({
                "stage": "download",
                "phase": "download",
                "msg": t!("setup-downloading"),
                "downloaded": got,
                "total": grand_total,
                "speed_bps": bps,
                "speed_mbps": bps as f64 / 1_000_000.0,
                "waiting_s": waiting_for_server(),
                "pct": overall.min(100.0),
                "parts": parts,
            }));
            if finished.load(Ordering::SeqCst) >= n {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });

    drop(open_files); // закрыть хендлы до проверки и распаковки

    // Сбой и пауза: .part и манифесты чанков остаются — следующий запуск докачает недостающее.
    if let Some(e) = lock(&error).take() {
        return Err(e);
    }
    if cancel() {
        return Err(cancelled());
    }

    // Проверка и публикация каждого файла; удачные публикуются, даже если соседний не сошёлся.
    let mut first_err: Option<DlError> = None;
    let check_total: u64 = planned.iter().map(|p| p.f.size).sum();
    let mut checked = 0u64;
    for p in &planned {
        let result = publish(repo_root, p.f, &p.part, cancel, progress, checked, check_total);
        checked += p.f.size;
        match result {
            Ok(()) => {}
            Err(e) if e.code == CANCELLED => return Err(e),
            Err(e) => {
                tracing::warn!("download {}: {}", p.f.dest_rel, e.detail);
                first_err.get_or_insert(e);
            }
        }
    }
    if let Some(e) = first_err {
        return Err(e);
    }
    #[cfg(unix)]
    make_programs_executable(repo_root, &selected);
    Ok(completed(&selected))
}

/// A marker naming a program: a file under tools/ without an extension, as Linux and macOS name programs.
#[cfg(any(unix, test))]
fn is_program_marker(rel: &str) -> bool {
    rel.starts_with("tools/") && Path::new(rel).extension().is_none()
}

/// The programs of the components (their markers) are made executable: an archive packed on Windows carries no
/// execute bit, and the program would answer «Permission denied».
#[cfg(unix)]
fn make_programs_executable(repo_root: &Path, selected: &[&Component]) {
    use std::os::unix::fs::PermissionsExt;
    for m in selected.iter().flat_map(|c| c.markers).filter(|m| is_program_marker(m.rel)) {
        let path = repo_root.join(m.rel);
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        let mode = meta.permissions().mode();
        if mode & 0o111 != 0o111 {
            if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode | 0o755)) {
                tracing::error!("[ERROR] {} was not made executable: {e}", path.display());
            }
        }
    }
}

// ── Распаковка архивов (возвращают список положенных файлов для записи об установке) ──

/// Формат архива — по имени, под которым он закреплён: zip/wheel, tar.gz или tar.xz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArchiveFormat {
    Zip,
    TarGz,
    TarXz,
}

fn archive_format(name: &str) -> ArchiveFormat {
    let n = name.to_ascii_lowercase();
    if n.ends_with(".tar.gz") || n.ends_with(".tgz") {
        ArchiveFormat::TarGz
    } else if n.ends_with(".tar.xz") {
        ArchiveFormat::TarXz
    } else {
        ArchiveFormat::Zip
    }
}

/// Программы, которые Extract::Pick берёт из сборки ffmpeg.
#[cfg(windows)]
const FFMPEG_PICK: &[&str] = &["ffmpeg.exe", "ffprobe.exe"];
#[cfg(not(windows))]
const FFMPEG_PICK: &[&str] = &["ffmpeg", "ffprobe"];

/// Динамическая библиотека платформы: *.dll на Windows, *.so и *.so.N на Linux.
fn is_shared_library(leaf: &str) -> bool {
    let n = leaf.to_ascii_lowercase();
    if cfg!(windows) {
        n.ends_with(".dll")
    } else {
        n.ends_with(".so") || n.contains(".so.")
    }
}

fn leaf_of(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// Путь записи внутри архива без `..`, `.` и корня (защита от zip-slip).
fn safe_relative(name: &str) -> Option<PathBuf> {
    let mut rel = PathBuf::new();
    for comp in name.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            continue;
        }
        rel.push(comp);
    }
    (!rel.as_os_str().is_empty()).then_some(rel)
}

/// Разложить архив по правилу `extract` в каталог `dir`. Символьные ссылки tar (libfoo.so -> libfoo.so.1)
/// ведут на соседний файл: на Linux они ссылками и остаются, на Windows становятся копией цели.
fn extract_archive(archive: &Path, name: &str, extract: Extract, dir: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|e| t!("common-create-dir", path = dir.display().to_string(), error = e.to_string()))?;
    let place = |entry: &str| -> Option<PathBuf> {
        let leaf = leaf_of(entry);
        if leaf.is_empty() {
            return None;
        }
        match extract {
            Extract::None => None,
            Extract::Flat => Some(dir.join(leaf)),
            Extract::Pick => FFMPEG_PICK.iter().any(|w| w.eq_ignore_ascii_case(leaf)).then(|| dir.join(leaf)),
            Extract::Tree => safe_relative(entry).map(|rel| dir.join(rel)),
            // stubs/ redist NVIDIA — заглушки для линковки с теми же именами, что настоящие библиотеки.
            Extract::Libs => (is_shared_library(leaf) && !entry.contains("/stubs/")).then(|| dir.join(leaf)),
        }
    };
    let mut written = Vec::new();
    let mut links: Vec<(PathBuf, String)> = Vec::new();
    let format = archive_format(name);
    let file = std::fs::File::open(archive).map_err(|e| t!("setup-open", path = archive.display().to_string(), error = e.to_string()))?;
    match format {
        ArchiveFormat::Zip => {
            let mut zip = zip::ZipArchive::new(file).map_err(|e| t!("setup-not-zip", error = e.to_string()))?;
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i).map_err(|e| t!("setup-zip-entry", error = e.to_string()))?;
                if entry.is_dir() {
                    continue;
                }
                let entry_name = entry.name().map_err(|e| t!("setup-zip-entry", error = e.to_string()))?.replace('\\', "/");
                let Some(out) = place(&entry_name) else { continue };
                let mode = entry.unix_mode();
                write_entry(&mut entry, &out, mode)?;
                written.push(out);
            }
        }
        ArchiveFormat::TarGz | ArchiveFormat::TarXz => {
            let reader: Box<dyn Read> = if format == ArchiveFormat::TarGz {
                Box::new(flate2::read::GzDecoder::new(std::io::BufReader::new(file)))
            } else {
                Box::new(lzma_rust2::XzReader::new(std::io::BufReader::new(file), true))
            };
            let mut tar = tar::Archive::new(reader);
            let entries = tar.entries().map_err(|e| t!("setup-zip-entry", error = e.to_string()))?;
            for entry in entries {
                let mut entry = entry.map_err(|e| t!("setup-zip-entry", error = e.to_string()))?;
                let kind = entry.header().entry_type();
                let entry_name = entry.path().map_err(|e| t!("setup-zip-entry", error = e.to_string()))?.to_string_lossy().replace('\\', "/");
                if !(kind.is_file() || kind.is_symlink() || kind.is_hard_link()) {
                    continue;
                }
                let Some(out) = place(&entry_name) else { continue };
                if kind.is_symlink() || kind.is_hard_link() {
                    let target = entry.link_name().ok().flatten().map(|t| t.to_string_lossy().replace('\\', "/")).unwrap_or_default();
                    links.push((out, leaf_of(&target).to_string()));
                    continue;
                }
                let mode = entry.header().mode().ok();
                write_entry(&mut entry, &out, mode)?;
                written.push(out);
            }
        }
    }
    // Ссылка может указывать на другую ссылку (libcudnn.so -> libcudnn.so.8 -> libcudnn.so.8.9.7) в любом
    // порядке записей: проходы, пока каждая не встанет.
    while !links.is_empty() {
        let before = links.len();
        let mut rest = Vec::new();
        for (out, target) in links {
            let source = out.parent().unwrap_or(dir).join(&target);
            if target.is_empty() || !source.is_file() {
                rest.push((out, target));
                continue;
            }
            let _ = std::fs::remove_file(&out);
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &out).map_err(|e| t!("setup-finalize", path = out.display().to_string(), error = e.to_string()))?;
            #[cfg(not(unix))]
            std::fs::copy(&source, &out).map_err(|e| t!("setup-finalize", path = out.display().to_string(), error = e.to_string()))?;
            written.push(out);
        }
        if rest.len() == before {
            return Err(t!("setup-archive-no-files", path = archive.display().to_string()));
        }
        links = rest;
    }
    #[cfg(unix)]
    if matches!(extract, Extract::Flat | Extract::Libs) {
        add_soname_links(&mut written)?;
    }
    if written.is_empty() {
        let path = archive.display().to_string();
        return Err(if extract == Extract::Libs { t!("setup-archive-no-dll", path = path) } else { t!("setup-archive-no-files", path = path) });
    }
    Ok(written)
}

/// Как `ldconfig -n`: библиотеке, пришедшей одним полным именем (`libX.so.0.15.1`, `libX.0.15.1.dylib`), без
/// соседней ссылки по имени, которое просит загрузчик, поставить эту ссылку (CPU-сборка BSRoformer для Linux, его
/// сборка для macOS).
#[cfg(unix)]
fn add_soname_links(written: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut added = Vec::new();
    for path in written.iter() {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(soname) = soname_of(name) else { continue };
        let link = path.with_file_name(&soname);
        if link.exists() || written.contains(&link) || added.contains(&link) {
            continue;
        }
        std::os::unix::fs::symlink(name, &link).map_err(|e| t!("setup-finalize", path = link.display().to_string(), error = e.to_string()))?;
        added.push(link);
    }
    written.extend(added);
    Ok(())
}

/// The name the loader asks for of a library named by its full version: `libX.so.0.15.1` → `libX.so.0`,
/// `libX.0.15.1.dylib` → `libX.0.dylib`; None for a name without one.
#[cfg(any(unix, test))]
fn soname_of(name: &str) -> Option<String> {
    let numeric = |parts: &[&str]| parts.len() >= 2 && parts.iter().all(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()));
    if let Some(at) = name.find(".so.") {
        let version: Vec<&str> = name[at + 4..].split('.').collect();
        return numeric(&version).then(|| format!("{}.so.{}", &name[..at], version[0]));
    }
    let stem = name.strip_suffix(".dylib")?;
    let mut parts: Vec<&str> = stem.split('.').collect();
    let base = parts.remove(0);
    let first = parts.iter().position(|p| p.bytes().all(|b| b.is_ascii_digit()))?;
    let (named, version) = parts.split_at(first);
    numeric(version).then(|| format!("{}.{}.dylib", std::iter::once(base).chain(named.iter().copied()).collect::<Vec<_>>().join("."), version[0]))
}

/// Записать элемент архива в файл через .part+rename (атомарно); на Linux — с правами из архива (бит запуска).
fn write_entry(entry: &mut impl Read, out: &Path, mode: Option<u32>) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| t!("common-create-dir", path = parent.display().to_string(), error = e.to_string()))?;
    }
    let tmp = with_suffix(out, ".part");
    {
        let mut fout = std::fs::File::create(&tmp).map_err(|e| t!("setup-create", path = tmp.display().to_string(), error = e.to_string()))?;
        std::io::copy(entry, &mut fout).map_err(|e| t!("setup-unpack", path = out.display().to_string(), error = e.to_string()))?;
    }
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode & 0o777));
    }
    #[cfg(not(unix))]
    let _ = mode;
    std::fs::rename(&tmp, out).map_err(|e| t!("setup-finalize", path = out.display().to_string(), error = e.to_string()))?;
    Ok(())
}
