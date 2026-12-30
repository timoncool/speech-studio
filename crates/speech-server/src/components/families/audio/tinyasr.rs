use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::io::Read;

#[derive(Clone, Copy)]
pub(crate) struct Pin(pub usize, pub &'static str);

#[path = "tinyasr/catalog.rs"]
mod catalog;
pub(crate) use catalog::{languages_for, PACKS, VAD};

#[cfg(test)]
pub(crate) struct Approval {
    pub fixture: Option<(Pin, Pin, u32)>,
    pub engine_release: &'static str,
    pub unit: &'static str,
    pub os: &'static str,
    pub arch: &'static str,
    pub library: Pin,
    pub int4: Pin,
    pub silero: Pin,
}

// The signed catalogue is the authority for native builds. Each receipt is
// re-resolved against it before use. Gzip also needs a pin for the *decoded*
// model: never let a download choose its own expansion limit.
pub(crate) struct Approved<'a> {
    pub engine_release: &'a str,
    pub os: &'static str,
    pub arch: &'static str,
    packed: Pin,
    vad: Pin,
    int4: Pin,
    silero: Pin,
    #[cfg(test)]
    fixture: Option<u32>,
}

pub(crate) fn library(os: &str, arch: &str) -> Result<&'static str> {
    match (os, arch) {
        ("windows", "x86_64") => Ok("tinyasr.dll"),
        ("linux", "x86_64") => Ok("libtinyasr.so"),
        ("macos", "aarch64") => Ok("libtinyasr.dylib"),
        _ => anyhow::bail!("unsupported TinyASR CPU target"),
    }
}

impl Pin {
    fn check(self, data: &[u8]) -> Result<()> {
        ensure!(self.0 > 0 && data.len() == self.0, "TinyASR size mismatch");
        ensure!(digest(data) == self.1, "TinyASR hash mismatch");
        Ok(())
    }
}

fn digest(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn unpack(name: &str, bytes: &[u8], packed: Pin, raw: Pin) -> Result<Vec<u8>> {
    packed.check(bytes)?;
    let mut decoder = flate2::bufread::GzDecoder::new(bytes);
    let header = decoder.header().context("invalid TinyASR gzip")?;
    ensure!(header.filename().is_none_or(|file| file == name.as_bytes()), "wrong TinyASR member");
    let mut data = Vec::new();
    decoder.by_ref().take(raw.0 as u64 + 1).read_to_end(&mut data)?;
    ensure!(decoder.into_inner().is_empty(), "trailing TinyASR data");
    raw.check(&data)?;
    Ok(data)
}

pub(crate) const ENGINE: &str = "tinyasr-engine";
pub(crate) const SILERO: &str = "tinyasr-silero";
pub(crate) const FILE_MODEL: &str = "tinyasr-en-ru-uk";

pub(crate) fn languages() -> Vec<&'static str> {
    let mut languages = PACKS.iter().flat_map(|(unit, _, _)| languages_for(unit).iter().copied()).collect::<Vec<_>>();
    languages.sort_unstable();
    languages.dedup();
    languages
}

fn offered(snapshot: &crate::components::packages::Snapshot, unit: &str) -> bool {
    snapshot.units().is_some_and(|units| units.iter().filter(|u| u.unit_id == unit)
        .any(|u| u.releases.iter().any(|r| !r.withdrawn && r.protocol == "tinyasr" && r.abi == "10"
            && r.builds.iter().any(|build| build.os == std::env::consts::OS && build.arch == std::env::consts::ARCH
                && build.backend == "cpu" && build.variant == "cpu")
            && super::Receipt::resolve(snapshot, unit, &r.release_id, "cpu").is_ok())))
}

pub(crate) fn supported_host() -> bool {
    let snapshot = crate::components::packages::Snapshot::current();
    snapshot.units().is_some_and(|units| units.iter().any(|u| is_pack(&u.unit_id) && offered(&snapshot, &u.unit_id)))
}

pub(crate) fn active(job: &super::JobSnapshot, unit: &str) -> bool {
    is_pack(unit) && job.0.selected.contains_key(unit)
}

pub(crate) fn release(lease: &super::Lease) -> &str { &lease.receipt.release }

pub(crate) fn file_reason() -> &'static str {
    if offered(&crate::components::packages::Snapshot::current(), FILE_MODEL) {
        "not_installed"
    } else { "missing_release" }
}

#[cfg(test)]
pub(crate) fn drain_fixture(sessions: &super::Sessions) -> Result<()> {
    sessions.drain(true)
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_APPROVALS: std::cell::Cell<&'static [Approval]> = const { std::cell::Cell::new(&[]) };
}


pub(super) fn is_pack(unit: &str) -> bool {
    PACKS.iter().any(|p| p.0 == unit)
}

fn matches(member: &super::Member, pin: Pin) -> bool {
    pin.0 != 0 && member.bytes == pin.0 as u64 && member.sha256 == pin.1
}

pub(super) fn approval(receipt: &super::Receipt) -> Result<Option<Approved<'_>>> {
    let Some(&(unit, model, packed)) = PACKS.iter().find(|p| p.0 == receipt.unit) else {
        ensure!(!receipt.units.keys().any(|id| is_pack(id) || id == ENGINE || id == SILERO),
            "incomplete TinyASR pack");
        return Ok(None);
    };
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let lib = library(os, arch)?;
    ensure!(receipt.files.len() == 3 && receipt.variant == "cpu" && receipt.units.len() == 3
        && receipt.units.contains_key(unit) && !receipt.release.trim().is_empty()
        && receipt.units.contains_key(ENGINE) && receipt.units.contains_key(SILERO), "invalid TinyASR layout");
    #[cfg(test)]
    if let Some(pins) = TEST_APPROVALS.with(|pins| (!pins.get().is_empty()).then(|| pins.get())) {
        let mut candidates = pins.iter().filter_map(|a| {
            let (model_pin, vad, abi) = a.fixture?;
            (a.unit == unit && a.os == os && a.arch == arch
                && receipt.files.iter().any(|f| f.path == format!("models/tinyasr/{}/{lib}", a.engine_release) && matches(f, a.library))
                && receipt.files.iter().any(|f| f.path == format!("models/tinyasr/{model}") && matches(f, model_pin))
                && receipt.files.iter().any(|f| f.path == "models/tinyasr/silero_vad.onnx.gz" && matches(f, vad)))
                .then_some(Approved { engine_release: a.engine_release, os, arch, packed: model_pin, vad,
                    int4: a.int4, silero: a.silero, fixture: Some(abi) })
        });
        let approved = candidates.next().context("unapproved TinyASR CPU pack")?;
        ensure!(candidates.next().is_none(), "ambiguous TinyASR CPU pack");
        return Ok(Some(approved));
    }
    ensure!(receipt.files.iter().any(|f| f.path == format!("models/tinyasr/{model}") && matches(f, packed))
        && receipt.files.iter().any(|f| f.path == "models/tinyasr/silero_vad.onnx.gz" && matches(f, VAD)),
        "unapproved TinyASR model");
    let suffix = format!("/{lib}");
    let engine_release = receipt.files.iter().filter(|f| f.bytes > 0 && f.sha256.len() == 64)
        .find_map(|f| f.path.strip_prefix("models/tinyasr/")?.strip_suffix(suffix.as_str()))
        .filter(|id| !id.is_empty() && !id.contains(['/', '\\']) && !matches!(*id, "." | ".."))
        .context("invalid TinyASR engine release")?;
    Ok(Some(Approved { engine_release, os, arch, packed, vad: VAD,
        int4: catalog::decoded_model(unit).context("unknown TinyASR model")?,
        silero: catalog::DECODED_VAD, #[cfg(test)] fixture: None }))
}

fn read_sized(path: &std::path::Path, member: &super::Member) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file() && meta.len() == member.bytes, "TinyASR size mismatch");
    let mut data = Vec::new();
    std::fs::File::open(path)?.take(member.bytes + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 == member.bytes, "TinyASR size mismatch");
    Ok(data)
}

pub(super) fn read_member(path: &std::path::Path, member: &super::Member) -> Result<Vec<u8>> {
    let data = read_sized(path, member)?;
    ensure!(digest(&data) == member.sha256, "TinyASR hash mismatch");
    Ok(data)
}

pub(super) fn verify(receipt: &super::Receipt, root: &std::path::Path) -> Result<()> {
    let Some(approved) = approval(receipt)? else { return Ok(()) };
    load(receipt, root, &approved).map(drop)
}

pub(crate) fn file_approval<'a>(lease: &'a super::Lease, release: &str, generation: &str) -> Result<Approved<'a>> {
    let receipt = &lease.receipt;
    ensure!(is_pack(&receipt.unit) && receipt.release == release && receipt.key == generation,
        "generation_changed");
    approval(receipt)?.context("missing_release")
}

pub(crate) fn profile_busy(lease: &super::Lease) -> bool {
    lease.owner.access(|live| {
        let key = lease.generation();
        // This read holds its own lease, not a running audio job.
        Ok(live.index.pending.contains_key(FILE_MODEL) || live.resident.contains(key)
            || live.users.get(key).copied().unwrap_or_default() > 1)
    }).unwrap_or(true)
}

/// Never expose absolute user paths in capability or project responses.
pub(crate) fn profile_files(lease: &super::Lease) -> Result<serde_json::Value> {
    let receipt = &lease.receipt;
    ensure!(receipt.unit == FILE_MODEL, "generation_changed");
    file_approval(lease, &receipt.release, &receipt.key)?;
    let files: Vec<_> = receipt.files.iter().map(|member| {
        let role = if member.path.ends_with(".tzf.gz") { "int4" }
            else if member.path.ends_with(".onnx.gz") { "vad" } else { "library" };
        serde_json::json!({"fileId":role, "role":role, "bytes":member.bytes, "sha256":member.sha256, "missing":false})
    }).collect();
    Ok(files.into())
}

pub(crate) fn open_file_model(lease: &super::Lease, release: &str) -> Result<crate::engines::tinyasr::Runtime> {
    let approved = file_approval(lease, release, lease.generation())?;
    load(&lease.receipt, &lease.owner.root, &approved)?.context("missing_contract")
}

fn load(receipt: &super::Receipt, root: &std::path::Path, approved: &Approved<'_>)
    -> Result<Option<crate::engines::tinyasr::Runtime>>
{
    let &(_, file, _) = PACKS.iter().find(|p| p.0 == receipt.unit).context("invalid pack")?;
    let (packed, vad_pin) = (approved.packed, approved.vad);
    let member_path = |name: &str| {
        let member = receipt.files.iter().find(|f| f.path == format!("models/tinyasr/{name}")).context("unapproved TinyASR file")?;
        Ok::<_, anyhow::Error>((receipt.member_path(root, member)?, member))
    };
    let decode = |name: &str, compressed, raw| {
        let (path, member) = member_path(name)?;
        let bytes = read_sized(&path, member)?;
        unpack(name.strip_suffix(".gz").context("invalid TinyASR extension")?, &bytes, compressed, raw)
    };
    let asr = decode(file, packed, approved.int4)?;
    let vad = decode("silero_vad.onnx.gz", vad_pin, approved.silero)?;
    let lib = library(approved.os, approved.arch)?;
    let (library_path, library_member) = member_path(&format!("{}/{lib}", approved.engine_release))?;
    super::verify_file(&library_path, library_member)?;
    #[cfg(test)]
    if let Some(abi) = approved.fixture {
        crate::engines::tinyasr::tests::probe(&receipt.key, &asr, &vad, abi).map_err(anyhow::Error::msg)?;
        return Ok(None);
    }
    // A writer permit or a job lease pins this generation while the library is open.
    unsafe {
        crate::engines::tinyasr::open_cpu(&receipt.key, Some(&receipt.key), true, &asr, &vad,
            || libloading::Library::new(library_path).map_err(|error| error.to_string()))
    }.map(Some).map_err(anyhow::Error::msg)
}
