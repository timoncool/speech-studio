use std::collections::BTreeSet;
use std::cell::RefCell;
use std::rc::Rc;
use std::io::{self, Read, Seek, SeekFrom, Write};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

const CHUNK: usize = 32 * 1024;

pub(crate) fn private_stage(parent: Option<&std::path::Path>) -> Result<tempfile::TempDir, String> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".speech-import-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    match parent {
        Some(parent) => builder.tempdir_in(parent),
        None => builder.tempdir(),
    }.map_err(|e| e.to_string())
}

#[cfg(test)]
thread_local! {
    static INJECTED_FAILURES: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn inject_failure(point: &'static str) {
    INJECTED_FAILURES.with(|failures| failures.borrow_mut().push(point));
}

#[cfg(test)]
pub(crate) fn failpoint(point: &'static str) -> Result<(), String> {
    INJECTED_FAILURES.with(|failures| {
        let mut failures = failures.borrow_mut();
        if let Some(index) = failures.iter().position(|value| *value == point) {
            failures.remove(index);
            return Err(format!("injected failure: {point}"));
        }
        Ok(())
    })
}
// zip retains the full central index, including per-entry comments and extras.
// A package path has at most two 255 UTF-16 unit components plus a slash.
const MAX_PATH_BYTES: usize = 2 * 255 * 3 + 1;
const MAX_DIRECTORY: u64 = 16 << 20;
// Key replay and transaction receipts still need a whole transcript/card. Bound
// the expanded input per sidecar, never the combined size of the collection.
const TEXT_BYTES: u64 = 16 << 20;
const TIMING_BYTES: u64 = 32 << 20;

pub(crate) fn check_sidecar(path: &str, size: u64, padding_only: bool) -> Result<(), String> {
    let lower = path.to_ascii_lowercase();
    let limit = if lower.ends_with(".words.json") {
        TIMING_BYTES
    } else if lower.ends_with(".txt") || lower.ends_with(".json") {
        TEXT_BYTES
    } else {
        return Ok(());
    };
    if size > limit || (padding_only && size > 8 << 20) {
        return Err(format!("{path}: voice metadata too large"));
    }
    Ok(())
}

pub(crate) fn digest_hex(hash: Sha256) -> String {
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

struct Bounded<R>(Rc<RefCell<R>>, Rc<std::cell::Cell<Option<u64>>>, u64, u64);

impl<R: Read + Seek> Read for Bounded<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(CHUNK);
        let Some(left) = self.1.get() else {
            return self.0.borrow_mut().read(&mut buf[..len]);
        };
        if left == 0 && len != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "ZIP index read limit exceeded"));
        }
        let mut reader = self.0.borrow_mut();
        let position = reader.stream_position()?;
        let n = reader.read(&mut buf[..len.min(left as usize)])?;
        // During index discovery the decoder must not fall back to a ZIP64
        // locator embedded in payload bytes. Local headers are read afterwards.
        let prefix = self.2.saturating_sub(position).min(n as u64) as usize;
        buf[..prefix].fill(0);
        // Archive comments are not part of the package. Hide any alternative
        // end records there from the decoder's backwards search.
        let suffix = self.3.saturating_sub(position).min(n as u64) as usize;
        buf[suffix..n].fill(0);
        self.1.set(Some(left - n as u64));
        Ok(n)
    }
}

impl<R: Seek> Seek for Bounded<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.borrow_mut().seek(pos)
    }
}

pub(crate) fn portable_key(name: &str) -> String {
    name.nfc().collect::<String>().to_uppercase().nfc().collect()
}

pub(crate) fn portable_keys(name: &str) -> [String; 3] {
    let lower: String = name.nfc().collect::<String>().to_lowercase().nfc().collect();
    // Capital sharp S first lowers to ß, whose uppercase expansion is SS.
    [portable_key(name), portable_key(&lower), lower]
}

pub(crate) fn ambiguous_slots<'a>(stems: impl Iterator<Item = &'a str> + Clone) -> BTreeSet<String> {
    let aliases: BTreeSet<_> = stems.clone().flat_map(portable_keys).collect();
    let reserved: BTreeSet<_> = super::library::AUDIO_EXTS.into_iter().chain(["words"]).flat_map(portable_keys).collect();
    let mut ambiguous = BTreeSet::new();
    for stem in stems {
        if let Some((base, suffix)) = stem.rsplit_once('.') {
            if portable_keys(suffix).iter().any(|key| reserved.contains(key))
                && portable_keys(base).iter().any(|key| aliases.contains(key)) {
                ambiguous.extend(portable_keys(base));
                ambiguous.extend(portable_keys(stem));
            }
        }
    }
    ambiguous
}

pub(crate) fn safe_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n));
    !device && !name.is_empty() && !name.starts_with('.') && !name.ends_with([' ', '.'])
        && !name.chars().any(|c| c.is_control() || "/\\<>:\"|?*".contains(c))
        && !stem.rsplit_once('~').is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && name.encode_utf16().count() <= 255
}

pub(crate) struct CheckedZip<R> {
    archive: zip::ZipArchive<Bounded<R>>,
    names: BTreeSet<String>,
    buffer: Vec<u8>,
}

// zip reserves its index before reading any entries. Prove that each slot
// corresponds to a real central header without allocating from the count.
fn walk_directory(raw: &mut (impl Read + Seek), mut at: u64, size: u64, end: u64, count: u64) -> io::Result<()> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "inconsistent ZIP central directory");
    if at.checked_add(size) != Some(end) || count > size / 46 || size > MAX_DIRECTORY {
        return Err(invalid());
    }
    let mut header = [0; 46];
    let mut name = [0; MAX_PATH_BYTES];
    for _ in 0..count {
        if end - at < 46 {
            return Err(invalid());
        }
        raw.seek(SeekFrom::Start(at))?;
        raw.read_exact(&mut header)?;
        if &header[..4] != b"PK\x01\x02" {
            return Err(invalid());
        }
        let short = |i: usize| u16::from_le_bytes([header[i], header[i+1]]) as u64;
        let step = 46 + short(28) + short(30) + short(32);
        at = at.checked_add(step).filter(|next| *next <= end).ok_or_else(invalid)?;
        let len = short(28) as usize;
        if len == 0 || len > name.len() || short(30) > 4096 || short(32) > 4096 {
            return Err(invalid());
        }
        raw.read_exact(&mut name[..len])?;
        let path = std::str::from_utf8(&name[..len]).map_err(|_| invalid())?;
        if path.split('/').count() > 2 || !path.split('/').all(safe_name) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, t!("speechproj-bad-path", path = path.to_owned())));
        }
    }
    if at != end {
        return Err(invalid());
    }
    Ok(())
}

// Only the terminal end record describes this package. Earlier signatures
// may belong to a stored archive, an entry comment or a ZIP64 extension.
fn preflight(raw: &mut (impl Read + Seek), length: u64) -> io::Result<(u64, u64)> {
    let start = length.saturating_sub(65536 + 256);
    raw.seek(SeekFrom::Start(start))?;
    let mut tail = vec![0; (length - start) as usize];
    raw.read_exact(&mut tail)?;
    let mut directory = None;
    let mut rejected = None;
    for (index, end) in tail.windows(22).enumerate().rev() {
        if &end[..4] != b"PK\x05\x06" {
            continue;
        }
        let position = start + index as u64;
        let short = |i: usize| u16::from_le_bytes([end[i], end[i+1]]) as u64;
        let terminal = index + 22 + short(20) as usize == tail.len();
        if !terminal {
            continue;
        }
        if index >= 20 && &tail[index-20..index-16] == b"PK\x06\x07" {
            let offset = u64::from_le_bytes(tail[index-12..index-4].try_into().unwrap());
            let distance = (position - 20).saturating_sub(offset);
            if distance >= 56 {
                raw.seek(SeekFrom::Start(offset))?;
                let mut header = [0; 56];
                raw.read_exact(&mut header)?;
                let field = |i: usize| u64::from_le_bytes(header[i..i+8].try_into().unwrap());
                if &header[..4] == b"PK\x06\x06" && field(4) == distance - 12 {
                    if distance > 56 + CHUNK as u64 {
                        rejected = Some(io::Error::new(io::ErrorKind::InvalidData, "ZIP64 metadata too large"));
                        continue;
                    }
                    if let Err(e) = walk_directory(raw, field(48), field(40), offset, field(32))
                        .and_then(|_| check_directory_end(raw, field(48), offset, field(32), length)) {
                        if !matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput) { return Err(e); }
                        rejected = Some(e);
                        continue;
                    }
                    directory = Some((field(48), position + 22));
                    break;
                }
            }
        }
        let long = |i: usize| u32::from_le_bytes(end[i..i+4].try_into().unwrap()) as u64;
        if long(16) + long(12) != position || short(8) != short(10) {
            continue;
        }
        if let Err(e) = walk_directory(raw, long(16), long(12), position, short(10))
            .and_then(|_| check_directory_end(raw, long(16), position, short(10), length)) {
            if !matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput) { return Err(e); }
            rejected = Some(e);
            continue;
        }
        directory = Some((long(16), position + 22));
        break;
    }
    raw.rewind()?;
    directory.ok_or_else(|| rejected.unwrap_or_else(|| io::Error::new(io::ErrorKind::InvalidData, t!("speechproj-not-a-package"))))
}

// zip indexes only the advertised count. The next byte after the last variable-length
// header must start the end records, not an unindexed central header.
fn check_directory_end(
    raw: &mut (impl Read + Seek), start: u64, end: u64, count: u64, length: u64,
) -> io::Result<()> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "inconsistent ZIP central directory");
    let size = end.checked_sub(start).ok_or_else(invalid)?;
    raw.seek(SeekFrom::Start(end))?;
    let mut record = [0; 56];
    raw.read_exact(&mut record[..22])?;
    let zip64 = &record[..4] == b"PK\x06\x06";
    if zip64 {
        raw.read_exact(&mut record[22..])?;
        let field = |i: usize| u64::from_le_bytes(record[i..i+8].try_into().unwrap());
        let extra = field(4).checked_sub(44).ok_or_else(invalid)?;
        if field(24) != count || field(32) != count || field(40) != size || field(48) != start {
            return Err(invalid());
        }
        raw.seek(SeekFrom::Current(extra.try_into().map_err(|_| invalid())?))?;
        raw.read_exact(&mut record[..20])?;
        if &record[..4] != b"PK\x06\x07" || u64::from_le_bytes(record[8..16].try_into().unwrap()) != end {
            return Err(invalid());
        }
        raw.read_exact(&mut record[..22])?;
    }
    let short = |i: usize| u16::from_le_bytes([record[i], record[i+1]]) as u64;
    let long = |i: usize| u32::from_le_bytes(record[i..i+4].try_into().unwrap()) as u64;
    let agrees = |value, actual, sentinel| value == actual || (zip64 && value == sentinel);
    if &record[..4] != b"PK\x05\x06" || !agrees(short(8), count, u16::MAX as u64)
        || !agrees(short(10), count, u16::MAX as u64) || !agrees(long(12), size, u32::MAX as u64)
        || !agrees(long(16), start, u32::MAX as u64)
        || raw.stream_position()?.checked_add(short(20)) != Some(length) {
        return Err(invalid());
    }
    Ok(())
}

impl<R: Read + Seek> CheckedZip<R> {
    pub(crate) fn new(reader: R) -> Result<Self, String> {
        Self::open(reader, false)
    }

    pub(crate) fn package(reader: R) -> Result<Self, String> {
        Self::open(reader, true)
    }

    fn open(mut reader: R, localized: bool) -> Result<Self, String> {
        let length = reader.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        // Charge every candidate against one budget, including repeated
        // directory prefixes reached from end records in the comment.
        let budget = Rc::new(std::cell::Cell::new(Some(2 * MAX_DIRECTORY)));
        let mut raw = Bounded(Rc::new(RefCell::new(reader)), budget.clone(), 0, length);
        let (directory, comment) = preflight(&mut raw, length).map_err(|e| {
            if localized && e.kind() == io::ErrorKind::InvalidData {
                t!("speechproj-not-a-package")
            } else {
                e.to_string()
            }
        })?;
        let config = zip::read::Config { archive_offset: zip::read::ArchiveOffset::Known(0) };
        // The decoder can probe additional ZIP32 candidates in comments. Limit
        // aggregate reads during indexing only, never the streamed payload.
        budget.set(Some(2 * MAX_DIRECTORY));
        let mut archive = zip::ZipArchive::with_config(config, Bounded(raw.0.clone(), budget.clone(), directory, comment))
            .map_err(|e| format!("{}: {e}", t!("speechproj-not-a-package")))?;
        budget.set(None);
        if archive.has_duplicate_names() || archive.offset() != 0 || archive.central_directory_start() != directory {
            return Err(t!("speechproj-not-a-package"));
        }
        archive.validate_header_consistency().map_err(|e| e.to_string())?;
        if archive.has_overlapping_entries().map_err(|e| e.to_string())? {
            return Err(t!("speechproj-not-a-package"));
        }
        let end = archive.central_directory_start();
        let mut directory_end = end;
        let mut names = BTreeSet::new();
        let mut keys = BTreeSet::new();
        let mut total = 0u64;
        let mut buffer = vec![0; CHUNK];
        for index in 0..archive.len() {
            let file = archive.by_index(index).map_err(|e| e.to_string())?;
            let name = file.name().map_err(|e| e.to_string())?.into_owned();
            let identities = portable_keys(&name);
            if !file.is_file() || file.unix_mode().is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000))
                || name.as_bytes() != file.name_raw() || !name.split('/').all(safe_name)
                || identities.iter().any(|key| keys.contains(key)) {
                return Err(t!("speechproj-bad-path", path = name));
            }
            keys.extend(identities);
            if file.data_start().and_then(|start| start.checked_add(file.compressed_size())).is_none_or(|n| n > end) {
                return Err(t!("speechproj-asset-damaged", path = name));
            }
            total = total.checked_add(file.size()).ok_or_else(|| t!("speechproj-asset-damaged", path = name.clone()))?;
            // ZIP Unicode Path can replace even name_raw() before the directory map is built.
            let offsets = [(file.central_header_start(), 46, 28), (file.header_start(), 30, 26)];
            drop(file);
            let position = raw.stream_position().map_err(|e| e.to_string())?;
            for (offset, header, field) in offsets {
                raw.seek(SeekFrom::Start(offset)).and_then(|_| raw.read_exact(&mut buffer[..header]))
                    .map_err(|e| format!("{name}: {e}"))?;
                let len = u16::from_le_bytes([buffer[field], buffer[field + 1]]) as usize;
                if header == 46 {
                    // DOS/NTFS volume label, directory, device or reparse point.
                    let attributes = u32::from_le_bytes(buffer[38..42].try_into().unwrap());
                    if matches!(buffer[5], 0 | 6 | 10 | 14) && attributes & 0x458 != 0 {
                        return Err(t!("speechproj-bad-path", path = name));
                    }
                    let extra = u16::from_le_bytes([buffer[30], buffer[31]]);
                    let comment = u16::from_le_bytes([buffer[32], buffer[33]]);
                    if offset != directory_end {
                        return Err(t!("speechproj-not-a-package"));
                    }
                    directory_end = offset.checked_add(46 + len as u64 + extra as u64 + comment as u64)
                        .ok_or_else(|| t!("speechproj-not-a-package"))?;
                }
                if len != name.len() || len > buffer.len() {
                    return Err(t!("speechproj-bad-path", path = name));
                }
                raw.read_exact(&mut buffer[..len]).map_err(|e| format!("{name}: {e}"))?;
                if &buffer[..len] != name.as_bytes() {
                    return Err(t!("speechproj-bad-path", path = name));
                }
            }
            raw.seek(SeekFrom::Start(position)).map_err(|e| e.to_string())?;
            names.insert(name);
        }
        let position = raw.stream_position().map_err(|e| e.to_string())?;
        check_directory_end(&mut raw, end, directory_end, archive.len() as u64, length).map_err(|e| e.to_string())?;
        raw.seek(SeekFrom::Start(position)).map_err(|e| e.to_string())?;
        Ok(Self { archive, names, buffer })
    }

    pub(crate) fn names(&self) -> &BTreeSet<String> {
        &self.names
    }

    // Resolve doubled sidecars in the original namespace, before sanitizing a
    // dotted stem can change which voice would read the file.
    pub(crate) fn voice_entries(&self) -> Result<Vec<(String, String, String)>, String> {
        use super::library::AUDIO_EXTS;
        let mut audio = BTreeSet::new();
        for path in &self.names {
            let (stem, ext) = path.rsplit_once('.').ok_or_else(|| format!("invalid voice entry: {path}"))?;
            if !safe_name(path) {
                return Err(format!("invalid voice entry: {path}"));
            }
            if AUDIO_EXTS.contains(&ext.to_ascii_lowercase().as_str()) {
                audio.insert(stem);
            }
        }
        if let Some(stem) = ambiguous_slots(audio.iter().copied()).first() {
            return Err(format!("{stem}: ambiguous voice sidecar"));
        }
        let mut aliases = BTreeSet::new();
        let mut originals = BTreeSet::new();
        for &stem in &audio {
            let name = super::library::sanitize(stem);
            if !safe_name(&name) || super::library::check_name(stem)? != stem {
                return Err(format!("invalid voice entry: {stem}"));
            }
            for (identity, seen) in [(name.as_str(), &mut aliases), (stem, &mut originals)] {
                let keys: BTreeSet<_> = portable_keys(identity).into_iter().collect();
                if keys.into_iter().any(|key| !seen.insert(key)) {
                    return Err(format!("ambiguous voice name in archive: {name}"));
                }
            }
        }
        let mut entries = Vec::new();
        for path in &self.names {
            let (mut stem, suffix) = path.rsplit_once('.').unwrap();
            let mut ext = suffix.to_ascii_lowercase();
            if !audio.contains(stem) {
                if let Some((base, inner)) = stem.rsplit_once('.') {
                    if ext == "json" && inner.eq_ignore_ascii_case("words") {
                        stem = base;
                        ext = "words.json".into();
                    } else if ext == "txt" && AUDIO_EXTS.contains(&inner.to_ascii_lowercase().as_str()) {
                        stem = base;
                    }
                }
            }
            if !audio.contains(stem) {
                return Err(format!("{stem}: no audio"));
            }
            entries.push((path.clone(), stem.to_owned(), ext));
        }
        Ok(entries)
    }

    pub(crate) fn copy_voice(&mut self, path: &str, out: impl Write) -> Result<u64, String> {
        let lower = path.to_ascii_lowercase();
        match lower.rsplit_once('.').map(|(_, ext)| ext) {
            Some("json" | "txt") => self.copy_entry(path, out, None, true),
            Some(ext) if super::library::AUDIO_EXTS.contains(&ext) || super::library::PHOTO_EXTS.contains(&ext) => {
                self.copy(path, out, None)
            }
            _ => Err(t!("speechproj-bad-path", path = path.to_owned())),
        }
    }

    pub(crate) fn copy(&mut self, path: &str, out: impl Write, expected: Option<(u64, &str)>) -> Result<u64, String> {
        self.copy_entry(path, out, expected, false)
    }

    fn copy_entry(
        &mut self, path: &str, mut out: impl Write, expected: Option<(u64, &str)>, sidecar: bool,
    ) -> Result<u64, String> {
        let damaged = || t!("speechproj-asset-damaged", path = path.to_owned());
        let mut file = self.archive.by_name(path).map_err(|e| format!("{path}: {e}"))?;
        if sidecar {
            check_sidecar(path, file.size(), false)?;
        }
        let mut padding_only = sidecar;
        if expected.is_some_and(|(size, _)| size != file.size()) {
            return Err(damaged());
        }
        let mut size = 0u64;
        let mut hash = Sha256::new();
        loop {
            let n = file.read(&mut self.buffer).map_err(|e| format!("{path}: {e}"))?;
            if n == 0 {
                break;
            }
            size = size.checked_add(n as u64).ok_or_else(damaged)?;
            if size > file.size() {
                return Err(damaged());
            }
            hash.update(&self.buffer[..n]);
            padding_only = padding_only && self.buffer[..n].iter().all(u8::is_ascii_whitespace);
            out.write_all(&self.buffer[..n]).map_err(|e| format!("{path}: {e}"))?;
        }
        if size != file.size() || expected.is_some_and(|(_, digest)| digest_hex(hash) != digest) {
            return Err(damaged());
        }
        if sidecar {
            check_sidecar(path, size, padding_only)?;
        }
        Ok(size)
    }
}
