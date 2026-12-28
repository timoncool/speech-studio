use super::*;
use sha2::{Digest, Sha256};
use std::io::{Seek, SeekFrom, Write};

const MAGIC: &[u8] = b"SPE-PART";
const RECORD: usize = 8 + 64 + 8 + 8 + 8 + 32;

pub(super) fn append(out: &mut File, pin: &FileSpec, start: u64, hash: &[u8; 32]) -> std::io::Result<()> {
    out.write_all(MAGIC)?;
    out.write_all(pin.sha256.as_bytes())?;
    out.write_all(&pin.size.to_le_bytes())?;
    out.write_all(&start.to_le_bytes())?;
    out.write_all(&CHUNK.min(pin.size - start).to_le_bytes())?;
    out.write_all(hash)?;
    out.sync_data()
}

pub(super) fn read(part: &Path, total: u64, pin: Option<&str>, stop: &dyn Fn() -> bool)
    -> std::io::Result<std::collections::BTreeMap<u64, [u8; 32]>>
{
    let mut valid = std::collections::BTreeMap::new();
    let mut journal = File::open(done_manifest_path(part))?;
    if journal.metadata()?.len() / RECORD as u64 > total.div_ceil(CHUNK) {
        return Ok(valid);
    }
    let mut data = File::open(part)?;
    if data.metadata()?.len() != total { return Ok(valid); }
    let mut buf = vec![0u8; 1 << 20];
    let mut record = [0; RECORD];
    let mut seen = std::collections::HashSet::new();
    for _ in 0..journal.metadata()?.len() / RECORD as u64 {
        journal.read_exact(&mut record)?;
        let start = u64::from_le_bytes(record[80..88].try_into().unwrap());
        if &record[..8] != MAGIC || pin.is_some_and(|s| s.as_bytes() != &record[8..72])
            || record[72..80] != total.to_le_bytes() || start >= total || start % CHUNK != 0 {
            continue;
        }
        let len = CHUNK.min(total - start);
        if record[88..96] != len.to_le_bytes() { continue; }
        if !seen.insert(start) {
            valid.remove(&start);
            continue;
        }
        data.seek(SeekFrom::Start(start))?;
        let mut hash = Sha256::new();
        let mut left = len;
        while left > 0 {
            if stop() { return Ok(valid); }
            let n = left.min(buf.len() as u64) as usize;
            data.read_exact(&mut buf[..n])?;
            hash.update(&buf[..n]);
            left -= n as u64;
        }
        let actual: [u8; 32] = hash.finalize().into();
        if record[96..] == actual { valid.insert(start, actual); }
    }
    Ok(valid)
}

pub(super) fn is_journal(bytes: &[u8]) -> bool { bytes.starts_with(MAGIC) }
