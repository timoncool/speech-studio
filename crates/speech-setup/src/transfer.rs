mod hf_transfer;
pub use hf_transfer::{set_hf_credentials, stream_public_xet};
mod transaction;
mod installation;
mod transfer_plan;
mod verified_parts;
pub use self::transfer_plan::TransferPlan;

// Callers can construct plans with a catalogue other than manifest().
pub fn fetch_plan<T, G>(
    plan: &TransferPlan, cancel: &dyn Fn() -> bool, progress: &ProgressCb,
    activate: impl FnOnce() -> Result<(Option<Vec<u8>>, G), DlError>,
    verify: impl FnOnce() -> Result<(), DlError>, completed: impl FnOnce(&[&Component]) -> T,
) -> Result<T, DlError> {
    reject_retired(plan.ids())?;
    if let Some(pin) = plan.pins().iter().find(|pin| retired_file(pin)) {
        return Err(DlError::new("invalid_installation", pin.dest_rel));
    }
    transfer_plan::fetch_plan(plan, cancel, progress, activate, verify, completed)
}

fn reject_retired(ids: &[String]) -> Result<(), DlError> {
    if let Some(id) = ids.iter().find(|id| retired_engine(id)) {
        return Err(DlError::new("unknown_component", id.clone()));
    }
    Ok(())
}

/// Bind a verified program or model to the same file and change generation without
/// hashing gigabytes again while the voice host owns the selection lock.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct FileIdentity {
    length: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    generation: (u64, u64, i64, i64),
    #[cfg(windows)]
    generation: (i64, i64, [u64; 3]),
}

pub fn file_identity(data: &Path, models: &Path, rel: &str) -> std::io::Result<FileIdentity> {
    opened_identity(&File::open(Roots::new(data, models).checked(rel)?)?)
}

/// An explicit server override is not a manifest-relative installation path.
pub fn opened_identity(file: &File) -> std::io::Result<FileIdentity> {
    let meta = file.metadata()?;
    #[cfg(unix)]
    let generation = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
    };
    #[cfg(windows)]
    let generation = {
        use std::os::windows::io::AsRawHandle;
        extern "system" {
            fn GetFileInformationByHandleEx(handle: *mut std::ffi::c_void, class: i32, data: *mut std::ffi::c_void, size: u32) -> i32;
        }
        // FILE_BASIC_INFO: creation, access, write, change, attributes/padding.
        let mut basic = [0i64; 5];
        // FILE_ID_INFO: volume serial and 128-bit file ID.
        let mut id = [0u64; 3];
        unsafe {
            if GetFileInformationByHandleEx(file.as_raw_handle(), 0, basic.as_mut_ptr().cast(), 40) == 0
                || GetFileInformationByHandleEx(file.as_raw_handle(), 18, id.as_mut_ptr().cast(), 24) == 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        (basic[0], basic[3], id)
    };
    Ok(FileIdentity { length: meta.len(), modified: meta.modified()?, generation })
}

fn synthesis_component(c: &Component) -> bool {
    c.id.starts_with("qwen3-tts") || c.id.starts_with("audiocpp-")
        || matches!(c.id, "supertonic3" | "higgs-engine" | "cuda-runtime" | "cuda12-runtime")
}

fn recognition_weights(c: &Component) -> bool {
    matches!(c.id, "parakeet" | "parakeet-ultra" | "langid" | "silero-vad") || c.id.starts_with("asr-gguf-")
}

pub fn status_at(data: &Path, models: &Path, c: &Component) -> ComponentStatus {
    inspect_status(data, models, c, synthesis_component(c) || recognition_weights(c), true)
}

pub fn summary_at(data: &Path, models: &Path, c: &Component) -> ComponentStatus {
    inspect_status(data, models, c, recognition_weights(c) || c.id == "higgs-engine" || c.id.starts_with("audiocpp-"), true)
}

// Live callers already verify the addressed subset via intact() or compare
// its verified identities. Never hash unrequested siblings on the voice path.
pub fn availability_at(data: &Path, models: &Path, c: &Component) -> ComponentStatus {
    inspect_status(data, models, c, false, false)
}

fn matches_digest(roots: &Roots, rel: &str, expected: &str, cancel: &dyn Fn() -> bool) -> Result<bool, DlError> {
    cached_digest(roots.checked(rel)?, expected, cancel, || file_identity(&roots.data, &roots.models, rel))
}

/// Inspect a previously validated, private generation member. The generation
/// store, not the manifest, checks the directory and link boundaries here.
/// Do not use this polling cache to admit newly staged files.
pub fn generation_intact(path: &Path, expected: &str) -> Result<bool, DlError> {
    cached_digest(path.to_owned(), expected, &|| false, || opened_identity(&File::open(path)?))
}

fn cached_digest(path: PathBuf, expected: &str, cancel: &dyn Fn() -> bool,
    identify: impl Fn() -> std::io::Result<FileIdentity>) -> Result<bool, DlError> {
    use std::collections::HashMap;
    // Setup is polled repeatedly; cache both outcomes only for a stable file
    // generation and the precise digest from this catalogue revision.
    #[derive(PartialEq)]
    struct Generation {
        identity: FileIdentity,
        snapshot: Vec<u8>,
    }
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (Generation, String, bool)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let capture = || -> std::io::Result<Generation> {
        let identity = identify()?;
        let mut snapshot = Vec::new();
        if identity.length <= 4096 {
            File::open(&path)?.take(identity.length + 1).read_to_end(&mut snapshot)?;
        }
        Ok(Generation {
            identity,
            snapshot,
        })
    };
    let generation = capture()?;
    #[cfg(windows)]
    if generation.snapshot.is_empty() {
        // NTFS can give successive in-place writes the same change and write
        // time. Only populate the metadata cache after that clock tick is past.
        const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;
        let changed = generation.identity.generation.1.saturating_sub(UNIX_EPOCH_TICKS);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| DlError::new("io", e.to_string()))?;
        if changed >= 0 && now.as_nanos() <= changed as u128 * 100 + Duration::from_secs(1).as_nanos() {
            return Ok(installation::digest(&path, cancel)? == expected && generation == capture()?);
        }
    }
    if let Some((prior, hash, valid)) = lock(cache).get(&path) {
        if prior == &generation && hash == expected {
            return Ok(*valid);
        }
    }
    let valid = installation::digest(&path, cancel)? == expected;
    if generation != capture()? {
        return Ok(false);
    }
    lock(cache).insert(path, (generation, expected.to_owned(), valid));
    Ok(valid)
}

fn inspect_status(data: &Path, models: &Path, c: &Component, verify: bool, budget: bool) -> ComponentStatus {
    let system = if FOUND_IN_SYSTEM_DIR.contains(&c.id) { system_dir() } else { None };
    let roots = Roots::new(data, models);
    let mut status = installed::status_in(&roots, c, system.as_deref());
    if c.delivery == Delivery::Download && status.detail.as_deref() != Some("PATH") {
        for f in c.files.iter().filter(|f| verify || f.extract != Extract::None) {
            if status.missing.iter().any(|path| path == f.dest_rel) {
                continue;
            }
            if f.extract == Extract::None {
                match installation::direct_ready(&roots, f, &|| false) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(e) => tracing::warn!("{}: {e}", f.dest_rel),
                }
            } else {
                match installation::status_archive(&roots, c, f, verify) {
                    Ok(true) => continue,
                    Err(e) => tracing::warn!("{}: {e}", f.dest_rel),
                    _ => {}
                }
            }
            status.installed = false;
            status.missing.push(f.dest_rel.to_owned());
            status.bytes_on_disk = status.bytes_on_disk.saturating_sub(f.size);
        }
        if budget && !status.installed {
            status.bytes_on_disk = 0;
            status.space_needed = 0;
            for f in c.files {
                if !status.missing.iter().any(|path| path == f.dest_rel) {
                    status.bytes_on_disk = status.bytes_on_disk.saturating_add(f.size);
                    continue;
                }
                match installation::admission_space(&roots, f, &mut storage::Budget::default()) {
                    Ok((resumed, needed)) => {
                        status.bytes_on_disk = status.bytes_on_disk.saturating_add(resumed);
                        status.space_needed = status.space_needed.saturating_add(needed);
                    }
                    Err(e) => {
                        tracing::warn!("{}: {e}", f.dest_rel);
                        status.space_needed = u64::MAX;
                    }
                }
            }
        }
    }
    status
}

/// CUDA wheels share a directory. The _cublas wheel owns both cublas and cublasLt.
pub fn archive_marker_owner(c: &Component, marker: &Marker) -> Option<&'static str> {
    if c.files.iter().any(|f| f.extract == Extract::None && f.dest_rel == marker.rel) {
        return None;
    }
    let archives = c.files.iter().filter(|f| f.extract != Extract::None);
    if archives.clone().count() == 1 {
        return archives.into_iter().next().map(|f| f.dest_rel);
    }
    let path = Path::new(marker.rel);
    let candidates = archives.filter(|f| {
        let dir = Path::new(f.dest_rel).parent();
        if f.extract == Extract::Tree {
            dir.is_some_and(|d| path.starts_with(d))
        } else {
            dir == path.parent()
        }
    });
    if candidates.clone().count() == 1 {
        return candidates.into_iter().next().map(|f| f.dest_rel);
    }
    let name = path.file_name()?.to_str()?;
    let mut owners = candidates.filter(|f| match Path::new(f.dest_rel).file_stem().and_then(|s| s.to_str()) {
        Some("_ffmpeg") if f.extract == Extract::Pick => name == FFMPEG_PICK[0],
        Some("_ffprobe") if f.extract == Extract::Pick => name == FFMPEG_PICK[1],
        Some("_cublas") => matches!(name,
            "cublas64.dll" | "cublasLt64.dll" | "cublas64_12.dll" | "cublasLt64_12.dll" | "cublas64_13.dll" | "cublasLt64_13.dll"
            | "libcublas.so.12" | "libcublasLt.so.12" | "libcublas.so.13" | "libcublasLt.so.13"),
        Some("_cudart") => matches!(name, "cudart64.dll" | "cudart64_12.dll" | "cudart64_13.dll" | "libcudart.so.12" | "libcudart.so.13"),
        Some("_cufft") => matches!(name, "cufft64_11.dll" | "cufft64_12.dll" | "libcufft.so.11" | "libcufft.so.12"),
        Some("_curand") => name == "libcurand.so.10",
        _ => false,
    });
    let owner = owners.next()?;
    owners.next().is_none().then_some(owner.dest_rel)
}
use installed::storage::{self, Roots};
#[cfg(test)]
mod transfer_tests;
#[cfg(test)]
mod archive_checks;
#[cfg(test)]
mod xz_checks;

pub fn recover_installation(data_root: &Path, models_root: &Path) -> std::io::Result<()> {
    transaction::recover(data_root, models_root)
}

pub use transaction::MoveWriter;

/// Recover and claim the current profile for writes that keep the roots in place.
pub fn try_claim_storage(data_root: &Path, models_root: &Path) -> std::io::Result<impl Send + 'static> {
    transaction::Transaction::begin(data_root, models_root)
}

pub fn same_storage_volume(first: &Path, second: &Path) -> bool {
    storage::download_space_checks(first, second, 1, 1).len() == 1
}

pub fn storage_free_bytes(path: &Path) -> Option<u64> {
    free_bytes(&storage::existing_directory(path)?)
}

// ── Статус одного компонента ────────────────────────────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentStatus {
    #[cfg(windows)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drama_runtime: Option<DramaRuntime>,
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
#[cfg(test)]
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

#[cfg(test)]
fn marker_ok(repo_root: &Path, m: &Marker) -> bool {
    Roots::resolve(repo_root).checked_target(m.rel).is_ok_and(|path| file_ok(&path, m.expect))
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

/// Куда качается файл до проверки: прямой — рядом с финальным (публикация = rename на том же томе), архив —
/// в каталог закачек.
pub fn part_path(repo_root: &Path, f: &FileSpec) -> PathBuf {
    Roots::resolve(repo_root).part(f)
}

/// Манифест завершённых чанков рядом с .part: офсеты готовых чанков (u64 LE) для докачки.
fn done_manifest_path(part: &Path) -> PathBuf {
    with_suffix(part, ".done")
}

/// Офсеты готовых чанков из манифеста (нет манифеста — ничего не готово).
fn completed_offsets(part: &Path, total: u64) -> std::io::Result<std::collections::HashSet<u64>> {
    match std::fs::read(done_manifest_path(part)) {
        Ok(b) if verified_parts::is_journal(&b) => Ok(verified_parts::read(part, total, None, &|| false)?.into_keys().collect()),
        Ok(b) => Ok(
            b.as_chunks::<8>() // рваный хвост (<8 байт при килле) отбрасывается
                .0
                .iter()
                .map(|c| u64::from_le_bytes(*c))
                .filter(|off| *off < total && off % CHUNK == 0)
                .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(e),
    }
}

/// Сколько байт файла уже докачано в .part (по манифесту готовых чанков).
#[cfg(test)]
fn resumed_bytes(part: &Path, total: u64) -> u64 {
    if total == 0 || file_len(part) != total {
        return 0;
    }
    offset_bytes(part, total).unwrap()
}

#[cfg(test)]
fn offset_bytes(part: &Path, total: u64) -> std::io::Result<u64> {
    Ok(completed_offsets(part, total)?.iter().map(|off| CHUNK.min(total - off)).fold(0, u64::saturating_add))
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

#[cfg(test)]
fn record_path(repo_root: &Path, f: &FileSpec) -> PathBuf {
    Roots::resolve(repo_root).record(f)
}

#[cfg(test)]
fn read_record(repo_root: &Path, f: &FileSpec) -> Option<ArchiveRecord> {
    installation::receipt(&Roots::resolve(repo_root), f).unwrap().map(|r| r.record)
}

#[cfg(test)]
fn write_record(repo_root: &Path, f: &FileSpec, written: &[PathBuf]) -> Result<(), DlError> {
    write_record_of(&Roots::resolve(repo_root), f, f.sha256, written)
}

/// The record with the sha256 the file on disk has, which is the pinned one unless the file is another build.
fn write_record_of(roots: &Roots, f: &FileSpec, sha256: &str, written: &[PathBuf]) -> Result<(), DlError> {
    let base = roots.base(f.dest_rel);
    let mut files = Vec::new();
    for p in written {
        let relative = p.strip_prefix(&base).map_err(|e| DlError::new("io", e.to_string()))?;
        let mut path = relative.to_string_lossy().replace('\\', "/");
        if f.dest_rel.starts_with("models/") {
            path.insert_str(0, "models/");
        }
        if roots.checked(&path)? != *p {
            return Err(DlError::new("io", format!("invalid record path: {path}")));
        }
        files.push(RecordedFile { path, size: std::fs::metadata(p)?.len() });
    }
    let rec = ArchiveRecord { sha256: sha256.to_string(), url: f.url.to_string(), files,
    };
    let path = roots.record(f);
    storage::check_below(&base, &path)?;
    let tmp = with_suffix(&path, ".tmp");
    let body = serde_json::to_vec_pretty(&rec).map_err(|e| DlError::new("io", t!("setup-install-record", error = e.to_string())))?;
    use std::io::Write;
    File::create_new(&tmp)?.write_all(&body)?;
    std::fs::rename(&tmp, &path).map_err(|e| DlError::new("io", t!("common-write", what = path.display().to_string(), error = e.to_string())))
}

/// Both tools must come from one directory, just as in the media pipeline.
pub fn ffmpeg_on_path() -> bool {
    std::env::var_os("PATH").is_some_and(|paths| ffmpeg_pair_on_path(&paths, None))
}

/// The launcher may prepend tools/ffmpeg. Its own files still need a valid archive receipt.
pub fn external_ffmpeg_on_path(root: &Path) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| ffmpeg_pair_on_path(&paths, Some(root)))
}

fn ffmpeg_pair_on_path(paths: &std::ffi::OsStr, root: Option<&Path>) -> bool {
    let names = if cfg!(windows) { ["ffmpeg.exe", "ffprobe.exe"] } else { ["ffmpeg", "ffprobe"] };
    let own = root.and_then(|r| r.join("tools/ffmpeg").canonicalize().ok());
    std::env::split_paths(paths).any(|dir| {
        dir.is_absolute() && names.iter().all(|name| dir.join(name).is_file())
            && dir.canonicalize().is_ok_and(|path| Some(&path) != own.as_ref())
    })
}

#[test]
fn ffmpeg_path_requires_one_external_pair() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let own = root.join("tools/ffmpeg");
    let external = root.join("bin");
    let other = root.join("other");
    let paths = std::env::join_paths([&own, &external, &other]).unwrap();
    for dir in [&own, &external, &other] { std::fs::create_dir_all(dir).unwrap(); }
    let exe = |name: &str| format!("{name}{}", std::env::consts::EXE_SUFFIX);
    for name in ["ffmpeg", "ffprobe"] { std::fs::write(own.join(exe(name)), b"local").unwrap(); }
    assert!(ffmpeg_pair_on_path(&paths, None));
    assert!(!ffmpeg_pair_on_path(&paths, Some(root)));
    std::fs::write(external.join(exe("ffmpeg")), b"external").unwrap();
    std::fs::write(other.join(exe("ffprobe")), b"external").unwrap();
    assert!(!ffmpeg_pair_on_path(&paths, Some(root)));
    std::fs::write(external.join(exe("ffprobe")), b"external").unwrap();
    assert!(ffmpeg_pair_on_path(&paths, Some(root)));
}

// ── Импорт готовых моделей из выбранной папки ────────────────────────────────

/// Рекурсивно собрать карту basename(lower) -> [(path, size)] под dir (лимит глубины/файлов, чтоб не уйти в
/// бесконечность на большом диске). Скрытые каталоги (.git, .download, .cache) пропускаем.
fn index_dir(dir: &Path, map: &mut std::collections::HashMap<String, Vec<(PathBuf, u64)>>, depth: usize, budget: &mut usize,
) -> std::io::Result<()> {
    if depth > 8 || *budget == 0 {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        if *budget == 0 {
            break;
        }
        let e = entry?;
        let meta = e.metadata()?;
        if storage::linked(&meta) {
            continue;
        }
        let p = e.path();
        let Some(name) = p.file_name().and_then(|s| s.to_str()).map(str::to_string) else { continue;
        };
        if meta.is_dir() {
            if !name.starts_with('.') {
                index_dir(&p, map, depth + 1, budget)?;
            }
        } else if meta.is_file() {
            map.entry(name.to_lowercase()).or_default().push((p, meta.len()));
            *budget -= 1;
        }
    }
    Ok(())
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
        tracing::info!("hard link to {} unavailable ({e}); copying", src.display());
        ensure_space(dest.parent().unwrap(), std::fs::metadata(src)?.len())
            .map_err(|e| std::io::Error::other(e.detail))?;
        std::fs::copy(src, &tmp)?;
    }
    std::fs::rename(&tmp, dest).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Импорт готовых весов из папки без закачки: для каждого недостающего ПРЯМОГО файла компонента ищем в src_dir
/// файл того же имени, точного размера и SHA-256. Архивы не импортируются: по россыпи
/// файлов не проверить, что это закреплённая версия, — их докачивает «Первый запуск».
pub fn import_from_dir(repo_root: &Path, src_dir: &Path, only: Option<&str>, copy: bool, same_folder: bool) -> ImportReport {
    import_from_dir_in(&Roots::resolve(repo_root), &manifest(), src_dir, only, copy, same_folder)
}

pub fn try_import_from_dir(repo_root: &Path, src_dir: &Path, only: Option<&str>) -> Result<ImportReport, DlError> {
    let mut report = ImportReport::default();
    if let Err(e) = import_files(&Roots::resolve(repo_root), &manifest(), src_dir, only, true, false, &mut report) {
        if e.code == "busy" {
            return Err(e);
        }
        report.errors.push(format!("{}: {e}", e.code));
    }
    Ok(report)
}

fn import_from_dir_in(roots: &Roots, all: &[Component], src_dir: &Path, only: Option<&str>, copy: bool, same_folder: bool) -> ImportReport {
    let mut report = ImportReport::default();
    if let Err(e) = import_files(roots, all, src_dir, only, copy, same_folder, &mut report) {
        report.errors.push(format!("{}: {e}", e.code));
    }
    report
}

fn import_files(
    roots: &Roots, all: &[Component], src_dir: &Path, only: Option<&str>, copy: bool, same_folder: bool, report: &mut ImportReport,
) -> Result<(), DlError> {
    if let Some(id) = only.filter(|id| retired_engine(id)) {
        return Err(DlError::new("unknown_component", id));
    }
    let roots = &roots.absolute()?;
    let mut map = std::collections::HashMap::new();
    let mut budget = 200_000usize;
    index_dir(src_dir, &mut map, 0, &mut budget)?;
    let eligible = |src: &Path, size: u64, dest: &Path, f: &FileSpec| {
        if size != f.size || same_folder && src.parent().and_then(Path::file_name) != dest.parent().and_then(Path::file_name) {
            return false;
        }
        // DLLs are copied on Windows even in automatic link-only mode.
        #[cfg(windows)]
        if drama_windows::is_library(f) { return true; }
        copy || !same_folder || !src.parent().zip(dest.parent()).is_some_and(|(a, b)| storage::different_volumes(a, b))
    };
    // A neighbour often has the exact same multi-GB weights. Check these
    // before taking the writer lock. This pass can only exclude candidates;
    // all writes still require verification inside the transaction.
    let automatic = same_folder && !copy;
    let mut pending = std::collections::HashSet::new();
    if automatic {
        for c in all.iter().filter(|c| c.delivery == Delivery::Download && only.is_none_or(|id| c.id == id)) {
            for f in c.files.iter().filter(|f| f.extract == Extract::None) {
                let Some(name) = Path::new(f.dest_rel).file_name().and_then(|n| n.to_str()) else { continue };
                let Some(candidates) = map.get(&name.to_lowercase()) else { continue };
                let dest = roots.checked(f.dest_rel)?;
                if !candidates.iter().any(|(src, size)| eligible(src, *size, &dest, f)) { continue; }
                if installation::regular_below(&roots.base(f.dest_rel), &dest)?.is_some_and(|m| m.len() == f.size)
                    && sha256_file(&dest, &|| false)?.as_deref() == Some(f.sha256) {
                    continue;
                }
                pending.insert((f.dest_rel, f.sha256));
            }
        }
        if pending.is_empty() { return Ok(()); }
    }
    let mut tx = transaction::Transaction::begin(&roots.data, &roots.models)?;
    let mut staged = Vec::new();
    let mut changed = Vec::new();
    let mut claims = Vec::new();
    for c in all {
        if c.delivery != Delivery::Download || only.is_some_and(|id| c.id != id) {
            continue;
        }
        let mut claimed = false;
        for f in c.files.iter().filter(|f| f.extract == Extract::None) {
            let Some(name) = Path::new(f.dest_rel).file_name().and_then(|s| s.to_str()) else { continue };
            let Some(candidates) = map.get(&name.to_lowercase()) else { continue };
            let dest = roots.checked(f.dest_rel)?;

            if (automatic && !pending.contains(&(f.dest_rel, f.sha256))) || staged.iter().any(|(spec, _): &(&FileSpec, PathBuf)| spec.dest_rel == f.dest_rel) {
                continue;
            }
            if installation::regular_below(&roots.base(f.dest_rel), &dest)?.is_some_and(|m| m.len() == f.size)
                && sha256_file(&dest, &|| false)?.as_deref() == Some(f.sha256) {
                continue;
            }
            for (src, _) in candidates.iter().filter(|(src, size)| eligible(src, *size, &dest, f)) {
                storage::check_below(src_dir, src)?;
                if let Err(e) = verify_download(f, src, &|| false, &|_| {}, 0, f.size) {
                    report.errors.push(format!("{}: {e}", src.display()));
                    continue;
                }
                if !claimed {
                    claims.push(try_claim(&[c.id.into()]).ok_or_else(|| DlError::new("busy", t!("setup-component-busy")))?);
                    claimed = true;
                }
                let stage = tx.stage_path(&dest)?;
                #[cfg(windows)]
                let adopted = if drama_windows::is_library(f) {
                    std::fs::copy(src, &stage).map(|_| ())
                } else {
                    adopt_file(src, &stage, copy)
                };
                #[cfg(not(windows))]
                let adopted = adopt_file(src, &stage, copy);
                if let Err(e) = adopted {
                    report.errors.push(format!("{} -> {}: {e}", src.display(), dest.display()));
                    continue;
                }
                verify_download(f, &stage, &|| false, &|_| {}, 0, f.size)?;
                roots.checked(f.dest_rel)?;
                tx.replace(&dest, &stage)?;
                if is_program(f) {
                    installation::save_program(&mut tx, roots, f)?;
                }
                staged.push((f, dest.clone()));
                if !changed.iter().any(|other: &&Component| other.id == c.id) {
                    changed.push(c);
                }
                break;
            }
        }
    }
    tx.commit(&|| false, || {
        for (f, dest) in &staged {
            verify_download(f, dest, &|| false, &|_| {}, 0, f.size).map_err(|e| std::io::Error::other(e.detail))?;
        }
        Ok(())
    })?;
    report.files = staged.len();
    for (f, _) in staged {
        let part = roots.part(f);
        let base = roots.cache_base(f);
        installation::regular_below(&base, &part)?;
        installation::regular_below(&base, &done_manifest_path(&part))?;
        discard_part(&part);
    }
    for c in changed {
        if installed::status_in(roots, c, None).installed {
            report.imported.push(c.id.to_string());
        }
    }
    Ok(())
}

/// Недостающие веса из папок соседних программ (YuE2, MiniMax, Dub...) тем же импортом, что и из папки
/// пользователя: имя файла, точный размер и та же папка модели. При старте — только жёсткие ссылки (место не
/// тратится); перед закачкой и копией, если программа на другом диске, — это всё равно быстрее сети. Отдаёт
/// (компонент, программа).
pub fn import_from_neighbors(repo_root: &Path, neighbors: &[(String, PathBuf)], copy: bool) -> Vec<(String, String)> {
    import_from_neighbors_in(&Roots::resolve(repo_root), &manifest(), neighbors, copy)
}

fn import_from_neighbors_in(roots: &Roots, all: &[Component], neighbors: &[(String, PathBuf)], copy: bool) -> Vec<(String, String)> {
    let mut took = Vec::new();
    for (app, dir) in neighbors {
        let report = import_from_dir_in(roots, all, dir, None, copy, true);
        for error in report.errors {
            tracing::warn!("import from {app}: {error}");
        }
        for id in report.imported {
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
    ok.then(|| (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

fn ensure_space(path: &Path, need: u64) -> Result<(), DlError> {
    if need == 0 {
        return Ok(());
    }
    let dir = storage::existing_directory(path).ok_or_else(|| DlError::new("io", format!("invalid storage directory: {}", path.display())))?;
    match free_bytes(&dir) {
        None => Err(DlError::new("io", format!("{}: {}", path.display(), std::io::Error::last_os_error()))),
        Some(free) if free < need => Err(DlError::new(
            "disk_space",
            t!("setup-disk-space", need = format!("{:.1}", need as f64 / 1e9), free = format!("{:.1}", free as f64 / 1e9), path = path.display().to_string()),
        )),
        _ => Ok(()),
    }
}

/// Проверка места под докачку выбранных компонентов с проверкой целостности установленных файлов.
pub fn check_space(repo_root: &Path, ids: &[String]) -> Result<(), DlError> {
    reject_retired(ids)?;
    installation::check_space(repo_root, &manifest(), ids)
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
    remove_files_in(&Roots::resolve(repo_root), &manifest(), ids, after_remove)
}

fn remove_files_in(roots: &Roots, all: &[Component], ids: &[String], after_remove: impl Fn(&str) -> Vec<String>) -> Result<RemovalReport, DlError> {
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
    let _writer = try_claim_storage(&roots.data, &roots.models)?;
    let mut removals = Vec::new();
    for c in targets {
        let mut paths = Vec::new();
        for f in c.files {
            let part = roots.part(f);
            for path in [done_manifest_path(&part), part] {
                installation::regular_below(&roots.cache_base(f), &path)?;
                paths.push(path);
            }
            if f.extract == Extract::None {
                paths.push(roots.checked(f.dest_rel)?);
            } else {
                paths.extend(installation::removable_members(roots, all, f)?);
            }
            if is_program(f) || f.extract != Extract::None {
                let record = roots.record(f);
                installation::regular_below(&roots.base(f.dest_rel), &record)?;
                paths.push(record);
            }
        }
        for m in c.markers {
            paths.push(roots.checked(m.rel)?);
        }
        removals.push((c, paths));
    }
    let mut report = RemovalReport::default();
    for (c, paths) in removals {
        let mut touched = Vec::new();
        for p in paths {
            let meta = match std::fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    report.errors.push(format!("{}: {e}", p.display()));
                    continue;
                }
            };
            match std::fs::remove_file(&p) {
                Ok(()) => {
                    report.freed_bytes = report.freed_bytes.saturating_add(meta.len());
                    touched.push(p);
                }
                Err(e) => report.errors.push(format!("{}: {e}", p.display())),
            }
        }
        prune_empty_dirs(roots, &touched);
        if !touched.is_empty() {
            lock(taken()).remove(c.id);
            report.removed.push(c.id.to_string());
        }
        report.errors.extend(after_remove(c.id));
    }
    Ok(report)
}

/// Снять опустевшие каталоги после удаления (вверх до models/ или tools/, сами они остаются).
fn prune_empty_dirs(roots: &Roots, removed: &[PathBuf]) {
    let stops = [roots.data.join("models"), roots.data.join("tools"), roots.models.clone()];
    for p in removed {
        let mut dir = p.parent();
        while let Some(d) = dir {
            if stops.iter().any(|s| s == d) || !stops.iter().any(|s| d.starts_with(s)) {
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
#[derive(Clone)]
pub struct DlError {
    pub code: &'static str,
    pub detail: String,
    failed_download: Option<&'static str>,
}

impl DlError {
    pub fn new(code: &'static str, detail: impl Into<String>) -> Self {
        DlError { code, detail: detail.into(), failed_download: None }
    }

    pub fn failed_download(&self) -> Option<&'static str> {
        self.failed_download
    }

    fn at_download(mut self, pin: &FileSpec) -> Self {
        if self.code != CANCELLED {
            self.failed_download = Some(pin.dest_rel);
        }
        self
    }
}

impl std::fmt::Debug for DlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DlError")
            .field("code", &self.code)
            .field("detail", &self.detail)
            .finish()
    }
}

impl std::error::Error for DlError {}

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
// испортили бы файл. Компонент «занят» до завершения обратного вызова, в том числе после commit.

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

// Слоты очереди приложения: HTTP-запросы и активные файлы Xet. Сеть CAS регулирует сам SDK.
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

#[cfg(test)]
thread_local! {
    static TEST_TRANSPORT: std::cell::RefCell<Option<Arc<dyn Fn(&str, Option<(u64, u64)>) -> Result<Resp, DlError> + Send + Sync>>> =
        const { std::cell::RefCell::new(None) };
}

type PackageMirrors = std::collections::BTreeMap<&'static str, Vec<String>>;

/// One cursor per pinned file, shared by the probe and all its chunk workers.
/// A late failure must not skip a healthy source selected by another worker.
struct DownloadSources {
    xet: Option<hf_transfer::Transfer>,
    urls: Vec<String>,
    active: AtomicUsize,
}

impl DownloadSources {
    fn new(pin: &FileSpec, mirrors: &[String]) -> Self {
        let mirrored = mirror_url(pin.url);
        let mut urls = vec![download_url(pin.url, &mirrored).to_owned()];
        for url in std::iter::once(pin.url).chain(mirrors.iter().map(String::as_str)) {
            if !urls.iter().any(|s| s == url) { urls.push(url.to_owned()); }
        }
        Self { xet: None, urls, active: AtomicUsize::new(0) }
    }

    fn current(&self) -> (usize, &str) {
        let index = self.active.load(Ordering::Acquire);
        (index, &self.urls[index])
    }

    fn advance(&self, index: usize, error: &DlError) -> bool {
        if index + 1 == self.urls.len() || !matches!(error.code, "network" | "http_status") {
            return false;
        }
        if self.active.compare_exchange(index, index + 1, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            tracing::info!("Retrying pinned transfer at next source");
        }
        true
    }
}

/// Moving to another signed location is bounded by the monotone source cursor,
/// not by the remaining retries at the final location. Do not wait after exhaustion.
fn retry_at_source(attempts: &mut u32, stop: &dyn Fn() -> bool) -> Result<(), DlError> {
    *attempts += 1;
    if *attempts < RETRIES {
        sleep_or_stop(Duration::from_millis(500 << (*attempts - 1).min(7)), stop)?;
    }
    Ok(())
}

/// Один GET со слотом из общего бюджета. 429/5xx — не ошибка, а очередь: ждём, сколько попросил сервер, не
/// тратя попыток; слот на время ожидания отпускается. Вернувшийся слот держать до конца чтения тела.
fn send(agent: &ureq::Agent, url: &str, range: Option<(u64, u64)>, stop: &dyn Fn() -> bool,
) -> Result<(Resp, SlotGuard), DlError> {
    if retired_source(url) {
        return Err(DlError::new("invalid_installation", "retired engine source"));
    }
    let mut waited = 0u64;
    loop {
        wait_for_server(stop)?;
        let slot = acquire_slot(stop)?;
        if stop() { return Err(cancelled()); }
        let mut req = agent.get(url);
        if let Some(key) = hf_transfer::key(url) { req = req.header("Authorization", format!("Bearer {key}")); }
        if let Some((a, b)) = range {
            // Заглохшее соединение (Xet под нагрузкой) иначе висит вечно: кусок — не дольше 10 минут, потом повтор.
            req = req
                .header("Range", &format!("bytes={a}-{b}"))
                .config()
                .timeout_recv_body(Some(Duration::from_secs(600)))
                .build();
        }
        #[cfg(test)]
        let injected = TEST_TRANSPORT.with(|slot| slot.borrow().as_ref().map(|send| send(url, range)));
        #[cfg(not(test))]
        let injected: Option<Result<Resp, DlError>> = None;
        let resp = match injected {
            Some(result) => result?,
            None => req.call().map_err(|e| DlError::new("network", format!("{url}: {e}")))?,
        };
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
fn probe(agent: &ureq::Agent, sources: &DownloadSources, stop: &dyn Fn() -> bool) -> Result<(u64, bool), DlError> {
    let mut last = String::new();
    let mut attempts = 0;
    while attempts < RETRIES {
        let (index, url) = sources.current();
        match probe_once(agent, url, stop) {
            Ok(v) => return Ok(v),
            Err(e) if sources.advance(index, &e) => { last = e.detail; continue; }
            Err(e) if e.code != "network" => return Err(e),
            Err(e) => last = e.detail,
        }
        retry_at_source(&mut attempts, stop)?;
    }
    Err(DlError::new("network", t!("setup-start-failed", url = sources.current().1.to_string(), retries = RETRIES, error = last.clone()),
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
            check_response(&resp, total, Some((0, 0)))?;
            return Ok((total, true));
        }
        return Err(DlError::new("invalid_range", "Missing range size"));
    }
    if status != 200 {
        return Err(DlError::new("http_status", t!("setup-http-status", url = url.to_string(), status = status),
        ));
    }
    Ok((header_num("content-length", false), false))
}

fn check_response(resp: &Resp, total: u64, range: Option<(u64, u64)>) -> Result<(), DlError> {
    let headers = resp.headers();
    let expected = range.map(|(a, b)| format!("bytes {a}-{b}/{total}"));
    let len = range.map_or(total, |(a, b)| b - a + 1);
    if resp.status().as_u16() != if range.is_some() { 206 } else { 200 }
        || headers.get_all("content-range").iter().count() != usize::from(range.is_some())
        || header_str(headers, "content-range") != expected.as_deref()
        || headers.get_all("content-length").iter().any(|v| v.to_str().ok().and_then(|s| s.parse().ok()) != Some(len)) {
        return Err(DlError::new("invalid_range", format!("Unexpected download response: {}", resp.status())));
    }
    Ok(())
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

/// Один непрерывный пропуск Xet или блок HTTP. Смещения включают обе границы.
#[allow(clippy::too_many_arguments)]
fn download_range(
    agent: &ureq::Agent, pin: &FileSpec, sources: &DownloadSources, file: &Arc<File>,
    start: u64, end: u64, downloaded: &Arc<AtomicU64>, abort: &Arc<AtomicBool>, done: &Arc<Mutex<File>>,
) -> Result<(), DlError> {
    let mut offset = start;
    if let Some(xet) = &sources.xet {
        // One SDK stream per contiguous hole. CHUNK is a durable journal boundary,
        // not a network request. CAS concurrency and retries belong to hf-xet.
        let stop = || abort.load(Ordering::Relaxed);
        let _slot = acquire_slot(&stop)?;
        let mut writer = Checkpoints::new(pin, file, done, downloaded, start);
        let result = xet.read(start..end+1, &stop, |bytes| writer.push(bytes));
        match result {
            Ok(()) if writer.committed == end + 1 => return Ok(()),
            Err(e) if e.code != "network" => return Err(e),
            _ => {
                offset = writer.committed;
                downloaded.fetch_sub(writer.pos - offset, Ordering::Relaxed);
                tracing::warn!("Xet stream interrupted; resuming via pinned HTTP ranges");
            }
        }
    }
    while offset <= end {
        let last = end.min(offset.saturating_add(CHUNK - 1));
        http_range(agent, pin, sources, file, offset, last, downloaded, abort, done)?;
        offset = last + 1;
    }
    Ok(())
}

struct Checkpoints<'a> {
    pin: &'a FileSpec,
    file: &'a File,
    done: &'a Mutex<File>,
    downloaded: &'a AtomicU64,
    committed: u64,
    pos: u64,
    hash: sha2::Sha256,
}

impl<'a> Checkpoints<'a> {
    fn new(pin: &'a FileSpec, file: &'a File, done: &'a Mutex<File>, downloaded: &'a AtomicU64, start: u64) -> Self {
        Self { pin, file, done, downloaded, committed: start, pos: start, hash: Default::default() }
    }

    fn push(&mut self, mut bytes: &[u8]) -> Result<(), DlError> {
        use sha2::Digest;
        while !bytes.is_empty() {
            let boundary = self.pin.size.min(self.committed.saturating_add(CHUNK));
            let count = bytes.len().min((boundary - self.pos) as usize);
            let n = write_at(self.file, &bytes[..count], self.pos).map_err(installation::io_error)?;
            if n == 0 { return Err(DlError::new("io", "short write")); }
            self.hash.update(&bytes[..n]);
            self.pos += n as u64;
            self.downloaded.fetch_add(n as u64, Ordering::Relaxed);
            bytes = &bytes[n..];
            if self.pos == boundary {
                self.file.sync_data().map_err(installation::io_error)?;
                let hash = self.hash.finalize_reset().into();
                verified_parts::append(&mut lock(self.done), self.pin, self.committed, &hash)?;
                self.committed = boundary;
            }
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn http_range(
    agent: &ureq::Agent,
    pin: &FileSpec,
    sources: &DownloadSources,
    file: &Arc<File>,
    start: u64,
    end: u64,
    downloaded: &Arc<AtomicU64>,
    abort: &Arc<AtomicBool>,
    done: &Arc<Mutex<File>>,
) -> Result<(), DlError> {
    let stop = || abort.load(Ordering::Relaxed);
    let want = end - start + 1;
    let mut last = String::new();
    let mut attempts = 0;
    while attempts < RETRIES {
        if stop() {
            return Err(cancelled());
        }
        let mut got = 0u64;
        let (index, source) = sources.current();
        let res = download_range_once(agent, source, file, pin.size, start, end, downloaded, &stop, &mut got);
        match res {
            Ok(hash) if got == want => {
                // Сначала данные чанка на диск, потом отметка в манифесте: иначе при потере питания манифест
                // опередил бы данные, и докачка пропустила бы дыру.
                file.sync_data().map_err(installation::io_error)?;
                let mut m = lock(done);
                verified_parts::append(&mut m, pin, start, &hash)
                    .map_err(|e| DlError::new("io", t!("setup-chunk-manifest", error = e.to_string())))?;
                return Ok(());
            }
            Ok(_) => {
                downloaded.fetch_sub(got, Ordering::Relaxed);
                let e = DlError::new("network", t!("setup-range-incomplete", got = got, want = want));
                if sources.advance(index, &e) { last = e.detail; continue; }
                last = e.detail;
            }
            Err(e) => {
                downloaded.fetch_sub(got, Ordering::Relaxed);
                if sources.advance(index, &e) { last = e.detail; continue; }
                if e.code != "network" { return Err(e); }
                last = e.detail;
            }
        }
        retry_at_source(&mut attempts, &stop)?;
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
    total: u64,
    start: u64,
    end: u64,
    downloaded: &Arc<AtomicU64>,
    stop: &dyn Fn() -> bool,
    got: &mut u64,
) -> Result<[u8; 32], DlError> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let (resp, _slot) = send(agent, url, Some((start, end)), stop)?;
    if matches!(resp.status().as_u16(), 404 | 410) {
        return Err(DlError::new("http_status", t!("setup-range-status", start = start, end = end, status = resp.status().as_u16())));
    }
    check_response(&resp, total, Some((start, end)))?;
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
        if n as u64 > end + 1 - offset {
            return Err(DlError::new("invalid_range", "Oversized range"));
        }
        hash.update(&buf[..n]);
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
    Ok(hash.finalize().into())
}

/// Скачать файл целиком одним потоком (сервер без Range): каждая попытка начинает файл заново.
fn download_whole(
    agent: &ureq::Agent,
    sources: &DownloadSources,
    total: u64,
    dest: &Path,
    downloaded: &Arc<AtomicU64>,
    abort: &Arc<AtomicBool>,
) -> Result<(), DlError> {
    use std::io::Write;
    let stop = || abort.load(Ordering::Relaxed);
    let mut last = String::new();
    let mut attempts = 0;
    while attempts < RETRIES {
        let (index, url) = sources.current();
        let mut got = 0u64;
        let res = (|| -> Result<(), DlError> {
            let (resp, _slot) = send(agent, url, None, &stop)?;
            let status = resp.status().as_u16();
            if !(200..300).contains(&status) {
                return Err(DlError::new("http_status", t!("setup-http-status", url = url.to_string(), status = status),
                ));
            }
            check_response(&resp, total, None)?;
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
                if n as u64 > total - got { return Err(DlError::new("size_mismatch", "Oversized body")); }
                file.write_all(&buf[..n]).map_err(|e| DlError::new("io", t!("setup-write", error = e.to_string())))?;
                got += n as u64;
                downloaded.fetch_add(n as u64, Ordering::Relaxed);
            }
            if got != total { return Err(DlError::new("network", "Incomplete body")); }
            file.sync_data().map_err(installation::io_error)
        })();
        match res {
            Ok(()) => return Ok(()),
            Err(e) => {
                downloaded.fetch_sub(got.min(downloaded.load(Ordering::Relaxed)), Ordering::Relaxed,
                );
                if sources.advance(index, &e) { last = e.detail; continue; }
                if e.code != "network" {
                    return Err(e);
                }
                last = e.detail;
            }
        }
        retry_at_source(&mut attempts, &stop)?;
    }
    Err(DlError::new("network", t!("setup-download-failed", url = sources.current().1.to_string(), retries = RETRIES, error = last.clone()),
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
    for path in [part, &done_manifest_path(part)] {
        if let Err(e) = std::fs::remove_file(path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("cannot remove {}: {e}", path.display());
            }
        }
    }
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

fn verify_download(f: &FileSpec, part: &Path, cancel: &dyn Fn() -> bool, progress: &ProgressCb, checked: u64, check_total: u64,
) -> Result<(), DlError> {
    #[cfg(windows)]
    if drama_windows::is_library(f) {
        return drama_windows::verify(f, part, cancel, &|n| {
            verify_progress(progress, f, checked.saturating_add(n), check_total);
        });
    }
    let size = std::fs::metadata(part).map_err(installation::io_error)?.len();
    if size != f.size {
        return Err(DlError::new(
            "size_mismatch",
            t!("setup-size-mismatch", file = f.dest_rel, got = size, want = f.size),
        ));
    }
    let hashed = |n: u64| verify_progress(progress, f, checked.saturating_add(n), check_total);
    let hash = sha256_file_with(part, cancel, &hashed).map_err(|e| DlError::new("io", t!("common-read", path = part.display().to_string(), error = e.to_string())))?;
    let Some(hash) = hash else { return Err(cancelled());
    };
    if hash != f.sha256 {
        return Err(DlError::new(
            "hash_mismatch",
            t!("setup-hash-mismatch", file = f.dest_rel, got = hash.clone(), want = f.sha256),
        ));
    }
    Ok(())
}

/// An archive unpacked over its earlier version leaves that version's files the new one does not have (a library
/// renamed between releases): the files the earlier install record lists and the new unpacking did not write are
/// removed, once the new ones are in place. Only the record's own files; what lies in the folder beside them stays.
#[cfg(test)]
fn remove_left_behind(repo_root: &Path, before: Option<ArchiveRecord>, written: &[PathBuf]) {
    let Some(before) = before else { return };
    for old in installation::obsolete(&Roots::resolve(repo_root), &before, written, written, &Default::default(), &Default::default(), &|| false).unwrap() {
        match std::fs::remove_file(&old) {
            Ok(()) => tracing::info!("removed {}: the earlier version's file the update no longer has", old.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::error!("[ERROR] the earlier version's file {} is left: {e}", old.display()),
        }
    }
}

/// Whether an earlier version of the component is on disk: an archive of it recorded with another checksum than the
pub fn has_earlier_version(repo_root: &Path, c: &Component) -> bool {
    earlier_in(&Roots::resolve(repo_root), c)
}

pub fn has_earlier_version_at(data: &Path, models: &Path, c: &Component) -> bool {
    earlier_in(&Roots::new(data, models), c)
}

fn earlier_in(roots: &Roots, c: &Component) -> bool {
    c.files.iter().any(|f| f.extract != Extract::None && match installation::receipt(roots, f) {
        Ok(Some(r)) => r.record.sha256 != f.sha256,
        Ok(None) => false,
        Err(e) => {
            tracing::warn!("{}: {e}", f.dest_rel);
            false
        }
    }) || c.markers.iter().any(|m| roots.checked_target(m.rel).is_ok_and(|p| p.is_file()))
}

pub fn update_reason(_id: &str) -> String {
    t!("update-reason-newer")
}

/// `completed` runs after verification while the selected components are still claimed.
pub fn fetch_components<T>(
    repo_root: &Path,
    ids: &[String],
    cancel: &dyn Fn() -> bool,
    progress: &ProgressCb,
    completed: impl FnOnce(&[&Component]) -> T,
) -> Result<T, DlError> {
    let roots = Roots::resolve(repo_root);
    let plan = TransferPlan::full(&roots.data, &roots.models, manifest(), ids)?;
    fetch_plan(&plan, cancel, progress, || Ok((None, ())), || Ok(()), completed)
}

struct Planned {
    ci: usize,
    f: &'static FileSpec,
    part: PathBuf,
}

fn download_parts(roots: &Roots, selected: &[&Component], planned: &[&Planned], mirrors: &PackageMirrors,
    cancel: &dyn Fn() -> bool, progress: &ProgressCb) -> Result<(), DlError> {
    progress(json!({ "msg": t!("setup-downloading"), "stage": "download", "phase": "download", "downloaded": 0, "total": 0 }));
    if cancel() {
        return Err(cancelled());
    }
    let agent = dl_agent()?;

    // Чанки всех файлов в ОДНУ очередь; счётчик прогресса — на КАЖДЫЙ компонент (comp_done[ci]).
    enum Task {
        // done — манифест завершённых чанков (дозапись offset при успехе) для РЕЗЮМА при следующем запуске.
        Range { file: Arc<File>, pin: &'static FileSpec, sources: Arc<DownloadSources>,
            start: u64, end: u64, ci: usize, done: Arc<Mutex<File>>,
        },
        Whole { pin: &'static FileSpec, sources: Arc<DownloadSources>, dest: PathBuf, ci: usize,
        },
    }
    let ncomp = selected.len();
    let comp_done: Vec<Arc<AtomicU64>> = (0..ncomp).map(|_| Arc::new(AtomicU64::new(0))).collect();
    let mut comp_total = vec![0u64; ncomp];
    let mut tasks: Vec<Task> = Vec::new();
    let mut open_files: Vec<Arc<File>> = Vec::new(); // держим хендлы живыми до конца пула
    for p in planned {
        if cancel() {
            return Err(cancelled());
        }
        let base = roots.cache_base(p.f);
        installation::regular_below(&base, &p.part)?;
        installation::regular_below(&base, &done_manifest_path(&p.part))?;
        if let Some(parent) = p.part.parent() {
            std::fs::create_dir_all(parent).map_err(|e| DlError::new("io", t!("setup-create", path = parent.display().to_string(), error = e.to_string())))?;
        }
        let mut sources = DownloadSources::new(p.f, mirrors.get(p.f.dest_rel).map(Vec::as_slice).unwrap_or_default());
        sources.xet = match hf_transfer::connect(sources.current().1, p.f.size) {
            Ok(transfer) => transfer,
            Err(e) if e.code == "network" => {
                tracing::warn!("Xet handshake unavailable; probing HTTP for the pinned file");
                None
            }
            Err(e) => return Err(e.at_download(p.f)),
        };
        let sources = Arc::new(sources);
        let (total, ranged) = if sources.xet.is_some() { (p.f.size, true) } else { probe(&agent, &sources, cancel).map_err(|e| e.at_download(p.f))? };
        if total != 0 && total != p.f.size {
            return Err(DlError::new(
                "size_mismatch",
                t!("setup-source-changed", url = p.f.url, got = total, want = p.f.size),
            ).at_download(p.f));
        }
        comp_total[p.ci] = comp_total[p.ci].saturating_add(p.f.size);
        if !(ranged && total > 0) {
            tasks.push(Task::Whole { pin: p.f, sources, dest: p.part.clone(), ci: p.ci,
            });
            continue;
        }
        // Докачка: .part нужного размера и манифест рядом -> дочитываем только недостающие чанки.
        let done_path = done_manifest_path(&p.part);
        let resuming = file_len(&p.part) == total && done_path.is_file();
        let completed = if resuming {
            verified_parts::read(&p.part, total, Some(p.f.sha256), cancel)?
        } else {
            if let Err(e) = std::fs::remove_file(&done_path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(e.into());
                }
            }
            Default::default()
        };
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(!resuming)
            .open(&p.part)
            .map_err(|e| DlError::new("io", t!("setup-create", path = p.part.display().to_string(), error = e.to_string())))?;
        // A full-sized .part without a journal denotes a whole-file transfer.
        // Mark ranged downloads before preallocation so a pause (or process
        // exit) cannot make an unwritten file look like a finished download.
        let mut done = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&done_path)
            .map_err(|e| DlError::new("io", t!("setup-manifest-write", path = done_path.display().to_string(), error = e.to_string())))?;
        if !resuming {
            file.set_len(total).map_err(|e| DlError::new("io", format!("set_len {}: {e}", p.part.display())))?;
        }
        let file = Arc::new(file);
        open_files.push(file.clone());
        for (&start, hash) in &completed {
            verified_parts::append(&mut done, p.f, start, hash)?;
        }
        if cancel() { return Err(cancelled()); }
        let done = Arc::new(Mutex::new(done));
        let mut start = 0u64;
        while start < total {
            let end = if sources.xet.is_some() && !completed.contains_key(&start) {
                completed.range(start..).next().map(|(&next, _)| next).unwrap_or(total) - 1
            } else {
                start.saturating_add(CHUNK - 1).min(total - 1)
            };
            if completed.contains_key(&start) {
                comp_done[p.ci].fetch_add(end - start + 1, Ordering::Relaxed);
            } else {
                tasks.push(Task::Range { file: file.clone(), pin: p.f, sources: sources.clone(), start, end, ci: p.ci, done: done.clone(),
                });
            }
            start = end + 1;
        }
    }
    let grand_total = comp_total.iter().copied().fold(0u64, u64::saturating_add);

    // Общая очередь файлов Xet и диапазонов HTTP.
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
            #[cfg(test)]
            let transport = TEST_TRANSPORT.with(|slot| slot.borrow().clone());
            sc.spawn(move || {
                #[cfg(test)]
                TEST_TRANSPORT.with(|slot| *slot.borrow_mut() = transport);
                loop {
                    if abort.load(Ordering::Relaxed) {
                        break;
                    }
                    let Some(task) = lock(&queue).pop_front() else { break;
                    };
                    let res = match &task {
                        Task::Range { file, pin, sources, start, end, ci, done,
                        } => download_range(&agent, pin, sources, file, *start, *end, &comp_done[*ci], &abort, done,
                        ),
                        Task::Whole { pin, sources, dest, ci } => {
                            download_whole(&agent, sources, pin.size, dest, &comp_done[*ci], &abort)
                        }
                    };
                    if let Err(e) = res {
                        if e.code != CANCELLED {
                            abort.store(true, Ordering::Relaxed);
                            let mut slot = lock(&error);
                            if slot.is_none() {
                                let (Task::Range { pin, .. } | Task::Whole { pin, .. }) = task;
                                *slot = Some(e.at_download(pin));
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
            let got = comp_done.iter().map(|a| a.load(Ordering::Relaxed)).fold(0u64, u64::saturating_add);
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
    if abort.load(Ordering::Relaxed) || cancel() {
        return Err(cancelled());
    }
    Ok(())
}

/// A marker naming a program: a file under tools/ without an extension, as Linux and macOS name programs.
#[cfg(any(unix, test))]
fn is_program_marker(rel: &str) -> bool {
    rel.starts_with("tools/") && Path::new(rel).extension().is_none()
}

/// The programs of the components (their markers) are made executable: an archive packed on Windows carries no
/// execute bit, and the program would answer «Permission denied».
#[cfg(all(unix, test))]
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

fn safe_relative(name: &str) -> bool {
    name.split('/').all(|part| {
        let upper = part.to_uppercase();
        let stem = upper.split('.').next().unwrap().trim_end();
        !part.is_empty() && !part.ends_with(['.', ' '])
            && !part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            && !part.chars().any(char::is_control)
            && !matches!(upper.as_str(), ".SPEECH-TXN" | ".SPEECH-OWNED" | ".DOWNLOAD")
            && !matches!(stem, "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$")
            && !((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.chars().count() == 4 && stem.ends_with(char::is_numeric))
            && !(cfg!(windows) && part.contains('~'))
    })
}

fn archive_name(raw: &str, directory: bool) -> Result<&str, String> {
    let name = raw.trim_start_matches("./");
    let name = if directory { name.strip_suffix('/').unwrap_or(name) } else { name };
    if safe_relative(name) || directory && raw == "./" {
        Ok(name)
    } else {
        Err(format!("unsafe archive path: {raw}"))
    }
}

/// Разложить архив по правилу `extract` в каталог `dir`. Символьные ссылки tar (libfoo.so -> libfoo.so.1)
/// ведут на соседний файл: на Linux они ссылками и остаются, на Windows становятся копией цели.
fn extract_archive(archive: &Path, name: &str, extract: Extract, dir: &Path) -> Result<Vec<PathBuf>, String> {
    // The legacy installation can keep local SONAME symlinks. A signed
    // generation is copied through MoveWriter, which accepts only regular,
    // individually digest-verified files. Do not create additional aliases there.
    let generation = name.split('/').any(|p| p == ".speech-incoming");
    extract_package(archive, name, extract, dir, generation)
}

// The five LC_ID_DYLIB install names in chenmozhijin's arm64 v0.1.0.
// Legacy creates sibling links. Signed generations require individually
// hashed regular files instead, including these five loader aliases.
pub const BSR_MACOS_DYLIBS: &[(&str, &str)] = &[
    ("libggml-base.0.15.1.dylib", "libggml-base.0.dylib"),
    ("libggml-blas.0.15.1.dylib", "libggml-blas.0.dylib"),
    ("libggml-cpu.0.15.1.dylib", "libggml-cpu.0.dylib"),
    ("libggml-metal.0.15.1.dylib", "libggml-metal.0.dylib"),
    ("libggml.0.15.1.dylib", "libggml.0.dylib"),
];

fn bsr_macos_path(name: &str) -> bool {
    name == MACOS_BSR_ARCHIVE || ["models/.speech-incoming/", "models/runtime/.speech-incoming/"]
        .iter().any(|prefix| name.strip_prefix(*prefix).and_then(|rel| rel.split_once('/'))
            .is_some_and(|(key, path)| safe_relative(key) && !key.is_empty() && path == MACOS_BSR_ARCHIVE))
}

pub fn is_macos_bsr_archive(sha256: &str, size: u64, destination: &str) -> bool {
    sha256 == MACOS_BSR_SHA256 && size == MACOS_BSR_SIZE && destination == MACOS_BSR_ARCHIVE
}

fn bsr_macos_archive(file: File) -> Result<(Box<dyn Read>, bool), String> {
    use sha2::{Digest, Sha256};
    if file.metadata().map_err(|e| e.to_string())?.len() != MACOS_BSR_SIZE {
        return Ok((Box::new(file), false));
    }
    // Check the same bytes passed to XZ; never reopen the archive or a staged member.
    let mut bytes = Vec::new();
    file.take(MACOS_BSR_SIZE + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 != MACOS_BSR_SIZE {
        return Err("changed macOS BS-Roformer archive".into());
    }
    let hash: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    // Other independently verified releases at this path receive no projections.
    Ok((Box::new(std::io::Cursor::new(bytes)), is_macos_bsr_archive(&hash, MACOS_BSR_SIZE, MACOS_BSR_ARCHIVE)))
}

fn extract_package(
    archive: &Path, name: &str, extract: Extract, dir: &Path, materialize: bool,
) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|e| t!("common-create-dir", path = dir.display().to_string(), error = e.to_string()))?;
    let mut outputs = installation::Names::default();
    let mut entries = installation::Names::default();
    let mut placed = std::collections::HashMap::new();
    let mut place = |raw: &str, directory: bool| -> Result<Option<PathBuf>, String> {
        let entry = archive_name(raw, directory)?;
        if !entry.is_empty() {
            entries.reserve(Path::new(entry), directory)?;
        }
        if directory {
            return Ok(None);
        }
        let leaf = leaf_of(entry);
        let rel = match extract {
            Extract::Flat => leaf,
            Extract::Pick if FFMPEG_PICK.iter().any(|w| w.eq_ignore_ascii_case(leaf)) => leaf,
            Extract::Tree => entry,
            Extract::Libs if is_shared_library(leaf) && !entry.split('/').any(|p| p.eq_ignore_ascii_case("stubs")) => leaf,
            _ => return Ok(None),
        };
        outputs.reserve(Path::new(rel), false)?;
        let out = dir.join(rel);
        placed.insert(entry.to_owned(), out.clone());
        Ok(Some(out))
    };
    let mut written = Vec::new();
    let mut links = std::collections::HashMap::new();
    let mut link = |raw: &str, out: PathBuf, target: &str, hard: bool| -> Result<(), String> {
        let entry = archive_name(raw, false)?;
        let target = archive_name(target, false)?;
        let parent = Path::new(entry).parent().unwrap();
        let sibling = if hard && Path::new(target).parent() == Some(parent) {
            target.to_string()
        } else if !target.contains('/') {
            parent.join(target).to_string_lossy().replace('\\', "/")
        } else {
            return Err(format!("non-local archive link: {raw} -> {target}"));
        };
        links.insert(out, sibling);
        Ok(())
    };
    let format = archive_format(name);
    let file = std::fs::File::open(archive).map_err(|e| t!("setup-open", path = archive.display().to_string(), error = e.to_string()))?;
    match format {
        ArchiveFormat::Zip => {
            let mut zip = zip::ZipArchive::new(file).map_err(|e| t!("setup-not-zip", error = e.to_string()))?;
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i).map_err(|e| t!("setup-zip-entry", error = e.to_string()))?;
                let entry_name = entry.name().map_err(|e| t!("setup-zip-entry", error = e.to_string()))?.replace('\\', "/");
                let Some(out) = place(&entry_name, entry.is_dir())? else { continue };
                let mode = entry.unix_mode();
                if mode.is_some_and(|m| m & 0o170000 == 0o120000) {
                    let mut target = String::new();
                    entry.read_to_string(&mut target).map_err(|e| e.to_string())?;
                    link(&entry_name, out, &target, false)?;
                    continue;
                }
                ensure_space(dir, entry.size()).map_err(|e| e.detail)?;
                write_entry(&mut entry, &out, mode)?;
                written.push(out);
            }
        }
        ArchiveFormat::TarGz | ArchiveFormat::TarXz => {
            let mut bsr_macos = false;
            let reader: Box<dyn Read> = if materialize && extract == Extract::Flat && bsr_macos_path(name) {
                let (source, known) = bsr_macos_archive(file)?;
                bsr_macos = known;
                Box::new(lzma_rust2::XzReader::new(std::io::BufReader::new(source), true))
            } else if format == ArchiveFormat::TarGz {
                Box::new(flate2::read::GzDecoder::new(std::io::BufReader::new(file)))
            } else {
                Box::new(lzma_rust2::XzReader::new(std::io::BufReader::new(file), true))
            };
            let mut tar = tar::Archive::new(reader);
            let entries = tar.entries().map_err(|e| t!("setup-zip-entry", error = e.to_string()))?;
            for entry in entries {
                let mut entry = entry.map_err(|e| t!("setup-zip-entry", error = e.to_string()))?;
                let kind = entry.header().entry_type();
                let entry_name = std::str::from_utf8(&entry.path_bytes()).map_err(|e| e.to_string())?.replace('\\', "/");
                if !(kind.is_file() || kind.is_symlink() || kind.is_hard_link() || kind.is_dir()) {
                    return Err(format!("unsupported archive entry: {entry_name}"));
                }
                let Some(out) = place(&entry_name, kind.is_dir())? else { continue };
                if kind.is_symlink() || kind.is_hard_link() {
                    let target = entry.link_name_bytes().ok_or_else(|| format!("missing target: {entry_name}"))?;
                    link(&entry_name, out, std::str::from_utf8(&target).map_err(|e| e.to_string())?, kind.is_hard_link())?;
                    continue;
                }
                let mode = Some(entry.header().mode().map_err(|e| e.to_string())?);
                ensure_space(dir, entry.size()).map_err(|e| e.detail)?;
                let alias = bsr_macos.then(|| BSR_MACOS_DYLIBS.iter().find(|&&(source, _)| entry_name == source)).flatten();
                if let Some(&(_, alias)) = alias {
                    let mut bytes = Vec::new();
                    entry.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
                    let alias = dir.join(alias);
                    ensure_space(dir, 2 * bytes.len() as u64).map_err(|e| e.detail)?;
                    write_entry(&mut bytes.as_slice(), &out, mode)?;
                    write_entry(&mut bytes.as_slice(), &alias, mode)?;
                    written.push(alias);
                } else {
                    write_entry(&mut entry, &out, mode)?;
                }
                written.push(out);
            }
        }
    }
    // В журнале ссылка должна вести непосредственно на обычный файл той же транзакции.
    for out in links.keys() {
        let mut source = out;
        let mut visited = std::collections::HashSet::new();
        while let Some(target) = links.get(source) {
            if !visited.insert(source) {
                return Err(format!("cyclic archive link: {}", out.display()));
            }
            source = placed.get(target).ok_or_else(|| format!("missing archive member: {target}"))?;
        }
        #[cfg(unix)]
        if !materialize {
            std::os::unix::fs::symlink(source.file_name().unwrap(), out)
                .map_err(|e| t!("setup-finalize", path = out.display().to_string(), error = e.to_string()))?;
            written.push(out.clone());
            continue;
        }
        ensure_space(dir, std::fs::metadata(source).map_err(|e| e.to_string())?.len()).map_err(|e| e.detail)?;
        std::fs::copy(source, out).map_err(|e| t!("setup-finalize", path = out.display().to_string(), error = e.to_string()))?;
        written.push(out.clone());
    }
    #[cfg(not(unix))]
    let _ = materialize;
    #[cfg(unix)]
    if !materialize && matches!(extract, Extract::Flat | Extract::Libs) {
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
        let target = if path.is_symlink() { std::fs::read_link(path).map_err(|e| e.to_string())? } else { PathBuf::from(name) };
        std::os::unix::fs::symlink(target, &link).map_err(|e| t!("setup-finalize", path = link.display().to_string(), error = e.to_string()))?;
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

fn write_entry(entry: &mut impl Read, out: &Path, mode: Option<u32>) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| t!("common-create-dir", path = parent.display().to_string(), error = e.to_string()))?;
    }
    {
        let mut fout = File::create_new(out).map_err(|e| t!("setup-create", path = out.display().to_string(), error = e.to_string()))?;
        std::io::copy(entry, &mut fout).map_err(|e| t!("setup-unpack", path = out.display().to_string(), error = e.to_string()))?;
    }
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(out, std::fs::Permissions::from_mode(mode & 0o777)).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}
